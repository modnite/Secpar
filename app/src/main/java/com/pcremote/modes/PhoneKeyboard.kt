package com.pcremote.modes

import android.content.ClipboardManager
import android.content.Context
import android.os.Bundle
import android.text.Editable
import android.text.InputType
import android.text.Selection
import android.view.KeyEvent
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import androidx.compose.foundation.layout.size
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.pcremote.agent.Msg
import com.pcremote.stream.KeyboardBarModel
import com.pcremote.stream.pressAll
import com.pcremote.stream.releaseAll
import com.pcremote.stream2.DesktopInput

/**
 * Keys from the phone's keyboard, for the computer. Each one is sent down and up at once, and a key
 * held on the phone is sent again at the phone's own rate. The computer never holds one of these
 * down, so losing the release cannot leave it repeating.
 */
internal class SoftKeys(private val bar: KeyboardBarModel, private val send: (Msg) -> Unit) {
    val chordWaiting get() = bar.anyActive()

    fun key(vk: Int, with: List<Int> = emptyList()) =
        (pressAll(with) + bar.key(vk) + releaseAll(with)).forEach { send(it.toMsg()) }

    fun text(s: String) { if (s.isNotEmpty()) send(Msg.Text(s)) }

    /** Text while Ctrl, Alt, Shift or Win is on in the key row: letters go as keys, so they combine. */
    fun chord(s: String) = s.forEach { ch -> charVk(ch)?.let { key(it) } ?: text(ch.toString()) }

    /** A key event from the keyboard app. False when it is Android's to handle (Back, volume). */
    @Suppress("DEPRECATION")
    fun event(e: KeyEvent): Boolean {
        if (e.action == KeyEvent.ACTION_MULTIPLE) { e.characters?.let(::text); return e.characters != null }
        if (e.keyCode == KeyEvent.KEYCODE_BACK) return false
        val vk = DesktopInput.virtualKey(e.keyCode, 0) ?: return false
        // The keyboard's own Ctrl or Shift arrives with each key it changes.
        if (e.action != KeyEvent.ACTION_DOWN || vk in MODIFIERS) return true
        val with = buildList {
            if (e.isCtrlPressed) add(0x11)
            if (e.isAltPressed) add(0x12)
            if (e.isMetaPressed) add(0x5B)
        }
        val ch = e.unicodeChar
        if (with.isEmpty() && !chordWaiting && ch > ' '.code) text(String(Character.toChars(ch)))
        else key(vk, if (e.isShiftPressed) with + 0x10 else with)
        return true
    }

    private companion object { val MODIFIERS = setOf(0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C) }
}

/** Letters, digits and space as virtual keys, so Ctrl, Alt, Shift and Win combine with them. */
internal fun charVk(ch: Char): Int? = when (ch) {
    in 'a'..'z' -> ch.uppercaseChar().code
    in 'A'..'Z', in '0'..'9' -> ch.code
    ' ' -> 0x20
    else -> null
}

/**
 * What the keyboard app types into. Only the word it is still composing is kept (Chinese, Korean,
 * swiped words); the rest is on the computer already. To the keyboard the field is then empty, so a
 * held Backspace comes as one Backspace after another. The keyboard is not restarted in between:
 * that ended the hold after one letter.
 */
internal class KeyConnection(private val view: View, private val keys: SoftKeys,
    /** Selection and composition, as the keyboard app has to hear them. */
    private val report: (Int, Int, Int, Int) -> Unit,
    private val restart: () -> Unit,
) : BaseInputConnection(view, true) {
    private val held: Editable = Editable.Factory.getInstance().newEditable("")
    private var batches = 0
    private var editing = false

    override fun getEditable(): Editable = held

    override fun beginBatchEdit(): Boolean { batches++; return true }
    override fun endBatchEdit(): Boolean {
        if (batches > 0) batches--
        settle()
        return batches > 0
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int) = edit { super.commitText(text ?: "", newCursorPosition) }
    override fun setComposingText(text: CharSequence?, newCursorPosition: Int) = edit { super.setComposingText(text ?: "", newCursorPosition) }
    override fun finishComposingText() = edit { super.finishComposingText() }

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int) = delete(beforeLength) { super.deleteSurroundingText(beforeLength, afterLength) }
    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int) =
        delete(beforeLength) { super.deleteSurroundingTextInCodePoints(beforeLength, afterLength) }

    /** What is not held here any more is deleted on the computer. */
    private fun delete(before: Int, op: () -> Boolean): Boolean {
        val here = held.length
        edit(op)
        if (held.isEmpty()) repeat((before - here).coerceIn(0, MAX_DELETE)) { keys.key(BACKSPACE) }
        return true
    }

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_DOWN) edit { super.finishComposingText() }
        return keys.event(event) || super.sendKeyEvent(event)
    }

    override fun performEditorAction(actionCode: Int): Boolean { edit { super.finishComposingText() }; keys.key(ENTER); return true }

    override fun performContextMenuAction(id: Int): Boolean {
        when (id) {
            android.R.id.paste, android.R.id.pasteAsPlainText -> {
                val clip = view.context.getSystemService(ClipboardManager::class.java)?.primaryClip
                if (clip != null && clip.itemCount > 0) keys.text(clip.getItemAt(0).coerceToText(view.context).toString())
            }
            android.R.id.selectAll -> keys.key('A'.code, CTRL)
            android.R.id.copy -> keys.key('C'.code, CTRL)
            android.R.id.cut -> keys.key('X'.code, CTRL)
            else -> return false
        }
        return true
    }

    override fun performPrivateCommand(action: String?, data: Bundle?) = false

    /** Runs [op] on the held text, then types on the computer what it changed. */
    private fun edit(op: () -> Boolean): Boolean {
        val old = held.toString()
        editing = true
        try { op() } finally { editing = false }
        val (gone, typed) = typedChange(old, held.toString())
        val chord = typed.isNotEmpty() && keys.chordWaiting
        repeat(gone) { keys.key(BACKSPACE) }
        if (chord) {
            keys.chord(typed)
            // Ctrl+C is no "c" to go on composing with.
            drop(); restart()
        } else keys.text(typed)
        settle()
        return true
    }

    private fun drop() { removeComposingSpans(held); held.clear(); Selection.setSelection(held, 0) }

    private fun settle() {
        if (editing || batches > 0) return
        val from = getComposingSpanStart(held); val to = getComposingSpanEnd(held)
        if (from in 0 until to) report(Selection.getSelectionStart(held), Selection.getSelectionEnd(held), from, to)
        else { drop(); report(0, 0, -1, -1) }
    }

    private companion object {
        const val BACKSPACE = 0x08
        const val ENTER = 0x0D
        /** A keyboard that asks to clear a whole field must not empty the document on the computer. */
        const val MAX_DELETE = 32
        val CTRL = listOf(0x11)
    }
}

