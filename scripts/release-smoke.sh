#!/bin/sh
# Unpack one release archive and answer a query through its Rust companion.
#
# Usage: scripts/release-smoke.sh <archive> [<expected version>]
#
# The script needs only a POSIX shell, git and an unpacker (tar, or unzip or
# 7z for Windows archives). It never uses a Go or Rust toolchain, so it runs on
# a clean runner and inside minimal distribution containers. It fails when the
# companion cannot load: a query is the first command that starts it, and a
# deliberately unloadable companion must make that query fail.
set -eu

archive=${1:?usage: release-smoke.sh <archive> [<expected version>]}
expected_version=${2:-}

fail() {
	printf 'release smoke: %s\n' "$*" >&2
	exit 1
}

case "$archive" in
	/*|[A-Za-z]:*) ;;
	*) archive=$(pwd)/$archive ;;
esac
test -f "$archive" || fail "missing archive $archive"

suffix=
case "$archive" in
	*.zip) suffix=.exe ;;
esac
host=entire-graph$suffix
core=standalone-graph$suffix

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/pair" "$work/installed" "$work/repo" "$work/cache"

case "$archive" in
	*.zip)
		if command -v unzip >/dev/null 2>&1; then
			unzip -q "$archive" -d "$work/pair"
		elif command -v 7z >/dev/null 2>&1; then
			7z x -bd -y -o"$work/pair" "$archive" >/dev/null
		else
			fail "neither unzip nor 7z is available"
		fi
		;;
	*) tar -xzf "$archive" -C "$work/pair" ;;
esac
for file in "$host" "$core" README.md LICENSE NOTICES NOTICES-RUST entire-plugin.yml; do
	test -f "$work/pair/$file" || fail "archive is missing $file"
done

# Use the companion the archive ships, never one from the environment, and
# keep caches out of the runner's home directory.
unset ENTIRE_GRAPH_ENGINE ENTIRE_GRAPH_RUST_BINARY
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_SYSTEM=/dev/null
XDG_CACHE_HOME=$work/cache
ENTIRE_GRAPH_SEARCH_STORE=0
export GIT_CONFIG_GLOBAL GIT_CONFIG_SYSTEM XDG_CACHE_HOME ENTIRE_GRAPH_SEARCH_STORE

version=$("$work/pair/$host" version) || fail "$host version failed"
if [ -n "$expected_version" ] && [ "$version" != "$expected_version" ]; then
	fail "version is $version, expected $expected_version"
fi

cd "$work/repo"
git init -q
printf 'package demo\n\nfunc Start() { Stop() }\n\nfunc Stop() {}\n' > demo.go
git add demo.go
git -c user.name=Smoke -c user.email=smoke@example.invalid commit -qm smoke

# query_ok <host> <label>: a full-profile query must find Start in demo.go.
query_ok() {
	if ! result=$("$1" query --repo . --query "start calls stop" --profile full \
		--format json --no-cache 2>"$work/stderr"); then
		cat "$work/stderr" >&2
		fail "$2: query failed"
	fi
	case "$result" in
		*'"file_path":"demo.go"'*'"symbol_name":"Start"'*) ;;
		*) printf '%s\n' "$result" >&2; fail "$2: query did not return Start in demo.go" ;;
	esac
}

# The archive as unpacked: the host next to its companion.
query_ok "$work/pair/$host" "unpacked archive"

# A single-file plugin installation keeps only the host, which must write out
# the companion it embeds and query through it.
cp "$work/pair/$host" "$work/installed/$host"
query_ok "$work/installed/$host" "host-only installation"
set -- "$work/installed"/standalone-graph-*
test -f "$1" || fail "host-only installation did not write its companion"

# Negative control: a companion that cannot load must fail the query.
broken=$work/broken$suffix
printf 'not an executable\n' > "$broken"
chmod +x "$broken"
# Git Bash passes POSIX paths through the environment unchanged; the host
# needs a native absolute path to reach the load step.
if command -v cygpath >/dev/null 2>&1; then
	broken=$(cygpath -m "$broken")
fi
if ENTIRE_GRAPH_RUST_BINARY="$broken" "$work/pair/$host" query --repo . \
	--query "start calls stop" --profile full --format json --no-cache >/dev/null 2>"$work/stderr"; then
	fail "a query succeeded although the companion could not load"
fi
# Any failure exits non-zero; only one that names the companion's path shows
# that the host got as far as starting it, rather than failing on a flag or
# the repository.
if ! grep -q "broken$suffix" "$work/stderr"; then
	cat "$work/stderr" >&2
	fail "the query with an unloadable companion failed before starting it"
fi
printf 'release smoke: unloadable companion rejected: %s\n' "$(head -n 1 "$work/stderr")"

printf 'release smoke: %s answered a query through its companion\n' "$version"
