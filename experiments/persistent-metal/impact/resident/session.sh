#!/bin/bash
# Build once for this interactive session. Use an absolute input path after cd.
set -eu
umask 077
case "$1" in /*) ;; *) set -- "$PWD/$1" "${@:2}";; esac
cd "$(dirname "$0")"
out=$(mktemp -d "${TMPDIR:-/tmp}/metal-session.XXXXXXXX")
trap 'rm -f "$out/graph"; rmdir "$out"' EXIT
if [[ $(uname -s) = Darwin && ${ENTIRE_GRAPH_GPU:-auto} != cpu ]] &&
   xcrun clang++ -std=c++17 -O3 -x objective-c++ -fobjc-arc -fblocks -framework Foundation -framework Metal session.cpp -o "$out/graph"; then
    :
else
    "${CXX:-c++}" -std=c++17 -O3 session.cpp -o "$out/graph"
fi
"$out/graph" "$@"
