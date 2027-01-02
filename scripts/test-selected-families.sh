#!/usr/bin/env bash
# Family tests now run once in the library suite. Check the installed wire
# entry points in the binary job, including callers with retired settings.
set -euo pipefail
export TREE_SITTER_DIR
TREE_SITTER_DIR="$(go list -m -f '{{.Dir}}' github.com/smacker/go-tree-sitter)"
manifest=rust/graph-core/Cargo.toml
cargo build --locked --release --manifest-path "$manifest" --bin standalone-graph
target=$(cargo metadata --locked --no-deps --format-version 1 --manifest-path "$manifest" |
    python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
core="$target/release/standalone-graph"
identity=$("$core" --core-identity-v1)
[[ $identity =~ ^[0-9]+-[0-9a-f]{16}$ ]]
for retired in off all invalid; do
  test "$(ENTIRE_GRAPH_NEXT=$retired "$core" --core-identity-v1)" = "$identity"
done
if "$core" --next-families-v1 >/dev/null 2>&1; then
  echo "retired family discovery is still available" >&2
  exit 1
fi
