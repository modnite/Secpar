package com.pcremote.stream2

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.graphics.Matrix
import android.graphics.Rect
import android.graphics.YuvImage
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.Image
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Range
import android.util.Size
import android.view.Surface
import android.view.WindowManager
import com.pcremote.prs.CamPace
import com.pcremote.prs.CamStep
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer

/** Where a [CamCapture]'s pictures go, and what they should be. */
interface CamOut {
    val step: CamStep
    /** H.264 instead of JPEG. */
    val video: Boolean get() = false
    /** Whether an H.264 picture made now would go out soon. */
    val room: Boolean get() = true
    /** Whether a full H.264 picture was asked for since the last call. */
    fun full(): Boolean = false
    /** A capture starts. */
    fun starts() {}
    fun send(packet: ByteArray)
}

/**
 * This device's camera, sent to the host while the stream runs, as the desktop client does
 * (desktop/src/cam.rs; docs/stream-protocol.md, Camera): the chosen camera (the front one by
 * default) at 1280x720 or 1920x1080 (a camera without that size, such as many USB webcams, is read
 * at its nearest size, cropped to 16:9 and scaled), each picture a JPEG or H.264. Which, how good and
 * how many a second is [out]'s to say, for each picture. The host shows it as "Secpar Camera".
 *
 * [out] gets captureUs (u64 big-endian) then the picture. A camera that worked and then stopped
 * (unplugged, taken by another app) is opened again once it is free. [failed] gets a short reason
 * once capture cannot go on; capture has stopped by then.
 */
