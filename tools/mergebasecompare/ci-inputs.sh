#!/usr/bin/env bash
# The inputs the merge-base compare workflow reads from a commit, run in a
# clone that has that commit's history (trees may be fetched on demand):
#
#   ci-inputs.sh corpus REV DIR    check out only REV's fixture corpus into DIR
#   ci-inputs.sh intended REV FILE write REV's intended-removals list to FILE,
#                                  empty when REV has no such file
#
# Any other failure, such as a tree that cannot be fetched, fails the script.
set -euo pipefail

intended_path=tools/mergebasecompare/intended-removals.txt

case "${1-}" in
corpus)
  git worktree add --quiet --no-checkout --detach "$3" "$2"
  git -C "$3" sparse-checkout set --no-cone \
    /internal/corpus/testdata/ /internal/sem/testdata/fixtures/
  git -C "$3" checkout --quiet
  ;;
intended)
  # ls-tree prints nothing for a path the commit lacks and fails on any
  # other error; the assignment keeps that failure fatal under set -e.
  entry=$(git ls-tree "$2" -- "$intended_path")
  if [ -n "$entry" ]; then
    git show "$2:$intended_path" > "$3"
  else
    : > "$3"
  fi
  ;;
*)
  echo "usage: ci-inputs.sh corpus|intended REV PATH" >&2
  exit 2
  ;;
esac
