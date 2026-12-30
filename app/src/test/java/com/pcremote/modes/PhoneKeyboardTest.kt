package com.pcremote.modes

import android.view.KeyEvent
import android.view.View
import android.view.inputmethod.EditorInfo
import androidx.test.core.app.ApplicationProvider
import com.pcremote.agent.Msg
import com.pcremote.stream.KeyboardBarModel
import com.pcremote.stream.Mod
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36], application = android.app.Application::class)
class PhoneKeyboardTest {
    private val sent = mutableListOf<Msg>()
    private val bar = KeyboardBarModel()
    private var restarts = 0
    private val selection = mutableListOf<List<Int>>()
    private val keyboard = KeyConnection(View(ApplicationProvider.getApplicationContext()), SoftKeys(bar) { sent += it },
        { a, b, c, d -> selection += listOf(a, b, c, d) }, { restarts++ })

    private fun press(vk: Int) = listOf(Msg.Key(vk, true), Msg.Key(vk, false))
    private fun backspaces(n: Int) = List(n) { press(8) }.flatten()
    private fun down(code: Int, meta: Int = 0, repeat: Int = 0) = KeyEvent(0, 0, KeyEvent.ACTION_DOWN, code, repeat, meta)

    @Test fun `a held backspace deletes for as long as it is held, without restarting the keyboard`() {
        repeat(50) { keyboard.sendKeyEvent(down(KeyEvent.KEYCODE_DEL, repeat = it)) }
        keyboard.sendKeyEvent(KeyEvent(KeyEvent.ACTION_UP, KeyEvent.KEYCODE_DEL))
        assertEquals(backspaces(50), sent)
        assertEquals(0, restarts)
    }

    @Test fun `a keyboard that deletes text instead of pressing backspace does the same`() {
        repeat(50) { keyboard.deleteSurroundingText(1, 0) }
        assertEquals(backspaces(50), sent)
        assertEquals(0, restarts)
    }

    @Test fun `every key that goes down comes up at once`() {
        for (code in listOf(KeyEvent.KEYCODE_DEL, KeyEvent.KEYCODE_DPAD_LEFT, KeyEvent.KEYCODE_ENTER)) repeat(3) { keyboard.sendKeyEvent(down(code)) }
        sent.chunked(2).forEach { (a, b) -> assertEquals(a, (b as Msg.Key).copy(down = true)); assertFalse(b.down) }
    }

    @Test fun `holding backspace through a word being composed and on past it`() {
        keyboard.setComposingText("he", 1)
        keyboard.setComposingText("h", 1)
        keyboard.setComposingText("", 1)
        keyboard.deleteSurroundingText(1, 0)
        keyboard.deleteSurroundingText(1, 0)
        assertEquals(listOf<Msg>(Msg.Text("he")) + backspaces(4), sent)
    }

    @Test fun `a composed word is typed as it changes and not again when it is done`() {
        keyboard.setComposingText("ni", 1)
        keyboard.setComposingText("你", 1)
        keyboard.commitText("你", 1)
        keyboard.commitText("好", 1)
        assertEquals(listOf<Msg>(Msg.Text("ni")) + backspaces(2) + listOf(Msg.Text("你"), Msg.Text("好")), sent)
        assertEquals("", keyboard.getTextBeforeCursor(10, 0).toString())
        assertEquals(listOf(0, 0, -1, -1), selection.last())
    }

    @Test fun `text and the delete after it in one batch`() {
        keyboard.beginBatchEdit()
        keyboard.commitText("abc", 1)
        keyboard.deleteSurroundingText(1, 0)
        keyboard.endBatchEdit()
        assertEquals(listOf<Msg>(Msg.Text("abc")) + backspaces(1), sent)
        assertEquals("", keyboard.editable.toString())
    }

    @Test fun `a word taken up again in the same batch is not typed twice`() {
        keyboard.setComposingText("teh", 1)
        keyboard.beginBatchEdit()
        keyboard.finishComposingText()
        keyboard.setComposingRegion(0, 3)
        keyboard.commitText("the", 1)
        keyboard.endBatchEdit()
        assertEquals(listOf<Msg>(Msg.Text("teh")) + backspaces(2) + Msg.Text("he"), sent)
    }

    @Test fun `ctrl in the key row makes a letter a shortcut`() {
        bar.tap(Mod.CTRL, 0)
        keyboard.setComposingText("c", 1)
        assertEquals(listOf(Msg.Key(0x11, true), Msg.Key(0x43, true), Msg.Key(0x43, false), Msg.Key(0x11, false)), sent)
        assertEquals(1, restarts)
        sent.clear()
        keyboard.setComposingText("d", 1)
        assertEquals(listOf<Msg>(Msg.Text("d")), sent)
    }

    @Test fun `a keyboard with its own ctrl key`() {
        keyboard.sendKeyEvent(down(KeyEvent.KEYCODE_CTRL_LEFT, KeyEvent.META_CTRL_ON))
        keyboard.sendKeyEvent(down(KeyEvent.KEYCODE_V, KeyEvent.META_CTRL_ON))
        assertEquals(listOf(Msg.Key(0x11, true), Msg.Key(0x56, true), Msg.Key(0x56, false), Msg.Key(0x11, false)), sent)
    }

    @Test fun `enter, and a keyboard that clears the whole field`() {
        keyboard.performEditorAction(EditorInfo.IME_ACTION_DONE)
        assertEquals(press(13), sent)
        sent.clear()
        keyboard.deleteSurroundingText(Int.MAX_VALUE, 0)
        assertEquals(backspaces(32), sent)
    }

    @Test fun `the view gives the keyboard a connection and lets go of real keys with the focus`() {
        val view = KeyInputView(ApplicationProvider.getApplicationContext())
        view.keys = SoftKeys(bar) { sent += it }
        val info = EditorInfo()
        assertNotNull(view.onCreateInputConnection(info))
        assertEquals(EditorInfo.IME_FLAG_NO_EXTRACT_UI, info.imeOptions and EditorInfo.IME_FLAG_NO_EXTRACT_UI)
        var lost = 0
        view.lost = { lost++ }
        view.onWindowFocusChanged(false)
        assertEquals(1, lost)
    }
}
