# Keyboard and fullscreen during a stream

Code: `desktop/src/keys.rs` (rules, no OS calls), `desktop/src/keyhook.rs` (Windows hook).

## Fullscreen

Fullscreen belongs to the stream. The app window (Computers, Files, Hosting, Friends,
Settings) never goes fullscreen and has no control for it. If the OS puts it there anyway
it is put back. Entering fullscreen from a stream remembers the window position and size.
Leaving it by any route (hotkey, menu, disconnect, error) restores them.

## Escape chord

The client keeps three hotkeys of its own. They sit behind one set of modifiers, the
escape keys. The default is Ctrl+Alt, as in 3.16 and earlier. Settings, Keyboard also offers Ctrl+Shift and Ctrl+Alt+Shift, which a host program is less likely to want.

| Keys | Action |
| --- | --- |
| escape keys + W | Fullscreen for the stream |
| escape keys + Q | Disconnect |
| escape keys + S | Show or hide the Secpar button |

The chord is never sent to the host. When it fires, the host first gets every held key
released, then the chord stays away from it until the keys are up. The stream menu shows the
chords next to Fullscreen and Disconnect, and the current escape keys in its footer. The
menu button and the mouse always work as a second way out.

## System shortcuts (Windows)

With Settings, Keyboard, "Send system shortcuts to the host" on (the default), a low-level
keyboard hook exists only while all of these hold: a stream is on screen, the window has
focus, the keys go to the host (no local stream menu open) and keyboard control is allowed.
Then every key goes to the host first, including Win and Win combos, Alt+Tab, Alt+Esc,
Alt+F4, Ctrl+Esc, Ctrl+Shift+Esc, Alt+Space, PrintScreen, the Menu key, F10, F11 and browser
and launch keys. Volume, media, sleep and input-method keys stay on this computer, because
the audio plays here.

The hook goes away at once on focus loss, disconnect, window close, error and panic. It
sends key-up for everything the host still holds. Two safeguards keep it from trapping the
keyboard. The callback passes every key through if the window thread has not sent a
heartbeat for 2 s, and when another window is in front. It never swallows the escape chord.
Keys already down when the hook comes up are left alone. Keys other software injects stay on
this computer (laptop Fn functions, on-screen keyboards), except Win, which Windows would
otherwise act on before any window sees it; keys a Secpar host on the same computer injects
for its own remote user (tagged in `dwExtraInfo`) always stay.

The hook runs on its own thread with its own message loop, so a busy stream window cannot
starve it. Windows calls no low-level keyboard hook at all while the window in front is
registered for raw keyboard input, and winit registers Secpar's window; until 4.2.0-r47 this
kept Win, Alt+Tab and Ctrl+Esc on the client on every PC. While the hook is up, Secpar lifts
that registration and restores it when the hook comes down. The ignored test
`system_keys_reach_the_host_when_secpar_is_in_front` (`SECPAR_TEST_RAW=notify`) covers it.

The wire protocol carries Windows virtual keys. The hook sends the virtual key the client
layout reports, with left and right Shift, Ctrl, Alt and Win kept apart. The host maps it to
its own layout. A held key repeats on the host from the host's own keyboard settings, whatever the
client sends. Windows does not repeat injected keys, and clients differ (Wayland sends no repeat
events; Windows, X11, macOS and Android do), so a Windows host repeats the last key held down
itself, never modifiers, at its own keyboard delay and rate, and drops the client's repeat downs
(`host/src-tauri/src/input.rs`, `Typematic`; 4.2.0-r69). It stops when the key comes up, another
key goes down, the session ends, or after 30 s, so a lost key-up cannot type forever. A Linux host
drops repeat downs too: its compositor repeats the held key. The Linux client still repeats on
Wayland itself for older hosts.

## What cannot be intercepted

- Ctrl+Alt+Del. Windows handles it below any hook. The protocol has no secure-attention
  message, so there is no menu action for it.
- Win+L may not be blockable by a hook on every Windows version. Not verified.
- Linux on Wayland: the client asks the compositor to pass its shortcuts with the
  `keyboard-shortcuts-inhibit` protocol (`desktop/src/wayland_keys.rs`) while the stream has
  the keyboard. On KDE Plasma 6.8 (the Linux laptop) Super reaches the host and the launcher stays
  closed; checked 2026-12-04 by streaming the Linux laptop's client into the main PC. On X11 the client grabs the keyboard for its own window instead
  (`desktop/src/x11_keys.rs`, 4.2.0-r69), on a connection of its own, with XKB detectable
  auto-repeat so held keys repeat on the host. While the grab is up, volume and media keys go
  to the host too.
- macOS: a session event tap (`desktop/src/mac_keys.rs`, 4.2.0-r69) takes keys before macOS
  acts on them while the stream has the keyboard, so Cmd+Tab, Cmd+Space and Mission Control
  reach the host (Cmd is Win, Option is Alt). macOS creates the tap only once Secpar is allowed
  under Privacy & Security > Accessibility; until then keys reach the host through the window as
  before and the stream says once how to allow it. Keys pass through if the window stops checking
  in for 2 s. Not verified on a Mac yet.
- Android: a physical keyboard's Meta key maps to Win (`DesktopInput.virtualKey`), but some
  Android versions and launchers take Meta for their own shortcuts before the app sees it.
- A per-session "keyboard disabled" state does not exist in the protocol yet. The hook
  and the window path read one function (`App::keyboard_allowed`) so it has a single place
  to change.


## The phone's own keyboard (Android)

`modes/PhoneKeyboard.kt` is what the keyboard app types into, `stream/KeyRow.kt` the row of keys above it.

- Android never says that a key on the phone's keyboard is held: Backspace arrives as one delete after
  another. Each is sent as a whole press, down and up at once, so the host holds none of them down and
  a lost key-up cannot leave one repeating. Keys held in the row repeat the same way, after 400 ms.
- The field keeps only the word still being composed. The keyboard is not restarted after each letter;
  that is what used to end a held Backspace after one.
- Letters do not repeat: a held letter opens the keyboard app's list of accents, and nothing is sent.
- Put away with Back, the row stays at the bottom. Its first key, or Keyboard in the stream bar, brings
  the keyboard back with one tap; its last key or a second Back closes the row.
- A real keyboard's keys still go down and up as pressed. They come up when the field loses the focus.

## System shortcuts on Wayland

On a supported compositor, Send system shortcuts to the host uses the standard
keyboard-shortcuts-inhibit protocol for this app's surface. Native key ordering
preserves Meta, Meta+E and Alt+Tab. The host's existing physical-key mapping is used
in reverse, including left and right modifiers. This does not grab a global keyboard.

Inhibition applies only to a focused stream with keyboard permission. Local menus,
focus loss and disconnect return shortcuts to the local desktop. The configured
Secpar escape chord stays local. X11 forwarding is unchanged.

The private KDE test verifies native messages, both fullscreen escape directions
and returning shortcuts to the local menu. It uses synthetic input in its own
virtual session. Physical desktop/laptop acceptance is a separate check.
