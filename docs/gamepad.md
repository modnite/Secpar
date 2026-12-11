# Controllers

Secpar passes physical controllers from a client to the host. The host shows them to games as
Xbox 360 controllers. A client sends the `pad` messages described in `docs/protocol.md`.

## What each client reads

| Client | Source | Notes |
| --- | --- | --- |
| Windows | SDL3 gamepad input | Up to four controllers, polled at about 125 Hz. Captures mapped buttons and returns rumble where supported. |
| Linux | `/dev/input/event*` (evdev) | Up to four controllers. Rumble through force feedback when the pad supports it. |
| Android | Android input events | Bluetooth and USB controllers in Screen, Remote and Gamepad modes. Rumble goes to the controller's own motors. |
| macOS | none yet | The on-screen pad on Android still works. |

Losing focus releases buttons and centers sticks while leaving the controller connected on the
host. Unplugging the controller or dropping its Bluetooth connection removes it from the host.
Only changes are sent. A held state is repeated every 250 ms and a change is repeated twice
quickly, because input travels over UDP.

### Windows

Secpar includes SDL3's controller mappings and HID drivers for controllers such as DualShock,
DualSense and supported Nintendo pads. Connect the controller through Windows over USB or Bluetooth.
The client falls back to XInput if SDL's gamepad subsystem cannot start. The controller that games
see is created on the host.

### Linux

The client opens every readable `/dev/input/event*` node that has a south face button and a left
stick. It does not grab the device. Virtual devices are skipped, so controllers that Secpar or
Steam Input create are never sent back. Buttons follow the kernel names: the xpad driver
(Xbox) and the PlayStation and Nintendo drivers are handled, and the PlayStation and
Nintendo pads map by position (cross is A). Pads with the right stick on Z and RZ, hat or button
d-pads and digital triggers also work. Sticks have a 3.6 % dead zone that still reaches full range.

If no pad is found, check that you can read the node: `ls -l /dev/input/event*`. Most desktops
give the logged in user access. Otherwise add your user to the `input` group.

### Android

Controller keys and sticks are taken while a Secpar stream, Remote or Gamepad screen is open
and the host offers `pad`. In Gamepad mode the on-screen pad keeps id 0 and physical controllers
take ids 1 to 3. In the other modes physical controllers take ids from 0.
A controller that is unplugged sends `pad.off` for its id.

## What the host needs

| Host | Needs | If missing |
| --- | --- | --- |
| Windows | The controller driver installed with Secpar | Hosting settings show "Gamepad unavailable: reinstall Secpar to restore the controller driver". The host does not offer `pad`, Android hides Gamepad mode, and the desktop client shows a notice when a controller is plugged in. |
| Linux | Write access to `/dev/uinput` | Hosting settings show the reason. See `docs/linux.md` for the udev rule. An AppImage cannot install the rule. |

On Windows, Secpar creates controllers with VIIPER (GPL-3.0) through the usbip-win2 UDE driver
(GPL-3.0, Microsoft-signed). Both ship unmodified with Secpar; their licences are in
`licenses\controllers`. The host service installs the driver the first time a controller is
needed. If usbip-win2 is already installed, Secpar uses that installation and leaves it in place
when Secpar is uninstalled. A new controller takes about two seconds to appear in Windows; input
sent meanwhile is held and applied when it does.

![Desktop Client settings with the Controllers group](screenshots/secpar4/client-settings-controllers-800x860.png)
![Android Settings, Controls, with Appears as](screenshots/secpar4/android-settings-controls-1080x2400.png)

Client settings have "Appears as" under Controllers: Xbox 360 (default), DualShock 4 or
DualSense. It applies from the next connection. Windows hosts create all three with VIIPER.
Linux hosts create DualShock 4 and DualSense through `/dev/uhid` when the signed-in user may use
it (the Arch package grants that; see docs/linux.md), and the kernel's hid-playstation driver
binds them as Sony pads with rumble. Hosts that cannot create the chosen kind, and older Secpar
versions, use Xbox 360. Many Windows games read only Xbox controllers; PlayStation pads suit
games and launchers that support them, such as Steam Input.

Checked 2026-12-04: on the main PC each kind read back through SDL as sent (A, left stick right and
up, left trigger); on a Linux 7.1 kernel both PlayStation pads bound to hid-playstation. A Switch
2 Pro was tried and dropped: it sends no input until a USB setup handshake that Windows games do
not perform.

When a client disconnects, its virtual controllers stay plugged in with all inputs released. The
same client can reclaim them while another remote controller is in use or within five seconds
after leaving. Windows and the game determine the initial player numbers.

## Not covered

- macOS clients.
- Motion sensors, touchpads and gyro of any pad.
- A Windows PC that hosts a friend while you stream another PC with a controller: the virtual
  controllers the host creates look like real XInput controllers to your own client.