/** Holds the focus while the phone's keyboard is up. Draws nothing. */
internal class KeyInputView(context: Context) : View(context) {
    var keys: SoftKeys? = null
    /** A keyboard with real keys: they go down and up as pressed. */
    var hardware: (KeyEvent) -> Boolean = { false }
    /** The focus is gone: what a real keyboard holds has to come up. */
    var lost: () -> Unit = {}
    private val imm get() = context.getSystemService(InputMethodManager::class.java)

    init { isFocusable = true; isFocusableInTouchMode = true; if (android.os.Build.VERSION.SDK_INT >= 26) defaultFocusHighlightEnabled = false }

    override fun onCheckIsTextEditor() = true

    override fun onCreateInputConnection(out: EditorInfo): InputConnection? {
        val keys = keys ?: return null
        out.inputType = InputType.TYPE_CLASS_TEXT
        out.imeOptions = EditorInfo.IME_ACTION_NONE or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_FLAG_NO_EXTRACT_UI
        out.initialSelStart = 0; out.initialSelEnd = 0
        return KeyConnection(this, keys, { s, e, cs, ce -> imm?.updateSelection(this, s, e, cs, ce) }, { imm?.restartInput(this) })
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent) = key(event) || super.onKeyDown(keyCode, event)
    override fun onKeyUp(keyCode: Int, event: KeyEvent) = key(event) || super.onKeyUp(keyCode, event)
    private fun key(e: KeyEvent) = if (e.device?.isVirtual == false) hardware(e) else keys?.event(e) == true

    override fun onFocusChanged(gained: Boolean, direction: Int, previous: android.graphics.Rect?) {
        super.onFocusChanged(gained, direction, previous)
        if (!gained) lost()
    }
    override fun onWindowFocusChanged(has: Boolean) { super.onWindowFocusChanged(has); if (!has) lost() }
    override fun onDetachedFromWindow() { lost(); super.onDetachedFromWindow() }
}

/** Puts the phone's keyboard up and sends what it types. [ask] counts the times it was asked for. */
@Composable
internal fun KeyInput(send: (Msg) -> Unit, bar: KeyboardBarModel, ask: Int, desktop: DesktopInput) {
    val sendNow by rememberUpdatedState(send)
    val window = (LocalContext.current as? android.app.Activity)?.window
    val view = remember { arrayOfNulls<KeyInputView>(1) }
    fun ime() = view[0]?.let { v -> window?.let { WindowCompat.getInsetsController(it, v) } }
    DisposableEffect(window) {
        // The keyboard's height comes as an inset; the picture stays where it is.
        val before = window?.attributes?.softInputMode
        @Suppress("DEPRECATION")
        window?.setSoftInputMode(WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE)
        onDispose {
            ime()?.hide(WindowInsetsCompat.Type.ime())
            before?.let { window.setSoftInputMode(it) }
        }
    }
    AndroidView({ context ->
        KeyInputView(context).apply {
            keys = SoftKeys(bar) { sendNow(it) }; hardware = desktop::key; lost = desktop::release
            view[0] = this
        }
    }, Modifier.size(1.dp))
    LaunchedEffect(ask) {
        view[0]?.let { v -> v.post { v.requestFocus(); ime()?.show(WindowInsetsCompat.Type.ime()) } }
    }
}
