package com.pcremote.stream2

import android.annotation.SuppressLint
import android.media.AudioFormat
import android.media.AudioRecord
import android.media.MediaCodec
import android.media.MediaCodecList
import android.media.MediaFormat
import android.media.MediaRecorder
import android.os.Build
import java.nio.ByteBuffer

/**
 * This device's microphone, sent to the host while the stream runs, as the desktop client does
 * (desktop/src/mic.rs; docs/stream-protocol.md, Microphone): one channel at 48 kHz, 20 ms Opus
 * packets. Voice-call capture, so the device's echo canceller keeps the host's own sound (played
 * here) out of the microphone. Android encodes Opus from 10 (API 29); older devices are not offered
 * the microphone.
 *
 * The speakerphone choice routes the call to the loudspeaker while the microphone runs, which is
 * what makes Android use its speakerphone microphone and echo cancelling; it is undone on stop.
 * A listed input is asked for as the preferred device.
 *
 * [send] gets (packet number, captureUs u64 big-endian then the Opus packet). [failed] gets a short
 * reason once capture cannot go on; capture has stopped by then.
 */
class MicCapture(
    private val context: android.content.Context,
    /** One of [MicSources]: automatic, the speakerphone, or a listed input. */
    private val source: String,
    private val send: (Int, ByteArray) -> Unit,
    private val failed: (String) -> Unit,
) {
    @Volatile private var running = true
    private val thread = Thread(::run, "pcr-mic").apply { priority = Thread.MAX_PRIORITY; start() }

    fun stop() {
        running = false
        thread.interrupt()
        runCatching { thread.join(500) }
    }

    @SuppressLint("MissingPermission") // asked for before a MicCapture exists
    private fun run() {
        val min = AudioRecord.getMinBufferSize(RATE, AudioFormat.CHANNEL_IN_MONO, AudioFormat.ENCODING_PCM_16BIT)
        val record = runCatching {
            AudioRecord(MediaRecorder.AudioSource.VOICE_COMMUNICATION, RATE, AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT, maxOf(min, FRAME_BYTES * 4))
        }.getOrNull()?.takeIf { it.state == AudioRecord.STATE_INITIALIZED }
        if (record == null) { failed("This device's microphone could not be opened"); return }
        MicSources.device(context, source)?.let { record.setPreferredDevice(it) }
        val speaker = if (source == MicSources.SPEAKERPHONE) Speakerphone(context).also { it.on() } else null
        val encoder = runCatching {
            MediaCodec.createEncoderByType(MediaFormat.MIMETYPE_AUDIO_OPUS).apply {
                configure(MediaFormat.createAudioFormat(MediaFormat.MIMETYPE_AUDIO_OPUS, RATE, 1).apply {
                    setInteger(MediaFormat.KEY_BIT_RATE, 32_000)
                    setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, FRAME_BYTES)
                }, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE)
                start()
            }
        }.getOrNull()
        if (encoder == null) { speaker?.off(); record.release(); failed("This device can't encode the microphone"); return }
        try {
            record.startRecording()
            val pcm = ByteArray(FRAME_BYTES)
            val info = MediaCodec.BufferInfo()
            var number = 0
            var samples = 0L
            while (running) {
                // One 20 ms frame of samples in, then whatever packets the encoder has ready out.
                var got = 0
                while (running && got < FRAME_BYTES) {
                    val n = record.read(pcm, got, FRAME_BYTES - got)
                    if (n < 0) { failed("This device's microphone stopped"); return }
                    got += n
                }
                if (!running) break
                val input = encoder.dequeueInputBuffer(10_000)
                if (input >= 0) {
                    encoder.getInputBuffer(input)!!.apply { clear(); put(pcm) }
                    encoder.queueInputBuffer(input, 0, FRAME_BYTES, samples * 1_000_000 / RATE, 0)
                    samples += FRAME_SAMPLES
                }
                while (true) {
                    val out = encoder.dequeueOutputBuffer(info, 0)
                    if (out < 0) break
                    // The first buffers carry the Opus header, not audio.
                    if (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG == 0 && info.size > 0) {
                        val opus = ByteArray(info.size)
                        encoder.getOutputBuffer(out)!!.apply { position(info.offset); get(opus) }
                        val nowUs = System.currentTimeMillis() * 1000
                        send(number++, ByteBuffer.allocate(8 + opus.size).putLong(nowUs).put(opus).array())
                    }
                    encoder.releaseOutputBuffer(out, false)
                }
            }
        } catch (e: Exception) {
            if (running) failed("This device's microphone stopped")
        } finally {
            runCatching { record.stop() }; record.release()
            speaker?.off()
            runCatching { encoder.stop() }; encoder.release()
        }
    }

    /** Calls on the loudspeaker for as long as the microphone runs, then back as they were. */
    private class Speakerphone(context: android.content.Context) {
        private val am = context.getSystemService(android.media.AudioManager::class.java)
        private var oldMode = android.media.AudioManager.MODE_NORMAL
        @Suppress("DEPRECATION")
        fun on() {
            am ?: return
            runCatching {
                oldMode = am.mode
                am.mode = android.media.AudioManager.MODE_IN_COMMUNICATION
                if (Build.VERSION.SDK_INT >= 31) {
                    am.availableCommunicationDevices.firstOrNull { it.type == android.media.AudioDeviceInfo.TYPE_BUILTIN_SPEAKER }
                        ?.let { am.setCommunicationDevice(it) }
                } else am.isSpeakerphoneOn = true
            }
        }
        @Suppress("DEPRECATION")
        fun off() {
            am ?: return
            runCatching {
                if (Build.VERSION.SDK_INT >= 31) am.clearCommunicationDevice() else am.isSpeakerphoneOn = false
                am.mode = oldMode
            }
        }
    }

    companion object {
        private const val RATE = 48_000
        private const val FRAME_SAMPLES = 960
        private const val FRAME_BYTES = FRAME_SAMPLES * 2

        /** Whether this device can send its microphone at all (an Opus encoder, Android 10+). */
        val supported: Boolean by lazy {
            Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q && runCatching {
                MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos.any { info ->
                    info.isEncoder && info.supportedTypes.any { it.equals(MediaFormat.MIMETYPE_AUDIO_OPUS, ignoreCase = true) }
                }
            }.getOrDefault(false)
        }
    }
}
