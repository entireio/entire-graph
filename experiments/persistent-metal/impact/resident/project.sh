#!/bin/bash
# Create a snapshot once or open an explicit existing snapshot. A stored graph
# describes the commit in its header, even if HEAD subsequently moves.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
release="$here/../../../../rust/graph-core/target/release"
case "${1-}" in
  build)
    [[ $# == 4 && ( "$4" == fast || "$4" == full ) ]] || {
      echo 'usage: project.sh build REPO NEW_DIRECTORY fast|full' >&2
      exit 2
    }
    repo=$(cd "$2" && pwd)
    target=$3
    graph=${GRAPH_BINARY:-"$release/standalone-graph"}
    pack=${GRAPH_PACK:-"$release/examples/resident_index"}
    [[ -x "$graph" && -x "$pack" ]] || { echo 'Build the companion and resident_index first.' >&2; exit 1; }
    # Never replace a live generation. Readers only accept ready directories.
    mkdir -- "$target"
    profile=$4
    set -- "$target/graph.idx"
    if [[ ${GRAPH_KEEP_KEYS:-0} == 1 ]]; then
      set -- "$@" "$target/graph.keys"
    fi
    ENTIRE_GRAPH_NEXT=all "$graph" --profile "$profile" "$repo" |
        "$pack" "$@" > "$target/graph.ndjson"
    touch "$target/ready"
    ;;
  open)
    [[ $# == 2 || $# == 3 ]] || {
      echo 'usage: project.sh open DIRECTORY [RESERVED_NODE_COUNT]' >&2
      exit 2
    }
    root=$(cd "$2" && pwd)
    [[ -f "$root/ready" && -f "$root/graph.idx" ]] || { echo 'Incomplete snapshot' >&2; exit 1; }
    if [[ -n "${GRAPH_SESSION:-}" ]]; then
      [[ "$GRAPH_SESSION" = /* ]] || { echo 'Use an absolute GRAPH_SESSION path' >&2; exit 2; }
      cd "$here"
      exec "$GRAPH_SESSION" "$root/graph.idx" "${@:3}"
    fi
    exec bash "$here/session.sh" "$root/graph.idx" "${@:3}"
    ;;
  *)
    echo 'usage: project.sh build REPO NEW_DIRECTORY fast|full | open DIRECTORY [RESERVED_NODE_COUNT]' >&2
    exit 2
    ;;
esac
