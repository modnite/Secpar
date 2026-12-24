package com.pcremote.stream2

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraManager
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Handler
import androidx.core.content.ContextCompat

/** The transfers in cpp/secpar_usbcam.c. */
internal object UsbCamNative {
    val loaded = runCatching { System.loadLibrary("secparusbcam") }.isSuccess
    external fun open(fd: Int, endpoint: Int, iso: Boolean, packet: Int, packets: Int, count: Int): Long
    external fun read(handle: Long, out: ByteArray, sizes: IntArray, timeoutMs: Int): Int
    external fun close(handle: Long)
}

/** Webcams on USB that Android itself doesn't offer as cameras: most phones and tablets leave them out. */
object UsbCams {
    private const val PREFIX = "usb:"

    fun isUsb(id: String) = id.startsWith(PREFIX)

    private fun id(d: UsbDevice) = "$PREFIX%04x:%04x".format(d.vendorId, d.productId)

    private fun streams(d: UsbDevice) = (0 until d.interfaceCount).any {
        d.getInterface(it).run { interfaceClass == UsbConstants.USB_CLASS_VIDEO && interfaceSubclass == 2 }
    }

    private fun devices(ctx: Context): List<UsbDevice> {
        val usb = ctx.getSystemService(Context.USB_SERVICE) as? UsbManager ?: return emptyList()
        return runCatching { usb.deviceList.values.filter(::streams) }.getOrDefault(emptyList()).sortedBy { it.deviceName }.distinctBy(::id)
    }

    fun find(ctx: Context, id: String): UsbDevice? = devices(ctx).firstOrNull { id(it) == id }

    fun list(ctx: Context): List<Source> {
        if (!UsbCamNative.loaded) return emptyList()
        // Android has it already, under its own number.
        val cameras = ctx.getSystemService(Context.CAMERA_SERVICE) as? CameraManager
        if (cameras != null && runCatching { cameras.cameraIdList.any { cameras.getCameraCharacteristics(it).get(CameraCharacteristics.LENS_FACING) == CameraCharacteristics.LENS_FACING_EXTERNAL } }.getOrDefault(false)) return emptyList()
        return devices(ctx).map { d -> Source(id(d), d.productName?.trim()?.takeIf { it.isNotEmpty() }?.let { "USB: $it" } ?: "USB camera") }
    }
}

/**
 * Reads one USB webcam: asks for permission, agrees on a size with it (MJPEG) and gives each picture
 * to [picture] on its own thread, a whole JPEG. [ready] comes on [handler] once permission is there,
 * [lost] with a reason when it cannot go on.
 */
