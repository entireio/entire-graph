#!/usr/bin/env bash
# The inputs the merge-base compare workflow reads from a commit, run in a
# clone that has that commit's history (trees may be fetched on demand):
#
#   ci-inputs.sh corpus REV DIR    check out only REV's fixture corpus into DIR
#   ci-inputs.sh intended REV DIR  write REV's intended-removals lists into
#                                  DIR, one file each: every file of the
#                                  intended-removals directory, and the single
#                                  intended-removals.txt a commit from before
#                                  that directory has; DIR is empty when REV
#                                  has neither
#
# Any other failure, such as a tree that cannot be fetched, fails the script.
set -euo pipefail

intended_dir=tools/mergebasecompare/intended-removals
intended_single=tools/mergebasecompare/intended-removals.txt

case "${1-}" in
corpus)
  git worktree add --quiet --no-checkout --detach "$3" "$2"
  git -C "$3" sparse-checkout set --no-cone \
    /internal/corpus/testdata/ /internal/sem/testdata/fixtures/
  git -C "$3" checkout --quiet
  ;;
intended)
  mkdir -p "$3"
  # ls-tree prints nothing for a path the commit lacks and fails on any
  # other error; the assignment keeps that failure fatal under set -e.
  entry=$(git ls-tree "$2" -- "$intended_single")
  if [ -n "$entry" ]; then
    git show "$2:$intended_single" > "$3/intended-removals.txt"
  fi
  names=$(git ls-tree --name-only "$2" -- "$intended_dir/")
  while IFS= read -r path; do
    case "$path" in
    *.txt) git show "$2:$path" > "$3/${path##*/}" ;;
    esac
  done <<< "$names"
  ;;
*)
  echo "usage: ci-inputs.sh corpus|intended REV PATH" >&2
  exit 2
  ;;
esac
