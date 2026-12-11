#!/bin/bash
# Copies the worktree sources to the Linux build server (/root/perf/src) and builds the tools there. Usage: sync.sh [build]
cd "$(dirname "$0")/../.." || exit 1
: "${PERF_HOST:?set PERF_HOST to the build server's ssh host}"
tar --exclude=target -cf - crates test | ssh "$PERF_HOST" 'mkdir -p /root/perf/src && tar -C /root/perf/src -xf -'
[ "$1" = build ] && ssh "$PERF_HOST" '/root/perf/b.sh'