class UsbCam(
    private val context: Context,
    private val device: UsbDevice,
    private val height: Int,
    private val handler: Handler,
    private val ready: () -> Unit,
    private val picture: (ByteArray) -> Unit,
    private val lost: (String) -> Unit,
) {
    private val usb = context.getSystemService(Context.USB_SERVICE) as UsbManager
    @Volatile private var running = true
    private var answer: BroadcastReceiver? = null
    private var reading: Thread? = null

    init {
        if (usb.hasPermission(device)) go() else ask()
    }

    private fun ask() {
        val action = context.packageName + ".USB_CAMERA"
        val r = object : BroadcastReceiver() {
            override fun onReceive(c: Context, i: Intent) {
                forget()
                if (!running) return
                if (usb.hasPermission(device)) go() else lost(REFUSED)
            }
        }
        answer = r
        ContextCompat.registerReceiver(context, r, IntentFilter(action), null, handler, ContextCompat.RECEIVER_NOT_EXPORTED)
        runCatching {
            usb.requestPermission(device, PendingIntent.getBroadcast(context, 0, Intent(action).setPackage(context.packageName), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
        }.onFailure { handler.post { if (running) lost(REFUSED) } }
    }

    private fun forget() { answer?.let { runCatching { context.unregisterReceiver(it) } }; answer = null }

    private fun go() {
        handler.post { if (running) ready() }
        reading = Thread({
            val why = runCatching { read() }.getOrElse { "The USB camera could not be opened" }
            handler.post { if (running) lost(why ?: "The USB camera stopped") }
        }, "pcr-usbcam").apply { priority = Thread.MAX_PRIORITY; start() }
    }

    /** Waits for the camera to be let go, so that it can be opened again. */
    fun close() {
        running = false
        forget()
        reading?.join(1500)
    }

    private fun read(): String? {
        val c = usb.openDevice(device) ?: return "The USB camera could not be opened"
        try {
            val camera = Uvc.parse(c.rawDescriptors) ?: return "This USB camera has no format Secpar can read"
            val (frame, interval) = Uvc.pick(camera, height) ?: return "This USB camera has no format Secpar can read"
            val faces = (0 until device.interfaceCount).map(device::getInterface)
            val streaming = faces.filter { it.id == camera.face }
            val control = faces.firstOrNull { it.interfaceClass == UsbConstants.USB_CLASS_VIDEO && it.interfaceSubclass == 1 }
            control?.let { c.claimInterface(it, true) }
            if (streaming.isEmpty() || !c.claimInterface(streaming[0], true)) return "Another app has the USB camera"
            try {
                return stream(c, camera, frame, interval, streaming)
            } finally {
                streaming.firstOrNull { it.alternateSetting == 0 }?.let { c.setInterface(it) }
                c.releaseInterface(streaming[0])
                control?.let { c.releaseInterface(it) }
            }
        } finally {
            c.close()
        }
    }

    private fun stream(c: UsbDeviceConnection, camera: Uvc.Camera, frame: Uvc.Frame, interval: Int, faces: List<UsbInterface>): String? {
        faces.firstOrNull { it.alternateSetting == 0 }?.let { c.setInterface(it) }
        // Ask, hear what the camera makes of it, and settle on that.
        val probe = Uvc.probe(camera.version, frame, interval)
        val heard = probe.clone()
        if (c.controlTransfer(0x21, SET, PROBE, camera.face, probe, probe.size, 1000) < 0) return NO_START
        if (c.controlTransfer(0xA1, GET, PROBE, camera.face, heard, heard.size, 1000) < 26) probe.copyInto(heard)
        if (c.controlTransfer(0x21, SET, COMMIT, camera.face, heard, heard.size, 1000) < 0) return NO_START
        val payload = Uvc.payload(heard)
        val alt = Uvc.alt(camera, payload) ?: return NO_START
        if (alt.setting != 0 && faces.firstOrNull { it.alternateSetting == alt.setting }?.let { c.setInterface(it) } != true) return NO_START
        val packets = if (alt.iso) 32 else 1
        val packet = if (alt.iso) alt.bytes else BULK / alt.bytes.coerceAtLeast(1) * alt.bytes.coerceAtLeast(1)
        val handle = UsbCamNative.open(c.fileDescriptor, alt.endpoint, alt.iso, packet, packets, if (alt.iso) 8 else 16)
        if (handle == 0L) return NO_START
        try {
            val pictures = Uvc.Pictures(picture)
            val bulk = Uvc.Bulk(payload, packet, pictures)
            val data = ByteArray(packet * packets); val sizes = IntArray(packets)
            while (running) {
                val n = UsbCamNative.read(handle, data, sizes, 100)
                if (n < 0) return null
                var at = 0
                for (i in 0 until n) {
                    if (alt.iso) pictures.payload(data, at, sizes[i]) else bulk.transfer(data, sizes[i])
                    at += maxOf(0, sizes[i])
                }
            }
        } finally {
            UsbCamNative.close(handle)
        }
        return null
    }

    companion object {
        const val REFUSED = "Allow Secpar to use the USB camera"
        private const val NO_START = "The USB camera could not start"
        private const val SET = 0x01
        private const val GET = 0x81
        private const val PROBE = 0x0100
        private const val COMMIT = 0x0200
        private const val BULK = 16 * 1024
    }
}
