#!/bin/sh
# Runs the Linux host's live screen test against a headless desktop, on a computer with a graphics card.
# Needs mutter, pipewire, wireplumber, python-gobject and weston-simple-egl.
set -e
if [ -z "$SECPAR_INNER" ]; then
    export SECPAR_INNER=1 XDG_RUNTIME_DIR="$(mktemp -d)"
    chmod 700 "$XDG_RUNTIME_DIR"
    exec dbus-run-session -- "$0" "$@"
fi
trap 'kill $(jobs -p) 2>/dev/null; rm -rf "$XDG_RUNTIME_DIR"' EXIT
pipewire & sleep 1
wireplumber >/dev/null 2>&1 & sleep 1
mutter --headless --wayland --no-x11 --virtual-monitor 1920x1080@60 --wayland-display secpar-test >"$XDG_RUNTIME_DIR/mutter.log" 2>&1 & sleep 3
WAYLAND_DISPLAY=secpar-test weston-simple-egl -f >"$XDG_RUNTIME_DIR/demo.log" 2>&1 & demo=$!
python3 - >"$XDG_RUNTIME_DIR/node" <<'P' &
from gi.repository import Gio, GLib
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
name = "org.gnome.Mutter.ScreenCast"
def call(path, interface, method, args, reply=None):
    return bus.call_sync(name, path, interface, method, args, reply, 0, 5000, None)
session = call("/org/gnome/Mutter/ScreenCast", name, "CreateSession", GLib.Variant("(a{sv})", ({},))).unpack()[0]
stream = call(session, name + ".Session", "RecordMonitor", GLib.Variant("(sa{sv})", ("Meta-0", {"cursor-mode": GLib.Variant("u", 2)}))).unpack()[0]
bus.signal_subscribe(name, name + ".Stream", "PipeWireStreamAdded", stream, None, 0, lambda *a: print(a[5].unpack()[0], flush=True))
call(session, name + ".Session", "Start", None)
GLib.MainLoop().run()
P
sleep 3
SECPAR_TEST_NODE="$(cat "$XDG_RUNTIME_DIR/node")" || true
export SECPAR_TEST_NODE
[ -n "$SECPAR_TEST_NODE" ] || { cat "$XDG_RUNTIME_DIR/mutter.log"; exit 1; }
cd "$(dirname "$0")/../crates/secpar-host-linux"
cargo test --lib desktop_live -- --ignored --nocapture
kill -0 "$demo" || { echo "the demo stopped, so the screen was still"; cat "$XDG_RUNTIME_DIR/demo.log"; exit 1; }
