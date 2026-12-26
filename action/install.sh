#!/usr/bin/env bash
# Downloads a prebuilt Entire Graph release for this runner, verifies it
# against the release's checksums.txt and writes its path to GITHUB_OUTPUT as
# "binary". Inputs: INPUT_VERSION (a release tag, optional), ACTION_REF (the
# ref this action was used at) and GH_TOKEN. The release is always pinned:
# the version input, else the action's own ref when that is a release tag.
# An action pinned to a commit or a branch must name the version; it never
# falls back to the latest release, which would move under a pinned workflow.
set -euo pipefail

repository=entireio/entire-graph

tag=${INPUT_VERSION:-}
if [[ -z "$tag" && "${ACTION_REF:-}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  tag=$ACTION_REF
fi
if [[ -z "$tag" ]]; then
  echo "::error::set the version input to an Entire Graph release tag (such as v0.7.0): this action is used at '${ACTION_REF:-an unknown ref}', which is not a release tag, and it does not download an unpinned latest release" >&2
  exit 1
fi
if [[ ! "$tag" =~ ^v[0-9A-Za-z.+-]+$ ]]; then
  echo "::error::not a release tag: $tag" >&2
  exit 1
fi

case "${RUNNER_OS:-}" in
  Linux) os=linux ;;
  macOS) os=darwin ;;
  *) echo "::error::the Entire Graph risk gate runs on Linux and macOS runners, not ${RUNNER_OS:-this one}" >&2; exit 1 ;;
esac
case "${RUNNER_ARCH:-}" in
  X64) arch=amd64 ;;
  ARM64) arch=arm64 ;;
  *) echo "::error::no Entire Graph release for runner architecture ${RUNNER_ARCH:-unknown}" >&2; exit 1 ;;
esac

asset="entire-graph_${tag#v}_${os}_${arch}.tar.gz"
dir="${RUNNER_TEMP:-$(mktemp -d)}/entire-graph-$tag"
rm -rf "$dir"
mkdir -p "$dir"
gh release download "$tag" --repo "$repository" --dir "$dir" --pattern "$asset" --pattern checksums.txt

# Exact match on the file-name field; a "*" prefix marks binary mode.
expected=$(awk -v name="$asset" '$2 == name || $2 == "*" name { print $1 }' "$dir/checksums.txt")
if command -v sha256sum >/dev/null 2>&1; then
  actual=$(sha256sum "$dir/$asset" | awk '{ print $1 }')
else
  actual=$(shasum -a 256 "$dir/$asset" | awk '{ print $1 }')
fi
if [[ -z "$expected" || "$expected" != "$actual" ]]; then
  echo "::error::checksum mismatch for $asset (expected ${expected:-none}, got $actual)" >&2
  exit 1
fi

tar -xzf "$dir/$asset" -C "$dir"
binary="$dir/entire-graph"
test -x "$binary"
echo "Installed Entire Graph $("$binary" version) from $tag"
echo "binary=$binary" >> "$GITHUB_OUTPUT"
