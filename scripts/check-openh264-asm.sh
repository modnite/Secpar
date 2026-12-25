#!/bin/sh
# Fails when openh264 was built without its assembly, which it does quietly when nasm is missing:
# encoding is then about three times slower. Usage: check-openh264-asm.sh <target dir>/release
set -eu
found=0
# The second path is where cargo 1.101 and later keep it.
for log in "$1"/build/openh264-sys2-*/output "$1"/build/openh264-sys2/*/run/stdout; do
  [ -f "$log" ] || continue
  found=1
  if grep -E "not using any assembly|NASM compilation disabled" "$log"; then
    echo "openh264 was built without assembly ($log)" >&2
    exit 1
  fi
done
if [ "$found" = 0 ]; then
  echo "no openh264 build output in $1/build" >&2
  exit 1
fi
echo "openh264 uses its assembly"
