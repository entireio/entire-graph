#!/bin/sh
# Run scripts/release-smoke.sh for a Linux archive inside a distribution image.
#
# Usage: scripts/release-distro-smoke.sh <image> <archive> [<expected version>]
#
# The container gets only git and the unpack tools from its own package
# manager, so the archive runs against that distribution's C library.
set -eu

image=${1:?usage: release-distro-smoke.sh <image> <archive> [<expected version>]}
archive=${2:?usage: release-distro-smoke.sh <image> <archive> [<expected version>]}
expected_version=${3:-}

repo_root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
archive_dir=$(CDPATH='' cd -- "$(dirname -- "$archive")" && pwd)
archive_name=${archive##*/}

case "$archive_name" in
	*_linux_amd64.tar.gz) platform=linux/amd64 ;;
	*_linux_arm64.tar.gz) platform=linux/arm64 ;;
	*) echo "not a Linux release archive: $archive_name" >&2; exit 1 ;;
esac

exec docker run --rm --platform "$platform" \
	-v "$repo_root/scripts/release-smoke.sh:/smoke/release-smoke.sh:ro" \
	-v "$archive_dir/$archive_name:/smoke/$archive_name:ro" \
	"$image" sh -c '
		set -e
		if command -v apt-get >/dev/null 2>&1; then
			apt-get update -qq >/dev/null
			DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends git ca-certificates tar gzip >/dev/null
		elif command -v dnf >/dev/null 2>&1; then
			dnf install -y -q git-core tar gzip >/dev/null
		elif command -v microdnf >/dev/null 2>&1; then
			microdnf install -y git-core tar gzip >/dev/null
		else
			echo "no supported package manager in this image" >&2
			exit 1
		fi
		ldd --version 2>&1 | head -n 1
		sh /smoke/release-smoke.sh "/smoke/$1" "$2"
	' smoke "$archive_name" "$expected_version"

