#!/usr/bin/env bash
# Reuse the release target built by scripts/graph-core.py test.
set -euo pipefail

TREE_SITTER_DIR="$(go list -m -f '{{.Dir}}' github.com/smacker/go-tree-sitter)"
export TREE_SITTER_DIR
suite=(cargo test --release --locked --manifest-path rust/graph-core/Cargo.toml --bin standalone-graph)
ENTIRE_GRAPH_NEXT=all "${suite[@]}"

# Each partial route exercises both fallback policies and only one macro reader.
cases=(
  edges::full_calls::hierarchy::cpp_bases::phase1::phase1_c_family_std
  syntax::extra::dart::phase1::phase1_dart_constructor
  syntax::families::rust::generated::macro_declarations_follow_the_source_family_in_mixed_snapshots
)
log=$(mktemp)
trap 'rm -f "$log"' EXIT
for route in rust rattle; do
  ENTIRE_GRAPH_NEXT="$route" "${suite[@]}" -- --color never --format pretty --exact "${cases[@]}" | tee "$log"
  for name in "${cases[@]}"; do
    grep -Fxq "test $name ... ok" "$log"
  done
done
