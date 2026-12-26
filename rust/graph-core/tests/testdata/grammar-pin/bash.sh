#!/usr/bin/env bash
# Valid Bash constructs that the pinned grammar must keep.
# pin: function build
# pin: function deploy
set -euo pipefail

build() {
  local target="${1:-all}"
  echo "building ${target}"
}

function deploy {
  build "$@" | tee /dev/null
}

declare -A MAP=([a]=1)
deploy
