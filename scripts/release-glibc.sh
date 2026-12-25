#!/bin/sh
# Fail when a Linux binary requires a newer glibc than the stated minimum.
#
# Usage: scripts/release-glibc.sh <minimum glibc, e.g. 2.28> <binary>...
#
# Only strong symbol references count: the dynamic loader refuses to start a
# binary with an unresolved strong version, while a weak one (such as Rust's
# optional pidfd_spawnp) is resolved at run time when present.
set -eu

minimum=${1:?usage: release-glibc.sh <minimum glibc> <binary>...}
shift
test "$#" -gt 0 || { echo "usage: release-glibc.sh <minimum glibc> <binary>..." >&2; exit 1; }

status=0
for binary in "$@"; do
	symbols=$(objdump -T "$binary")
	# objdump -T prints the binding flag after the address; "w" marks weak.
	required=$(printf '%s\n' "$symbols" |
		grep -Ev '^[0-9a-f]+ +w ' |
		grep -Eo '\(GLIBC_[0-9]+(\.[0-9]+)+\)' |
		tr -d '()' | sed 's/^GLIBC_//' | sort -uV | tail -n 1)
	if [ -z "$required" ]; then
		printf '%s: no versioned glibc references\n' "$binary"
		continue
	fi
	highest=$(printf '%s\n%s\n' "$required" "$minimum" | sort -V | tail -n 1)
	if [ "$highest" != "$minimum" ]; then
		printf '%s requires GLIBC_%s, newer than the stated minimum %s:\n' "$binary" "$required" "$minimum" >&2
		printf '%s\n' "$symbols" | grep -Ev '^[0-9a-f]+ +w ' | grep -F "(GLIBC_$required)" >&2 || true
		status=1
		continue
	fi
	printf '%s: requires GLIBC_%s (minimum %s)\n' "$binary" "$required" "$minimum"
done
exit "$status"
