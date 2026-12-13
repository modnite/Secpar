#!/usr/bin/env bash
# Builds Secpar's libVIIPER.dll: upstream VIIPER v0.9.0, its isochronous transfer support and
# audio endpoint descriptors from upstream main (patches/), and Secpar's virtual microphone
# and camera (device/secparmic, device/secparcam, lib/). Cross-compiles for 64-bit Windows with MinGW.
#   host/viiper/build.sh OUT_DIR [--test]
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
out="$(mkdir -p "$1" && cd "$1" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
git -c advice.detachedHead=false clone -q --branch v0.9.0 --depth 1 https://github.com/Alia5/VIIPER.git "$work/viiper"
cd "$work/viiper"
test "$(git rev-parse HEAD)" = ef817d51ca1175c86c6c485c0bf52822c5d6ae49
for p in "$here"/patches/*.patch; do git apply "$p"; done
for d in "$here"/device/*/; do
  mkdir -p "device/$(basename "$d")"
  cp "$d"*.go "device/$(basename "$d")/"
done
cp "$here"/lib/*.go lib/viiper/
if [ "${2:-}" = --test ]; then go test ./device/secparmic/ ./device/secparcam/ ./internal/server/usb/; fi
# WINDOWS_CC picks another Windows C compiler, e.g. "zig cc -target x86_64-windows-gnu".
CGO_ENABLED=1 GOOS=windows GOARCH=amd64 CC="${WINDOWS_CC:-x86_64-w64-mingw32-gcc}" \
  go build -buildmode=c-shared -trimpath -ldflags "-s -w" -o "$out/libVIIPER.dll" ./lib/viiper
rm -f "$out/libVIIPER.h"
sha256sum "$out/libVIIPER.dll"
