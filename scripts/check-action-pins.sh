#!/bin/sh
# Fail when a workflow uses an action by a movable ref instead of a full
# commit SHA with its version in a trailing comment.
#
# Usage: scripts/check-action-pins.sh <workflow>...
#
# Accepted:  uses: owner/repo@<40 hex> # v1.2.3
# Exempt:    local actions (uses: ./path) and docker:// images.
set -eu

test "$#" -gt 0 || { echo "usage: check-action-pins.sh <workflow>..." >&2; exit 1; }

status=0
for workflow in "$@"; do
	bad=$(grep -nE '^[[:space:]]*(-[[:space:]]+)?uses:' "$workflow" |
		grep -vE 'uses:[[:space:]]*"?(\./|docker://)' |
		grep -vE 'uses:[[:space:]]*[^@[:space:]]+@[0-9a-f]{40}[[:space:]]+#[[:space:]]*v[0-9][^[:space:]]*[[:space:]]*$' || true)
	if [ -n "$bad" ]; then
		printf '%s: pin each action to a full commit SHA with "# vX.Y.Z":\n%s\n' "$workflow" "$bad" >&2
		status=1
	fi
done
exit "$status"
