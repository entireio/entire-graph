#!/usr/bin/env bash
# Build the same pinned runtime and grammars for both experimental consumers.
set -eu
cd "$(dirname "$0")"
ts=$(cd ../../.. && GOPROXY=off go list -m -f '{{.Dir}}' github.com/smacker/go-tree-sitter)
if [[ -z "$ts" || ! -f "$ts/api.h" ]]; then
    echo "Expected the pinned go-tree-sitter module in the local Go module cache" >&2
    exit 1
fi

mkdir -p build
work=$(mktemp -d build/objects.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
cc=${CC:-cc}
flags=(-std=gnu11 -O2 -fPIC)
# bindings.c is specific to Go callbacks. Use tree-sitter's native C API.
for src in "$ts"/*.c "$ts"/{c,golang,typescript/{typescript,tsx}}/*.c; do
    [[ "$src" == "$ts/bindings.c" ]] && continue
    name=${src#"$ts"/}
    "$cc" "${flags[@]}" -c "$src" -o "$work/${name//\//_}.o"
done
"$cc" "${flags[@]}" -Wall -Wextra -I"$ts" -c bridge.c -o "$work/bridge.o"
"${AR:-ar}" crs "$work/libspikets.a" "$work"/*.o
mv "$work/libspikets.a" build/libspikets.a
