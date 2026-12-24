package com.pcremote.stream2

import android.content.Context
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.os.Build

/** A microphone or camera this device can send, as Settings and the stream bar list it. */
data class Source(val id: String, val label: String)

/**
 * The microphones: the device's own choice for calls (usually the earpiece microphone), the
 * speakerphone (the microphone and echo cancelling Android uses on speaker calls), then each input
 * Android lists: every built-in microphone by where it sits, a headset, USB, Bluetooth, line in,
 * HDMI, a dock, and any other input that has a name. Radio and TV tuners, call audio and the
 * system's own loopbacks are not microphones and are left out.
 */
object MicSources {
    const val AUTOMATIC = ""
    const val SPEAKERPHONE = "speaker"

    fun list(ctx: Context): List<Source> {
        val out = mutableListOf(Source(AUTOMATIC, "Automatic (earpiece)"), Source(SPEAKERPHONE, "Speakerphone"))
        val am = ctx.getSystemService(AudioManager::class.java) ?: return out
        val seen = mutableSetOf<String>()
        am.getDevices(AudioManager.GET_DEVICES_INPUTS).forEach { d ->
            val label = label(d) ?: return@forEach
            val id = id(d)
            if (seen.add(id)) out += Source(id, label)
        }
        return out
    }

    fun label(ctx: Context, id: String): String = list(ctx).firstOrNull { it.id == id }?.label ?: "Automatic (earpiece)"

    /** AudioDeviceInfo.TYPE_ECHO_REFERENCE (Android 11): what the speaker plays, for echo cancelling. */
    private const val ECHO_REFERENCE = 28

    private fun id(d: AudioDeviceInfo) = "dev:${d.type}:${d.address}:${d.productName}"

    /** What a person would call it; null for inputs that are not a microphone (radio, calls). */
    private fun label(d: AudioDeviceInfo): String? {
        val where = d.address.orEmpty().lowercase()
        val name = d.productName?.toString().orEmpty().trim()
        return when (d.type) {
            AudioDeviceInfo.TYPE_BUILTIN_MIC -> when {
                "bottom" in where -> "Bottom microphone"
                "back" in where -> "Back microphone"
                "top" in where -> "Top microphone"
                where.isNotEmpty() && where != "bottom" -> "Built-in microphone ($where)"
                else -> "Built-in microphone"
            }
            AudioDeviceInfo.TYPE_WIRED_HEADSET -> "Headset microphone"
            AudioDeviceInfo.TYPE_USB_DEVICE, AudioDeviceInfo.TYPE_USB_HEADSET, AudioDeviceInfo.TYPE_USB_ACCESSORY ->
                if (name.isNotEmpty()) "USB: $name" else "USB microphone"
            AudioDeviceInfo.TYPE_BLUETOOTH_SCO -> if (name.isNotEmpty()) "Bluetooth: $name" else "Bluetooth headset"
            AudioDeviceInfo.TYPE_LINE_ANALOG -> if (name.isNotEmpty()) "Line in: $name" else "Line in"
            AudioDeviceInfo.TYPE_LINE_DIGITAL -> if (name.isNotEmpty()) "Digital in: $name" else "Digital in"
            AudioDeviceInfo.TYPE_HDMI -> if (name.isNotEmpty()) "HDMI: $name" else "HDMI"
            AudioDeviceInfo.TYPE_DOCK -> if (name.isNotEmpty()) "Dock: $name" else "Dock microphone"
            AudioDeviceInfo.TYPE_FM_TUNER, AudioDeviceInfo.TYPE_TV_TUNER, AudioDeviceInfo.TYPE_TELEPHONY,
            AudioDeviceInfo.TYPE_REMOTE_SUBMIX, ECHO_REFERENCE -> null
            else -> when {
                Build.VERSION.SDK_INT >= 31 && d.type == AudioDeviceInfo.TYPE_BLE_HEADSET ->
                    if (name.isNotEmpty()) "Bluetooth: $name" else "Bluetooth headset"
                name.isNotEmpty() -> name
                else -> null
            }
        }
    }

    /** The input to prefer for [id], when it is a listed device that is still there. */
    fun device(ctx: Context, id: String): AudioDeviceInfo? {
        if (!id.startsWith("dev:")) return null
        val am = ctx.getSystemService(AudioManager::class.java) ?: return null
        return am.getDevices(AudioManager.GET_DEVICES_INPUTS).firstOrNull { id(it) == id }
    }
}

/** The cameras Secpar can send: front first (the default), then back, then external ones (USB webcams). */
object CamSources {
    const val AUTOMATIC = ""

    fun list(ctx: Context): List<Source> {
        val manager = ctx.getSystemService(Context.CAMERA_SERVICE) as? CameraManager ?: return emptyList()
        val ids = runCatching { manager.cameraIdList.toList() }.getOrDefault(emptyList()).filter { CamCapture.usable(manager, it) }
        val counts = mutableMapOf<String, Int>()
        val named = ids.map { id ->
            val facing = runCatching { manager.getCameraCharacteristics(id).get(CameraCharacteristics.LENS_FACING) }.getOrNull()
            val kind = when (facing) {
                CameraCharacteristics.LENS_FACING_FRONT -> "Front camera"
                CameraCharacteristics.LENS_FACING_BACK -> "Back camera"
                else -> "External camera"
            }
            val n = (counts[kind] ?: 0) + 1
            counts[kind] = n
            Triple(facing, id, if (n == 1) kind else "$kind $n")
        }
        val order = listOf(CameraCharacteristics.LENS_FACING_FRONT, CameraCharacteristics.LENS_FACING_BACK)
        return listOf(Source(AUTOMATIC, "Automatic (front)")) +
            named.sortedBy { order.indexOf(it.first).let { i -> if (i < 0) 9 else i } }.map { Source(it.second, it.third) } + UsbCams.list(ctx)
    }

    fun label(ctx: Context, id: String): String = list(ctx).firstOrNull { it.id == id }?.label ?: "Not connected"
}