class CamCapture(
    private val context: Context,
    /** A camera id from [CamSources], or automatic (the front camera). */
    private val source: String,
    /** 720 or 1080, as the host's camera. */
    private val height: Int,
    private val out: CamOut,
    private val failed: (String) -> Unit,
) {
    private val thread = HandlerThread("pcr-cam").apply { start() }
    private val handler = Handler(thread.looper)
    private val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
    @Volatile private var running = true
    // camera-thread state
    private var camera: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var reader: ImageReader? = null
    private var holds = false
    /** The camera in use, so that one that stops is not replaced by another. */
    private var id: String? = null
    private var why = ""
    private var goneAtMs = 0L
    private var waiting: CameraManager.AvailabilityCallback? = null
    private val pace = CamPace()
    private var openedAtMs = 0L
    private var pictureAtMs = 0L
    private var turnAtMs = 0L
    private var upsideDown = false
    private val width = height * 16 / 9
    private var encoder: CamVideo? = null
    /** This device's encoder failed: JPEG from here on. */
    private var noEncoder = false
    private var wantFull = false
    private var usb: UsbCam? = null
    /** Android's question about the USB camera is on the screen. */
    private var asking = false
    private val decoding = java.util.concurrent.atomic.AtomicBoolean()

    init { out.starts(); handler.post(::first) }

    /** Closing a camera can take most of a second, so the screen doesn't wait for it. */
    fun stop() {
        running = false
        handler.post(::end)
    }

    private fun close() {
        runCatching { session?.close() }; session = null
        runCatching { camera?.close() }; camera = null
        runCatching { reader?.close() }; reader = null
        encoder?.close(); encoder = null
        usb?.close(); usb = null; asking = false
        waiting?.let { runCatching { manager.unregisterAvailabilityCallback(it) } }; waiting = null
        handler.removeCallbacks(watch); handler.removeCallbacks(back)
    }

    private fun end() {
        close()
        if (holds) { holds = false; ONE.release() }
        thread.quitSafely()
    }

    private fun fail(reason: String) {
        if (!running) return
        running = false
        end()
        failed(reason)
    }

    private fun first() {
        // One camera at a time: the capture before this one lets go first.
        holds = runCatching { ONE.tryAcquire(3, java.util.concurrent.TimeUnit.SECONDS) }.getOrDefault(false)
        if (!running) return
        // A chosen camera that is not here is never replaced: the front one must not come on by itself.
        id = if (source.isEmpty()) pick(manager) ?: UsbCams.list(context).firstOrNull()?.id ?: return fail("This device has no camera Secpar can use")
            else source.takeIf { if (UsbCams.isUsb(it)) UsbCams.find(context, it) != null else usable(manager, it) } ?: return fail("not connected")
        open()
    }

    /** The camera stopped. One that never worked is given up; the rest is waited for. */
    private fun lost(reason: String) {
        if (!running) return
        close()
        if (pictureAtMs == 0L) return fail(reason)
        val now = SystemClock.elapsedRealtime()
        // It gave pictures since: a new stop.
        if (goneAtMs < pictureAtMs) { goneAtMs = now; why = reason }
        if (now - goneAtMs > COME_BACK_MS) return fail(why)
        if (UsbCams.isUsb(id!!)) { handler.postDelayed(back, 1000); return }
        val back = object : CameraManager.AvailabilityCallback() {
            override fun onCameraAvailable(cameraId: String) { if (cameraId == id && running && waiting === this) handler.postDelayed(::again, 500) }
        }
        waiting = back
        // Called at once for a camera that is free already.
        runCatching { manager.registerAvailabilityCallback(back, handler) }
        handler.postDelayed(watch, COME_BACK_MS)
    }

    /** A USB camera that stopped: looks for it every second. */
    private val back = object : Runnable {
        override fun run() {
            if (!running) return
            if (UsbCams.find(context, id!!) != null) return open()
            if (SystemClock.elapsedRealtime() - goneAtMs > COME_BACK_MS) return fail(why)
            handler.postDelayed(this, 1000)
        }
    }

    private fun again() {
        if (!running || waiting == null) return
        close()
        open()
    }

    /** Runs while a camera should give pictures, and once when a stopped one didn't come back. */
    private val watch = object : Runnable {
        override fun run() {
            if (!running) return
            if (waiting != null) return fail(why)
            val now = SystemClock.elapsedRealtime()
            if (asking) { handler.postDelayed(this, 1000); return }
            if (pictureAtMs < openedAtMs && now - openedAtMs > FIRST_PICTURE_MS) return lost("This device's camera sent no picture")
            if (pictureAtMs >= openedAtMs && now - pictureAtMs > STALLED_MS) return lost("This device's camera stopped")
            handler.postDelayed(this, 1000)
        }
    }

    @SuppressLint("MissingPermission") // asked for before a CamCapture exists
    private fun open() {
        val id = id ?: return
        if (UsbCams.isUsb(id)) return openUsb(id)
        val size = size(manager, id, height) ?: return lost("This device's camera stopped")
        val images = ImageReader.newInstance(size.width, size.height, ImageFormat.YUV_420_888, 3)
        reader = images
        turnAtMs = 0L
        openedAtMs = SystemClock.elapsedRealtime()
        images.setOnImageAvailableListener({ r -> runCatching { r.acquireLatestImage() }.getOrNull()?.use { picture(it) } }, handler)
        handler.postDelayed(watch, 1000)
        try {
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                /** Another try has taken this one's place. */
                private fun old() = !running || reader !== images
                override fun onOpened(device: CameraDevice) {
                    if (old()) { device.close(); return }
                    camera = device
                    start(device, images.surface)
                }
                override fun onDisconnected(device: CameraDevice) { val old = old(); device.close(); if (!old) lost("Another app took the camera") }
                override fun onError(device: CameraDevice, error: Int) { val old = old(); device.close(); if (!old) lost("This device's camera could not be opened") }
            }, handler)
        } catch (e: Exception) {
            lost("This device's camera could not be opened")
        }
    }

    private fun openUsb(id: String) {
        val device = UsbCams.find(context, id) ?: return lost("The USB camera is not connected")
        openedAtMs = SystemClock.elapsedRealtime()
        asking = true
        handler.postDelayed(watch, 1000)
        var mine: UsbCam? = null
        mine = UsbCam(context, device, height, handler, { asking = false; openedAtMs = SystemClock.elapsedRealtime() }, { jpeg ->
            // One at a time: what comes while a picture is worked on is left out.
            if (decoding.compareAndSet(false, true)) handler.post { try { if (usb != null && usb === mine) picture(jpeg) } finally { decoding.set(false) } }
        }) { why -> if (usb === mine) { usb = null; if (why == UsbCam.REFUSED) fail(why) else lost(why) } }
        usb = mine
    }

    /** A USB camera's picture. */
    private fun picture(jpeg: ByteArray) {
        if (!running) return
        pictureAtMs = SystemClock.elapsedRealtime()
        val step = out.step
        val video = out.video && !noEncoder
        if (!pace.due(System.nanoTime() / 1000, if (video) step.videoFps else step.fps)) return
        if (video && !out.room) return
        upsideDown = false
        val whole = Uvc.whole(jpeg)
        val bitmap = BitmapFactory.decodeByteArray(whole, 0, whole.size) ?: return
        val w = bitmap.width and 1.inv(); val h = bitmap.height and 1.inv()
        if (video && video(nv21(bitmap, w, h), w, h, step)) { bitmap.recycle(); return }
        encoder?.close(); encoder = null
        val part = crop(w, h)
        val scale = Matrix().apply { setScale(width.toFloat() / part.width(), height.toFloat() / part.height()) }
        val fit = if (w == width && h == height) bitmap else Bitmap.createBitmap(bitmap, part.left, part.top, part.width(), part.height(), scale, true)
        val made = ByteArrayOutputStream(96 * 1024)
        val ok = fit.compress(Bitmap.CompressFormat.JPEG, step.quality, made)
        if (fit !== bitmap) fit.recycle()
        bitmap.recycle()
        if (!ok) return
        val bytes = made.toByteArray()
        out.send(ByteBuffer.allocate(8 + bytes.size).putLong(System.currentTimeMillis() * 1000).put(bytes).array())
    }

    /**
     * Landscape is what the host shows. A sensor mounted the other way round for how the device is
     * held comes out upside down, so that one case is turned; portrait is sent as it is. Looked at
     * again every half second: the device can be turned round while it streams.
     */
    private fun look(nowMs: Long) {
        if (turnAtMs != 0L && nowMs - turnAtMs < 500) return
        turnAtMs = nowMs
        val info = runCatching { manager.getCameraCharacteristics(id!!) }.getOrNull() ?: return
        @Suppress("DEPRECATION")
        val display = (context.getSystemService(Context.WINDOW_SERVICE) as WindowManager).defaultDisplay.rotation * 90
        upsideDown = upsideDown(info.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0, display, info.get(CameraCharacteristics.LENS_FACING))
    }

    @Suppress("DEPRECATION") // the list form works back to Android 7
    private fun start(device: CameraDevice, surface: Surface) {
        try {
            device.createCaptureSession(listOf(surface), object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(s: CameraCaptureSession) {
                    if (!running || camera !== device) { s.close(); return }
                    session = s
                    runCatching {
                        val ranges = manager.getCameraCharacteristics(device.id).get(CameraCharacteristics.CONTROL_AE_AVAILABLE_TARGET_FPS_RANGES)
                        val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
                            addTarget(surface)
                            pickRange(ranges?.map { it.lower to it.upper }.orEmpty())?.let { set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(it.first, it.second)) }
                        }.build()
                        s.setRepeatingRequest(request, null, handler)
                    }.onFailure { lost("This device's camera stopped") }
                }
                override fun onConfigureFailed(s: CameraCaptureSession) { if (camera === device) lost("This device's camera could not start") }
            }, handler)
        } catch (e: Exception) {
            lost("This device's camera could not be opened")
        }
    }

    private fun picture(image: Image) {
        if (!running) return
        val now = SystemClock.elapsedRealtime()
        pictureAtMs = now
        val step = out.step
        val video = out.video && !noEncoder
        if (!pace.due(System.nanoTime() / 1000, if (video) step.videoFps else step.fps)) return
        if (video && !out.room) return
        look(now)
        val nv21 = nv21(image)
        if (video && video(nv21, image.width, image.height, step)) return
        encoder?.close(); encoder = null
        val quality = step.quality
        val w = image.width; val h = image.height
        val jpeg = ByteArrayOutputStream(96 * 1024)
        if (w == width && h == height) {
            if (upsideDown) turn(nv21, w, h)
            if (!YuvImage(nv21, ImageFormat.NV21, w, h, null).compressToJpeg(Rect(0, 0, w, h), quality, jpeg)) return
        } else {
            // The middle 16:9, scaled to the size sent (and turned when needed).
            val whole = ByteArrayOutputStream(w * h / 4)
            if (!YuvImage(nv21, ImageFormat.NV21, w, h, null).compressToJpeg(crop(w, h), 90, whole)) return
            val part = BitmapFactory.decodeByteArray(whole.toByteArray(), 0, whole.size()) ?: return
            val matrix = Matrix().apply {
                setScale(width.toFloat() / part.width, height.toFloat() / part.height)
                if (upsideDown) postRotate(180f, width / 2f, height / 2f)
            }
            val scaled = Bitmap.createBitmap(part, 0, 0, part.width, part.height, matrix, true)
            part.recycle()
            val ok = scaled.compress(Bitmap.CompressFormat.JPEG, quality, jpeg)
            scaled.recycle()
            if (!ok) return
        }
        val bytes = jpeg.toByteArray()
        val captureUs = System.currentTimeMillis() * 1000
        out.send(ByteBuffer.allocate(8 + bytes.size).putLong(captureUs).put(bytes).array())
    }

    /** Sends the picture as H.264. False when this device can't, and it goes out as a JPEG instead. */
    private fun video(nv21: ByteArray, w: Int, h: Int, step: CamStep): Boolean {
        val kbps = step.kbps(height)
        val encoder = encoder ?: runCatching {
            CamVideo(width, height, kbps, step.videoFps, handler, { if (running) out.send(it) }) { encoder = null; noEncoder = true }
        }.getOrNull()?.also { encoder = it; wantFull = false } ?: run { noEncoder = true; return false }
        val fit = if (w == width && h == height) nv21 else CamVideo.scale(nv21, w, h, width, height)
        if (upsideDown) turn(fit, width, height)
        wantFull = wantFull or out.full()
        if (encoder.picture(fit, System.currentTimeMillis() * 1000, kbps, wantFull)) wantFull = false
        return true
    }

    companion object {
        private val ONE = java.util.concurrent.Semaphore(1)
        /** A camera that is open and allowed gives its first picture well within this. */
        private const val FIRST_PICTURE_MS = 10_000L
        private const val STALLED_MS = 5_000L
        /** How long a camera that stopped is waited for. */
        private const val COME_BACK_MS = 15_000L

        /**
         * The camera's own range of pictures a second to ask for: up to 30, and down to about 15 so it
         * can take longer pictures in the dark. USB webcams often have only fixed ones, and some refuse
         * a range they don't list.
         */
        fun pickRange(ranges: List<Pair<Int, Int>>): Pair<Int, Int>? {
            // Some old devices list thousandths.
            fun fps(v: Int) = if (v >= 1000) v / 1000 else v
            return ranges.filter { fps(it.second) <= 30 }.sortedBy { kotlin.math.abs(fps(it.first) - 15) }.maxByOrNull { fps(it.second) }
                ?: ranges.minByOrNull { fps(it.second) }
        }

        /** Whether a sensor mounted at [sensor] degrees gives upside-down pictures on a display turned by [display]. */
        fun upsideDown(sensor: Int, display: Int, facing: Int?): Boolean = when (facing) {
            CameraCharacteristics.LENS_FACING_FRONT -> (sensor + display) % 360 == 180
            CameraCharacteristics.LENS_FACING_BACK -> (sensor - display + 360) % 360 == 180
            // A webcam doesn't turn with the device.
            else -> false
        }

        /** Whether camera [id] is there and gives pictures Secpar can send. */
        fun usable(manager: CameraManager, id: String): Boolean = size(manager, id) != null

        /**
         * The size to read camera [id] at: 16:9 of this height when it has it, else the smallest that is
         * at least that big, else its biggest. Null when it gives no YUV pictures at all.
         */
        fun size(manager: CameraManager, id: String, height: Int = 720): Size? = runCatching {
            val map = manager.getCameraCharacteristics(id).get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            pickSize(map?.getOutputSizes(ImageFormat.YUV_420_888)?.map { it.width to it.height }.orEmpty(), height)?.let { Size(it.first, it.second) }
        }.getOrNull()

        /** [size] over plain (width, height) pairs. */
        fun pickSize(sizes: List<Pair<Int, Int>>, height: Int = 720): Pair<Int, Int>? =
            sizes.firstOrNull { it.first == height * 16 / 9 && it.second == height }
                ?: sizes.filter { it.first >= height * 16 / 9 && it.second >= height }.minByOrNull { it.first.toLong() * it.second }
                ?: sizes.maxByOrNull { it.first.toLong() * it.second }

        /** The middle 16:9 of a [w] x [h] picture, on even pixels as NV21 needs. */
        fun crop(w: Int, h: Int): Rect {
            val (x, y, cw, ch) = CamVideo.middle(w, h)
            return Rect(x, y, x + cw, y + ch)
        }

        /** The front camera, else any that Secpar can send. */
        fun pick(manager: CameraManager): String? = runCatching {
            val usable = manager.cameraIdList.filter { id -> usable(manager, id) }
            usable.firstOrNull { manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT }
                ?: usable.firstOrNull()
        }.getOrNull()

        /** Whether this device has a camera that can be sent at all. */
        fun supported(context: Context): Boolean =
            pick(context.getSystemService(Context.CAMERA_SERVICE) as CameraManager) != null || UsbCams.list(context).isNotEmpty()

        /** The top left [w] x [h] (even) of a bitmap as NV21, full-range BT.601 as cameras give it. */
        fun nv21(b: Bitmap, w: Int, h: Int): ByteArray {
            val px = IntArray(w * h)
            b.getPixels(px, 0, w, 0, 0, w, h)
            val out = ByteArray(w * h * 3 / 2)
            for (i in px.indices) {
                val p = px[i]
                out[i] = ((19595 * (p shr 16 and 255) + 38470 * (p shr 8 and 255) + 7471 * (p and 255) + 32768) shr 16).toByte()
            }
            var at = w * h
            for (y in 0 until h step 2) for (x in 0 until w step 2) {
                val i = y * w + x
                val a = px[i]; val c = px[i + 1]; val d = px[i + w]; val e = px[i + w + 1]
                val r = (a shr 16 and 255) + (c shr 16 and 255) + (d shr 16 and 255) + (e shr 16 and 255)
                val g = (a shr 8 and 255) + (c shr 8 and 255) + (d shr 8 and 255) + (e shr 8 and 255)
                val l = (a and 255) + (c and 255) + (d and 255) + (e and 255)
                out[at++] = (((32768 * r - 27439 * g - 5329 * l + (1 shl 17)) shr 18) + 128).coerceIn(0, 255).toByte()
                out[at++] = (((-11059 * r - 21709 * g + 32768 * l + (1 shl 17)) shr 18) + 128).coerceIn(0, 255).toByte()
            }
            return out
        }

        /** YUV_420_888 (any strides) to NV21, which [YuvImage] compresses. */
        fun nv21(image: Image): ByteArray {
            val w = image.width; val h = image.height
            val out = ByteArray(w * h * 3 / 2)
            val (y, u, v) = image.planes
            var at = 0
            val yRow = ByteArray(y.rowStride)
            for (row in 0 until h) {
                y.buffer.position(row * y.rowStride)
                y.buffer.get(yRow, 0, minOf(y.rowStride, y.buffer.remaining()))
                System.arraycopy(yRow, 0, out, at, w); at += w
            }
            // A row at a time: asking the buffer for each byte took most of a picture's time.
            val step = u.pixelStride
            val us = ByteArray(u.rowStride); val vs = ByteArray(v.rowStride)
            for (row in 0 until h / 2) {
                u.buffer.position(row * u.rowStride); u.buffer.get(us, 0, minOf(us.size, u.buffer.remaining()))
                v.buffer.position(row * v.rowStride); v.buffer.get(vs, 0, minOf(vs.size, v.buffer.remaining()))
                for (col in 0 until w / 2) { out[at++] = vs[col * step]; out[at++] = us[col * step] }
            }
            return out
        }

        /** Turns an NV21 picture round by 180 degrees, in place. */
        fun turn(nv21: ByteArray, w: Int, h: Int) {
            val luma = w * h
            nv21.reverse(0, luma)
            // The chroma plane holds (V, U) pairs: reverse the pairs, keeping each pair's order.
            var a = luma; var b = nv21.size - 2
            while (a < b) {
                val v = nv21[a]; val u = nv21[a + 1]
                nv21[a] = nv21[b]; nv21[a + 1] = nv21[b + 1]
                nv21[b] = v; nv21[b + 1] = u
                a += 2; b -= 2
            }
        }
    }
}
