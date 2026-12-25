package com.pcremote.stream2

import android.app.Activity
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.PowerManager
import android.util.Log
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive

/** Follows the device's heat into [heat] while [on]; [changed] when it takes a step. */
@Composable
internal fun HeatEffect(on: Boolean, heat: HeatSteps, changed: () -> Unit) {
    val ctx = LocalContext.current
    val tell by rememberUpdatedState(changed)
    LaunchedEffect(on) {
        if (!on || Build.VERSION.SDK_INT < 29) return@LaunchedEffect
        val power = ctx.getSystemService(PowerManager::class.java) ?: return@LaunchedEffect
        var before = -1
        while (isActive) {
            val status = power.currentThermalStatus
            val now = android.os.SystemClock.elapsedRealtime()
            if (status != before) { Log.i("PcrHeat", "thermal status $status"); before = status }
            if (!heat.held(now) && heat.update(status, now)) { Log.i("PcrHeat", "thermal status $status, ${heat.steps} steps down"); tell() }
            delay(5_000)
        }
    }
}

/** Headphones pulled out or gone: [mute] before the speaker takes over, as media apps do. */
@Composable
internal fun HeadphonesEffect(on: Boolean, mute: () -> Unit) {
    val ctx = LocalContext.current
    val act by rememberUpdatedState(mute)
    DisposableEffect(on) {
        if (!on) return@DisposableEffect onDispose {}
        val gone = object : BroadcastReceiver() { override fun onReceive(c: Context, i: Intent) = act() }
        androidx.core.content.ContextCompat.registerReceiver(ctx, gone, IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY), androidx.core.content.ContextCompat.RECEIVER_NOT_EXPORTED)
        onDispose { runCatching { ctx.unregisterReceiver(gone) } }
    }
}

/** With "Pause other sound" on: other players pause while the computer is [sounding], and go on after it. */
@Composable
internal fun OtherSoundEffect(on: Boolean, sounding: () -> Boolean) {
    val ctx = LocalContext.current
    val heard by rememberUpdatedState(sounding)
    LaunchedEffect(on) {
        if (!on) return@LaunchedEffect
        val manager = ctx.getSystemService(AudioManager::class.java) ?: return@LaunchedEffect
        // Transient: a player told so starts again by itself. What happens to the focus later changes nothing here.
        val ask = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN_TRANSIENT)
            .setAudioAttributes(AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_GAME).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build())
            .setOnAudioFocusChangeListener {}.build()
        var held = false
        try {
            while (true) {
                val now = heard()
                if (now && !held) held = manager.requestAudioFocus(ask) == AudioManager.AUDIOFOCUS_REQUEST_GRANTED
                else if (!now && held) { manager.abandonAudioFocusRequest(ask); held = false }
                delay(300)
            }
        } finally { if (held) manager.abandonAudioFocusRequest(ask) }
    }
}

/** Holds the screen at the stream's rate where it stayed at 60 Hz although the video asked for more. */
@Composable
internal fun ScreenRateEffect(fps: Int) {
    val activity = LocalContext.current as? Activity ?: return
    DisposableEffect(activity, fps) {
        val window = activity.window
        fun set(id: Int) { window.attributes = window.attributes.apply { preferredDisplayModeId = id } }
        val look = Runnable {
            val display = window.decorView.display ?: return@Runnable
            fun of(m: android.view.Display.Mode) = ScreenMode(m.modeId, m.physicalWidth, m.physicalHeight, m.refreshRate)
            val id = screenModeFor(fps, of(display.mode), display.supportedModes.map(::of))
            if (id != 0) { Log.i("PcrVideo", "the screen stayed at ${display.mode.refreshRate} Hz for $fps fps; asking for mode $id"); set(id) }
        }
        // The system first gets the time to follow the video by itself.
        if (fps > 60) window.decorView.postDelayed(look, 3_000)
        onDispose { window.decorView.removeCallbacks(look); if (window.attributes.preferredDisplayModeId != 0) set(0) }
    }
}
