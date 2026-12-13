package com.pcremote.stream2

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.ImageFormat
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
import android.util.Range
import android.view.Surface
import android.view.WindowManager
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer

/**
 * This device's camera, sent to the host while the stream runs, as the desktop client does
 * (desktop/src/cam.rs; docs/stream-protocol.md, Camera): the chosen camera (the front one by
 * default) at 1280x720, each
 * picture a JPEG of quality 70, at most 30 a second. The host shows it as "Secpar Camera".
 *
 * [send] gets (frame number, captureUs u64 big-endian then the JPEG). [failed] gets a short reason
 * once capture cannot go on; capture has stopped by then.
 */
class CamCapture(
    private val context: Context,
    /** A camera id from [CamSources], or automatic (the front camera). */
    private val source: String,
    private val send: (Int, ByteArray) -> Unit,
    private val failed: (String) -> Unit,
) {
    private val thread = HandlerThread("pcr-cam").apply { start() }
    private val handler = Handler(thread.looper)
    @Volatile private var running = true
    private var camera: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var reader: ImageReader? = null
    private var number = 0
    private var lastUs = 0L
    private var upsideDown = false

    init { handler.post(::open) }

    fun stop() {
        running = false
        handler.post {
            runCatching { session?.close() }
            runCatching { camera?.close() }
            runCatching { reader?.close() }
            thread.quitSafely()
        }
        runCatching { thread.join(1000) }
    }

    private fun fail(reason: String) {
        if (!running) return
        running = false
        runCatching { session?.close() }; runCatching { camera?.close() }; runCatching { reader?.close() }
        thread.quitSafely()
        failed(reason)
    }

    @SuppressLint("MissingPermission") // asked for before a CamCapture exists
    private fun open() {
        val manager = context.getSystemService(Context.CAMERA_SERVICE) as CameraManager
        val id = source.takeIf { it.isNotEmpty() && usable(manager, it) } ?: pick(manager) ?: return fail("This device has no camera Secpar can use")
        val info = manager.getCameraCharacteristics(id)
        // Landscape is what the host shows. A sensor mounted the other way round for how the device
        // is held comes out upside down, so that one case is turned; portrait is sent as it is.
        val sensor = info.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0
        val front = info.get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT
        @Suppress("DEPRECATION")
        val display = (context.getSystemService(Context.WINDOW_SERVICE) as WindowManager).defaultDisplay.rotation * 90
        val turn = if (front) (sensor + display) % 360 else (sensor - display + 360) % 360
        upsideDown = turn == 180
        val images = ImageReader.newInstance(WIDTH, HEIGHT, ImageFormat.YUV_420_888, 3)
        reader = images
        images.setOnImageAvailableListener({ r -> r.acquireLatestImage()?.use { picture(it) } }, handler)
        try {
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(device: CameraDevice) {
                    if (!running) { device.close(); return }
                    camera = device
                    start(device, images.surface)
                }
                override fun onDisconnected(device: CameraDevice) { device.close(); fail("Another app took the camera") }
                override fun onError(device: CameraDevice, error: Int) { device.close(); fail("This device's camera could not be opened") }
            }, handler)
        } catch (e: Exception) {
            fail("This device's camera could not be opened")
        }
    }

    @Suppress("DEPRECATION") // the list form works back to Android 7
    private fun start(device: CameraDevice, surface: Surface) {
        try {
            device.createCaptureSession(listOf(surface), object : CameraCaptureSession.StateCallback() {
                override fun onConfigured(s: CameraCaptureSession) {
                    if (!running) { s.close(); return }
                    session = s
                    val request = device.createCaptureRequest(CameraDevice.TEMPLATE_RECORD).apply {
                        addTarget(surface)
                        set(CaptureRequest.CONTROL_AE_TARGET_FPS_RANGE, Range(15, 30))
                    }.build()
                    runCatching { s.setRepeatingRequest(request, null, handler) }.onFailure { fail("This device's camera stopped") }
                }
                override fun onConfigureFailed(s: CameraCaptureSession) { fail("This device's camera can't send 1280x720") }
            }, handler)
        } catch (e: Exception) {
            fail("This device's camera could not be opened")
        }
    }

    private fun picture(image: Image) {
        if (!running) return
        val nowUs = System.nanoTime() / 1000
        if (nowUs - lastUs < 30_000) return // at most about 30 a second
        lastUs = nowUs
        val nv21 = nv21(image)
        if (upsideDown) turn(nv21)
        val jpeg = ByteArrayOutputStream(96 * 1024)
        if (!YuvImage(nv21, ImageFormat.NV21, WIDTH, HEIGHT, null).compressToJpeg(Rect(0, 0, WIDTH, HEIGHT), 70, jpeg)) return
        val bytes = jpeg.toByteArray()
        val captureUs = System.currentTimeMillis() * 1000
        send(number++, ByteBuffer.allocate(8 + bytes.size).putLong(captureUs).put(bytes).array())
    }

    companion object {
        const val WIDTH = 1280
        const val HEIGHT = 720

        /** Whether camera [id] is there and can give 1280x720. */
        fun usable(manager: CameraManager, id: String): Boolean = runCatching {
            val map = manager.getCameraCharacteristics(id).get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
            map?.getOutputSizes(ImageFormat.YUV_420_888)?.any { it.width == WIDTH && it.height == HEIGHT } == true
        }.getOrDefault(false)

        /** The front camera if it can give 1280x720, else any that can. */
        fun pick(manager: CameraManager): String? = runCatching {
            val usable = manager.cameraIdList.filter { id -> usable(manager, id) }
            usable.firstOrNull { manager.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_FRONT }
                ?: usable.firstOrNull()
        }.getOrNull()

        /** Whether this device has a camera that can be sent at all. */
        fun supported(context: Context): Boolean =
            pick(context.getSystemService(Context.CAMERA_SERVICE) as CameraManager) != null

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
            val ps = u.pixelStride; val rs = u.rowStride
            for (row in 0 until h / 2) for (col in 0 until w / 2) {
                val i = row * rs + col * ps
                out[at++] = v.buffer.get(i)
                out[at++] = u.buffer.get(i)
            }
            return out
        }

        /** Turns an NV21 picture round by 180 degrees, in place. */
        fun turn(nv21: ByteArray) {
            val luma = WIDTH * HEIGHT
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
