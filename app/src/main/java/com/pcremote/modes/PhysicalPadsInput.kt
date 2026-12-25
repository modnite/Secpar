package com.pcremote.modes

import android.content.Context
import android.hardware.input.InputManager
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.SystemClock
import android.os.VibratorManager
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.platform.LocalContext
import com.pcremote.MainActivity
import com.pcremote.agent.Msg
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** Android events from physical controllers into [PhysicalPads]. */
object PadInput {
    private fun fromPad(source: Int) = source and InputDevice.SOURCE_GAMEPAD == InputDevice.SOURCE_GAMEPAD

    /** True when the key was a controller button and was taken. */
    fun key(pads: PhysicalPads, e: KeyEvent): Boolean {
        if (!fromPad(e.source) || !PhysicalPads.isPadKey(e.keyCode)) return false
        return when (e.action) {
            KeyEvent.ACTION_DOWN -> if (e.repeatCount > 0) true else pads.key(e.deviceId, e.keyCode, true)
            KeyEvent.ACTION_UP -> pads.key(e.deviceId, e.keyCode, false)
            else -> false
        }
    }

    fun motion(pads: PhysicalPads, e: MotionEvent): Boolean {
        if (e.source and InputDevice.SOURCE_JOYSTICK != InputDevice.SOURCE_JOYSTICK || e.actionMasked != MotionEvent.ACTION_MOVE) return false
        val d = e.device ?: return false
        fun has(axis: Int) = d.getMotionRange(axis, e.source) != null
        fun v(axis: Int) = if (has(axis)) e.getAxisValue(axis) else 0f
        val rightOnRxRy = has(MotionEvent.AXIS_RX) && has(MotionEvent.AXIS_RY)
        val (rx, ry) = if (rightOnRxRy) v(MotionEvent.AXIS_RX) to v(MotionEvent.AXIS_RY) else v(MotionEvent.AXIS_Z) to v(MotionEvent.AXIS_RZ)
        val (lt, rt) = when {
            has(MotionEvent.AXIS_LTRIGGER) || has(MotionEvent.AXIS_RTRIGGER) -> v(MotionEvent.AXIS_LTRIGGER) to v(MotionEvent.AXIS_RTRIGGER)
            has(MotionEvent.AXIS_BRAKE) || has(MotionEvent.AXIS_GAS) -> v(MotionEvent.AXIS_BRAKE) to v(MotionEvent.AXIS_GAS)
            rightOnRxRy -> v(MotionEvent.AXIS_Z).coerceAtLeast(0f) to v(MotionEvent.AXIS_RZ).coerceAtLeast(0f)
            else -> 0f to 0f
        }
        fun hat(x: Float) = if (x < -0.5f) -1 else if (x > 0.5f) 1 else 0
        return pads.axes(
            e.deviceId,
            PadAxes(v(MotionEvent.AXIS_X), v(MotionEvent.AXIS_Y), rx, ry, lt, rt, hat(v(MotionEvent.AXIS_HAT_X)), hat(v(MotionEvent.AXIS_HAT_Y))),
        )
    }

    /** Rumble from the host to the controller that owns pad [id]: [lo] on its large motor, [hi] on the small one. */
    fun rumble(pads: PhysicalPads, id: Int, lo: Int, hi: Int) {
        val device = pads.deviceOf(id)?.let(InputDevice::getDevice) ?: return
        fun shot(level: Int) = VibrationEffect.createOneShot(RUMBLE_MS, level.coerceIn(1, 255))
        if (Build.VERSION.SDK_INT >= 31) {
            val motors = device.vibratorManager
            val ids = motors.vibratorIds
            if (lo == 0 && hi == 0) { motors.cancel(); return }
            // Nothing documents the order; every controller Moonlight tried lists the small motor first.
            if (ids.size >= 2 && motors.getVibrator(ids[0]).hasAmplitudeControl() && motors.getVibrator(ids[1]).hasAmplitudeControl()) {
                val both = android.os.CombinedVibration.startParallel()
                if (hi > 0) both.addVibrator(ids[0], shot(hi))
                if (lo > 0) both.addVibrator(ids[1], shot(lo))
                motors.vibrate(both.combine())
                return
            }
        }
        val vibrator: Vibrator? = if (Build.VERSION.SDK_INT >= 31) device.vibratorManager.defaultVibrator
        else @Suppress("DEPRECATION") device.vibrator
        if (vibrator?.hasVibrator() != true) return
        val level = maxOf(lo, hi)
        if (level == 0) vibrator.cancel() else vibrator.vibrate(shot(level))
    }

    /** One rumble's length. The host only speaks up when it changes, so a longer one is renewed by [hold]. */
    const val RUMBLE_MS = 5_000L

    /** Plays a rumble again until it is replaced or stopped (this is cancelled), a minute at most. */
    suspend fun hold(play: () -> Unit) = repeat(15) { play(); kotlinx.coroutines.delay(RUMBLE_MS - 1_000) }
}

/**
 * Forwards physical controllers while this screen is up. [enabled] is true when the host offers
 * `pad`. [firstId] is the lowest pad id they may use (the on-screen pad keeps 0).
 */
@Composable
fun PhysicalPadsEffect(send: (Msg) -> Unit, incoming: Flow<Msg>?, enabled: Boolean, firstId: Int = 0, keepOnDispose: Boolean = false,
                       /** Off while the control connection is down: a stop couldn't arrive, so no rumble is renewed. */
                       online: Boolean = true) {
    val ctx = LocalContext.current
    val activity = ctx as? MainActivity
    val currentSend by rememberUpdatedState(send)
    val pads = remember(enabled, firstId) {
        if (enabled) PhysicalPads({ m -> currentSend(m) }, firstId) else null
    }
    DisposableEffect(pads, keepOnDispose) {
        activity?.physicalPads = pads
        val manager = ctx.getSystemService(Context.INPUT_SERVICE) as InputManager
        val listener = object : InputManager.InputDeviceListener {
            override fun onInputDeviceAdded(deviceId: Int) {}
            override fun onInputDeviceChanged(deviceId: Int) {}
            override fun onInputDeviceRemoved(deviceId: Int) { pads?.removed(deviceId) }
        }
        if (pads != null) manager.registerInputDeviceListener(listener, null)
        onDispose {
            if (pads != null) manager.unregisterInputDeviceListener(listener)
            // Rumble would otherwise run on for up to five seconds after leaving.
            if (pads != null) for (id in firstId..PhysicalPads.MAX_ID) PadInput.rumble(pads, id, 0, 0)
            if (keepOnDispose) pads?.neutralize() else pads?.releaseAll()
            if (activity?.physicalPads === pads) activity?.physicalPads = null
        }
    }
    LaunchedEffect(pads) {
        if (pads != null) while (true) {
            // Asleep until a controller does something or a state is due again.
            pads.flush(SystemClock.uptimeMillis())
            val next = pads.nextMs(SystemClock.uptimeMillis())
            if (next == null) pads.changed.receive() else withTimeoutOrNull(next) { pads.changed.receive() }
        }
    }
    LaunchedEffect(pads, incoming, online) {
        if (pads == null || !online) return@LaunchedEffect
        val playing = mutableMapOf<Int, kotlinx.coroutines.Job>()
        incoming?.collect { m ->
            if (m !is Msg.Rumble) return@collect
            playing.remove(m.id)?.cancel()
            if (m.lo == 0 && m.hi == 0) PadInput.rumble(pads, m.id, 0, 0)
            else playing[m.id] = launch { PadInput.hold { PadInput.rumble(pads, m.id, m.lo, m.hi) } }
        }
    }
}
