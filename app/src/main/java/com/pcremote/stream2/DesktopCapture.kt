package com.pcremote.stream2

/** Explicit user choice outlives pointer capture and focus callbacks. */
class DesktopCapture(private val releaseInput: () -> Unit, private val nativeCapture: (Boolean) -> Unit, val freePointer: Boolean) {
    constructor(releaseInput: () -> Unit, nativeCapture: (Boolean) -> Unit) : this(releaseInput, nativeCapture, false)
    var requested = false; private set
    /** The stream menu or the key bar is open: keys belong to the app, not the computer. */
    var uiOpen = false; private set
    private var focused = true
    val forwarding get() = requested && !uiOpen && focused
    /** The host hid its pointer (a game) while a mouse was over the picture: the mouse is captured
     * and sends movements until the host shows its pointer again, or the capture shortcut lets it go. */
    var hostRelative = false; private set
    private var hostReleased = false
    /** A mouse sends movements, captured: chosen by the person, or asked for by the host. */
    val relative get() = !freePointer || (hostRelative && !hostReleased && !escaped)
    /** The mouse pushed past the picture into a black bar (LetterboxEscape): free until it has
     * left the picture and comes back over it. */
    var escaped = false; private set
    private var leftPicture = false

    fun setHostRelative(on: Boolean) {
        if (on == hostRelative) return
        hostRelative = on
        if (!on) { hostReleased = false; escaped = false }
        refresh()
    }
    /** A click on the picture after the shortcut let go: the host gets the mouse back. */
    fun pictureClicked() {
        if (!hostReleased) return
        hostReleased = false
        refresh()
    }
    /** Let go into a black bar, so the stream bar there can be reached. */
    fun escape() {
        if (!hostRelative || hostReleased || escaped) return
        escaped = true
        leftPicture = false
        refresh()
    }
    /** Where the free mouse is: back over the picture after leaving it, the host gets it again. */
    fun pointerInPicture(inside: Boolean) {
        if (!escaped) return
        if (!inside) leftPicture = true
        else if (leftPicture) { escaped = false; refresh() }
    }
    /** The capture shortcut while the host holds the mouse: back to a free pointer until the host shows its own again. */
    fun releaseHost() {
        if (!hostRelative || hostReleased) return
        hostReleased = true
        refresh()
    }

    fun setRequested(on: Boolean) {
        requested = on
        refresh()
    }
    fun toggle() = setRequested(!requested)
    fun setUiOpen(open: Boolean) {
        uiOpen = open
        if (open && !freePointer) requested = false
        refresh()
    }
    fun refresh() {
        if (!forwarding) releaseInput()
        nativeCapture(forwarding && relative)
    }
    fun lostFocus() {
        focused = false
        if (!freePointer) requested = false
        refresh()
    }
    fun gainedFocus() { focused = true; refresh() }
}

enum class CaptureShortcut(val label: String) {
    CTRL_ALT_E("Ctrl+Alt+E"), CTRL_ALT_G("Ctrl+Alt+G"), CTRL_SHIFT_G("Ctrl+Shift+G"), CTRL_ALT_Z("Ctrl+Alt+Z"),
    CTRL_F12("Ctrl+F12"), CTRL_SHIFT_F12("Ctrl+Shift+F12"), CTRL_ALT_SHIFT_Z("Ctrl+Alt+Shift+Z");
    fun matches(key: Int, ctrl: Boolean, alt: Boolean, shift: Boolean, meta: Boolean): Boolean {
        if (!ctrl || meta) return false
        return when (this) {
            CTRL_ALT_E -> key == 33 && alt && !shift
            CTRL_ALT_G -> key == 35 && alt && !shift
            CTRL_SHIFT_G -> key == 35 && shift && !alt
            CTRL_ALT_Z -> key == 54 && alt && !shift
            CTRL_F12 -> key == 142 && !alt && !shift
            CTRL_SHIFT_F12 -> key == 142 && !alt && shift
            CTRL_ALT_SHIFT_Z -> key == 54 && alt && shift
        }
    }
}
