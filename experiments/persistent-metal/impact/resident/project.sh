#!/bin/bash
# Create a snapshot once or open an explicit existing snapshot. A stored graph
# describes the commit in its header, even if HEAD subsequently moves.
set -euo pipefail
umask 077
here=$(cd "$(dirname "$0")" && pwd)
release="$here/../../../../rust/graph-core/target/release"
case "${1-}" in
  build|live)
    [[ $# == 4 && ( "$4" == fast || "$4" == full ) ]] || {
      echo 'usage: project.sh build|live REPO NEW_DIRECTORY fast|full' >&2
      exit 2
    }
    repo=$(cd "$2" && pwd)
    target=$3
    graph=${GRAPH_BINARY:-"$release/standalone-graph"}
    pack=${GRAPH_PACK:-"$release/examples/resident_index"}
    [[ -x "$graph" ]] || { echo 'Build the companion first.' >&2; exit 1; }
    export ENTIRE_GRAPH_NEXT=all
    profile=$4
    if [[ $1 == live && ${GRAPH_KEEP_KEYS:-0} != 1 &&
          $("$graph" --resident-backend) == live ]]; then
      exec "$graph" --live "$target" "$profile" "$repo"
    fi
    # Never replace a live generation. Readers only accept ready directories.
    mkdir -- "$target"
    if [[ ${GRAPH_KEEP_KEYS:-0} == 1 ]]; then
      [[ -x "$pack" ]] || { echo 'Build resident_index for sorted keys.' >&2; exit 1; }
      "$graph" --profile "$profile" "$repo" |
        "$pack" "$target/graph.idx" "$target/graph.keys" > "$target/graph.ndjson"
    else
      "$graph" --resident "$target/graph.idx" "$profile" "$repo" > "$target/graph.ndjson"
    fi
    touch "$target/ready"
    if [[ $1 == live ]]; then
      exec bash "$here/project.sh" open "$target"
    fi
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
    echo 'usage: project.sh build|live REPO NEW_DIRECTORY fast|full | open DIRECTORY [RESERVED_NODE_COUNT]' >&2
    exit 2
    ;;
esac
