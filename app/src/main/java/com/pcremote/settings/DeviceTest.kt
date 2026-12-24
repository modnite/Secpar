package com.pcremote.settings

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import com.pcremote.prs.CamStep
import com.pcremote.stream2.CamCapture
import com.pcremote.stream2.MicCapture
import com.pcremote.ui.components.FlatDropdown
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.theme.LocalMidnight
import kotlinx.coroutines.delay
import kotlin.math.log10

/** How full the level bar is for a loudest sample of [peak] (0 to 1): -60 dB is empty, as on the desktop. */
internal fun levelBar(peak: Float): Float = ((20f * log10(peak.coerceAtLeast(1e-6f)) + 60f) / 60f).coerceIn(0f, 1f)

/** Layout review: "on", "wait", "quiet" or "error" shows a running test without a device. */
object ReviewDeviceTest { var state = "" }

/**
 * A microphone or camera with its Test button. Testing shows the level or the picture that would be
 * sent, on this device only. Nothing opens before Test is tapped, and it closes when the page or
 * the app is left.
 */
@Composable
internal fun DeviceRow(label: String, camera: Boolean, source: String, value: String, options: List<String>, onPick: (Int) -> Unit) {
    val ctx = LocalContext.current
    val c = LocalMidnight.current
    val review = ReviewDeviceTest.state
    var on by remember { mutableStateOf(review.isNotEmpty() && review != "error") }
    var problem by remember { mutableStateOf(if (review == "error") (if (camera) "Another app took the camera" else "This device's microphone could not be opened") else null) }
    var picture by remember { mutableStateOf<Bitmap?>(null) }
    var peak by remember { mutableFloatStateOf(0f) }
    val permission = if (camera) Manifest.permission.CAMERA else Manifest.permission.RECORD_AUDIO
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        if (granted) on = true
        else problem = "Allow Secpar to use the ${if (camera) "camera" else "microphone"} in Android's settings"
    }
    Row(Modifier.fillMaxWidth().padding(end = 8.dp, top = 6.dp), verticalAlignment = Alignment.Bottom) {
        FlatDropdown(label, value, options, { problem = null; onPick(it) }, Modifier.weight(1f).padding(end = 8.dp))
        GhostButton(if (on) "Stop" else "Test", {
            problem = null
            if (on) on = false
            else if (ContextCompat.checkSelfPermission(ctx, permission) == PackageManager.PERMISSION_GRANTED) on = true
            else ask.launch(permission)
        }, compact = true)
    }
    if (on && review.isEmpty()) {
        val owner = androidx.lifecycle.compose.LocalLifecycleOwner.current
        DisposableEffect(source, owner) {
            val main = android.os.Handler(android.os.Looper.getMainLooper())
            var open = true
            val failed: (String) -> Unit = { why ->
                main.post { if (open) { problem = why.replaceFirstChar { it.uppercase() }; on = false } }
            }
            val stop: () -> Unit
            if (camera) {
                val small = BitmapFactory.Options().apply { inSampleSize = 2 }
                val cam = CamCapture(ctx, source, 720, object : com.pcremote.stream2.CamOut {
                    override val step = CamStep(70, 15)
                    override fun send(packet: ByteArray) {
                        BitmapFactory.decodeByteArray(packet, 8, packet.size - 8, small)?.let { b -> main.post { if (open) picture = b } }
                    }
                }, failed)
                stop = cam::stop
            } else {
                val mic = MicCapture(ctx, source, {}, failed) { p -> main.post { if (open) peak = p } }
                stop = mic::stop
            }
            val watch = androidx.lifecycle.LifecycleEventObserver { _, event -> if (event == androidx.lifecycle.Lifecycle.Event.ON_STOP) on = false }
            owner.lifecycle.addObserver(watch)
            onDispose {
                open = false
                owner.lifecycle.removeObserver(watch)
                stop()
                picture = null; peak = 0f
            }
        }
    }
    problem?.let { Text(it, color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 4.dp, bottom = 4.dp)) }
    if (!on) return
    if (camera) {
        Box(Modifier.padding(top = 4.dp, end = 8.dp, bottom = 8.dp).widthIn(max = 420.dp).fillMaxWidth().aspectRatio(16f / 9f)
            .clip(RoundedCornerShape(8.dp)).background(c.bg), contentAlignment = Alignment.Center) {
            val shown = if (review == "on") remember { Bitmap.createBitmap(16, 9, Bitmap.Config.ARGB_8888).apply { eraseColor(0xFF356C8C.toInt()) } } else picture
            if (shown != null) Image(shown.asImageBitmap(), "Camera", Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
            // A spinner never comes to rest, which the layout review waits for.
            else if (review.isNotEmpty()) CircularProgressIndicator({ 0.3f }, Modifier.height(24.dp).aspectRatio(1f), color = c.textDim, strokeWidth = 2.dp)
            else CircularProgressIndicator(Modifier.height(24.dp).aspectRatio(1f), color = c.textDim, strokeWidth = 2.dp)
        }
    } else {
        var level by remember { mutableFloatStateOf(if (review == "on") 0.7f else 0f) }
        var quiet by remember { mutableStateOf(review == "quiet") }
        if (review.isEmpty()) LaunchedEffect(source) {
            var heardMs = 0L
            while (true) {
                val now = levelBar(peak)
                level = maxOf(now, level - 0.05f)
                heardMs = if (now > 0f) 0L else heardMs + 33
                quiet = heardMs > 4_000
                delay(33)
            }
        }
        Column(Modifier.fillMaxWidth().padding(top = 4.dp, end = 8.dp, bottom = 4.dp)) {
            Box(Modifier.fillMaxWidth().height(6.dp).clip(RoundedCornerShape(3.dp)).background(c.bg)) {
                Box(Modifier.fillMaxWidth(level).fillMaxHeight().clip(RoundedCornerShape(3.dp)).background(c.accent))
            }
            if (quiet) Text("No sound from this microphone", color = c.textDim, style = MaterialTheme.typography.bodySmall, modifier = Modifier.padding(top = 4.dp))
        }
    }
}
