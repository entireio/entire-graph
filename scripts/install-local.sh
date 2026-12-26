#!/bin/sh
set -eu

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
cd "$repo_root"

if ! command -v entire >/dev/null 2>&1; then
	printf 'entire CLI is required for plugin installation\n' >&2
	exit 1
fi

version=${VERSION:-$(git describe --tags --always --dirty 2>/dev/null || printf 'dev')}
# The plugin manager may link or copy the host. Support either layout.
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
suffix=
python=python3
if [ "$(go env GOHOSTOS)" = windows ]; then
	suffix=.exe
	python=python
fi
"$python" scripts/graph-core.py stage "$work"
go build -trimpath -tags graph_release -overlay "$work/overlay.json" \
	-ldflags "-X main.version=$version" -o "entire-graph$suffix" ./cmd/entire-graph
mv "$work/standalone-graph$suffix" "./standalone-graph$suffix"
entire plugin install "./entire-graph$suffix" --force
entire graph version

# Verify an actual parse through the installed launcher, without overrides.
unset ENTIRE_GRAPH_ENGINE ENTIRE_GRAPH_RUST_BINARY
git init -q "$work/smoke"
printf 'package smoke\nfunc LocalInstallProbe() {}\n' > "$work/smoke/probe.go"
entire graph symbols --repo "$work/smoke" --worktree --format ndjson > "$work/probe.ndjson"
grep -q '"name":"LocalInstallProbe"' "$work/probe.ndjson"
