#!/bin/sh
# Check scripts/check-action-pins.sh on sample workflows.
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
failures=0

# expect <pass|fail> <name> <uses line>
expect() {
	printf 'jobs:\n  a:\n    steps:\n%s\n' "$3" > "$work/$2.yml"
	if sh "$script_dir/check-action-pins.sh" "$work/$2.yml" >/dev/null 2>&1; then got=pass; else got=fail; fi
	if [ "$got" != "$1" ]; then
		printf 'check-action-pins test: %s: expected %s, got %s\n' "$2" "$1" "$got" >&2
		failures=$((failures + 1))
	fi
}

sha=9000827ccba6bdab643e8b6fd33ac0654aef8333
expect pass pinned "      - uses: actions/download-artifact@$sha # v8.0.2"
expect pass pinned-named-step "        uses: actions/download-artifact@$sha # v8.0.2"
expect pass local "      - uses: ./.github/actions/setup"
expect fail major-tag "      - uses: actions/download-artifact@v8"
expect fail exact-tag "      - uses: actions/checkout@v7.0.1"
expect fail branch "      - uses: actions/checkout@main"
expect fail short-sha "      - uses: actions/checkout@3d3c42e # v7.0.1"
expect fail no-version-comment "      - uses: actions/download-artifact@$sha"

test "$failures" -eq 0
echo "check-action-pins test: all cases passed"
