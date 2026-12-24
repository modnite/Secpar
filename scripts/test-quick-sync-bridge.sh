#!/usr/bin/env bash
# Tests the Windows host's Quick Sync bridge on Linux, against a simulated Intel runtime.
# Needs a C++17 compiler. Without the oneVPL headers (libvpl-dev) it downloads the pinned ones.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
flags=(-std=c++17 -DONEVPL_EXPERIMENTAL -g -Wall -Wno-deprecated-declarations -pthread -I"$root/host/src-tauri/native/qsv/test/include")
if [ ! -f /usr/include/vpl/mfx.h ]; then
    commit=$(python3 -c 'import json,sys; print(next(s["commit"] for s in json.load(open(sys.argv[1]))["sources"] if s["name"]=="libvpl"))' "$root/scripts/encoder-deps.lock.json")
    curl -fsSL --retry 3 "https://codeload.github.com/intel/libvpl/tar.gz/$commit" | tar -xz -C "$out" --strip-components=1
    flags+=(-I"$out/api")
fi
cc=${CXX:-c++}
echo 'int main(){}' > "$out/try.cpp"
if "$cc" -fsanitize=address,undefined "$out/try.cpp" -o "$out/try" 2>/dev/null; then flags+=(-fsanitize=address,undefined); fi
"$cc" "${flags[@]}" "$root/host/src-tauri/native/qsv/test/bridge_test.cpp" -o "$out/test"
"$out/test"
