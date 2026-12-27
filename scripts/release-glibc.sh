#!/bin/sh
# Fail when a Linux binary requires a newer glibc than the stated minimum.
#
# Usage: scripts/release-glibc.sh <minimum glibc, e.g. 2.28> <binary>...
#
# Only strong symbol references count: the dynamic loader refuses to start a
# binary with an unresolved strong version, while a weak one (such as Rust's
# optional pidfd_spawnp) is resolved at run time when present. OBJDUMP names
# the objdump to run (scripts/release-glibc-test.sh feeds it sample output).
set -eu

minimum=${1:?usage: release-glibc.sh <minimum glibc> <binary>...}
shift
test "$#" -gt 0 || { echo "usage: release-glibc.sh <minimum glibc> <binary>..." >&2; exit 1; }

status=0
for binary in "$@"; do
	symbols=$("${OBJDUMP:-objdump}" -T "$binary")
	# objdump -T prints the binding flag after the address; "w" marks weak.
	# Newer binutils and LLVM wrap the version in parentheses, older binutils
	# (such as the Rocky Linux 8 build container's) do not.
	strong=$(printf '%s\n' "$symbols" | grep -Ev '^[0-9a-f]+ +w ' || true)
	required=$(printf '%s\n' "$strong" |
		grep -Eo '[( ]GLIBC_[0-9]+(\.[0-9]+)+' |
		sed 's/^.GLIBC_//' | sort -uV | tail -n 1)
	# A dynamically linked glibc binary always has versioned references, so
	# finding none means this script could not read them: never pass that.
	if [ -z "$required" ]; then
		printf '%s: found no glibc symbol versions to check\n' "$binary" >&2
		status=1
		continue
	fi
	highest=$(printf '%s\n%s\n' "$required" "$minimum" | sort -V | tail -n 1)
	if [ "$highest" != "$minimum" ]; then
		printf '%s requires GLIBC_%s, newer than the stated minimum %s:\n' "$binary" "$required" "$minimum" >&2
		printf '%s\n' "$strong" | grep -E "[( ]GLIBC_$required([) ]|\$)" >&2 || true
		status=1
		continue
	fi
	printf '%s: requires GLIBC_%s (minimum %s)\n' "$binary" "$required" "$minimum"
done
exit "$status"
