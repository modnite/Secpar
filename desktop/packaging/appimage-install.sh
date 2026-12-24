#!/bin/sh
set -eu
[ -n "${APPIMAGE:-}" ] || { echo 'Run the Secpar AppImage to install it.' >&2; exit 1; }
if [ "${1:-}" = --replace ]; then
    pid=${2:-}
    case "$pid" in ''|*[!0-9]*) exit 2;; esac
    count=0
    while kill -0 "$pid" 2>/dev/null; do
        count=$((count+1))
        [ "$count" -lt 200 ] || { echo 'Close Secpar before updating.' >&2; exit 1; }
        sleep 0.1
    done
fi
data_home=${XDG_DATA_HOME:-"$HOME/.local/share"}
app_home="$data_home/secpar"
install -d -m 755 "$app_home" "$data_home/applications" "$data_home/icons/hicolor/512x512/apps"
# Atomic replacement also works while the previous executable is mapped.
if ! install -m 755 "$APPIMAGE" "$app_home/.Secpar.AppImage-$$" || ! mv -f "$app_home/.Secpar.AppImage-$$" "$app_home/Secpar.AppImage"; then
    # A full disk, most likely. The old copy is untouched, and whoever started this opens it again.
    rm -f "$app_home/.Secpar.AppImage-$$"
    exit 1
fi
# The new version is in. Nothing after this is a reason to stop.
set +e
install -m 644 "$APPDIR/com.secpar.desktop.png" "$data_home/icons/hicolor/512x512/apps/com.secpar.desktop.png"
quoted=$(printf '%s' "$app_home/Secpar.AppImage" | sed 's/\\/\\\\/g; s/"/\\"/g; s/`/\\`/g; s/\$/\\$/g; s/%/%%/g')
printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=Secpar' "Exec=\"$quoted\"" 'Icon=com.secpar.desktop' 'StartupWMClass=secpar-desktop' 'Terminal=false' 'Categories=Network;RemoteAccess;' > "$data_home/applications/com.secpar.desktop.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data_home/applications" >/dev/null 2>&1 || true
command -v kbuildsycoca6 >/dev/null 2>&1 && kbuildsycoca6 --noincremental >/dev/null 2>&1 || true
# Downloaded updates are not needed once installed. Unlinking one that is still running is safe.
updates="${XDG_CACHE_HOME:-"$HOME/.cache"}/secpar/updates"
[ -d "$updates" ] && find "$updates" -maxdepth 1 -name 'Secpar-*.AppImage' -type f -delete 2>/dev/null || true
# Start the installed copy detached and end here. The AppImage runtime running this script keeps
# its mount and process alive while anything holds the mount: an exec would keep it as the app's
# parent, and an inherited descriptor (the runtime's fd 1023) would pin it. Close every inherited
# descriptor and drop this mount's environment before starting the new copy.
app="$app_home/Secpar.AppImage"
if command -v bash >/dev/null 2>&1; then
    env -u LD_LIBRARY_PATH -u APPDIR -u APPIMAGE -u ARGV0 -u OWD bash -c '
        for fd in /proc/$$/fd/*; do n=${fd##*/}; [ "$n" -gt 2 ] 2>/dev/null && eval "exec $n<&-"; done
        exec setsid -f "$0" --restarted </dev/null >/dev/null 2>&1' "$app"
else
    env -u LD_LIBRARY_PATH -u APPDIR -u APPIMAGE -u ARGV0 -u OWD setsid -f "$app" --restarted </dev/null >/dev/null 2>&1
fi
exit 0
