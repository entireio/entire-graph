#!/bin/bash
# Argument is a directory with angular, kubernetes and linux .ndjson snapshots.
set -euo pipefail
umask 077
src=$(cd "$1" && pwd)
cd "$(dirname "$0")"
out=$(mktemp -d "${TMPDIR:-/tmp}/graph-resident.XXXXXXXX")
trap 'rm -f "$out"/*.idx "$out/resident"; rmdir "$out"' EXIT
xcrun clang++ -std=c++17 -O3 -Wall -Wextra -fobjc-arc -framework Foundation -framework Metal resident.mm -o "$out/resident"
for n in angular kubernetes linux; do
  python3 -B pack_snapshot.py "$src/$n.ndjson" "$out/$n.idx"
  "$out/resident" "$src/$n.ndjson" "$out/$n.idx"
  if [ "$n" = linux ] && [ "${FRESH_CONTROL:-0}" = 1 ]; then
    "$out/resident" "$src/$n.ndjson" "$out/$n.idx" fresh
  fi
done
