#!/usr/bin/env bash
# Runs `entire graph risk` as a gate and writes its Markdown summary. It
# always exits 0 when the summary was written, so the comment step can run;
# the action's last step turns the recorded exit code into the job result.
# Outputs: exit-code, result (passed|failed|error) and summary-file.
set -uo pipefail

bin=${ENTIRE_GRAPH:?no entire-graph binary}
repo=${INPUT_REPO:-.}
base=${INPUT_BASE:-${PR_BASE_SHA:-}}
head=${INPUT_HEAD:-HEAD}

fail() {
  echo "::error::$1" >&2
  echo "exit-code=1" >> "$GITHUB_OUTPUT"
  echo "result=error" >> "$GITHUB_OUTPUT"
  exit 0
}

if [[ -z "$base" ]]; then
  fail "no base revision: set the base input, or run on a pull_request event"
fi
help=$("$bin" risk --help 2>&1 || true)
if [[ "$help" != *"--fail-on"* ]]; then
  fail "$("$bin" version 2>/dev/null || echo this build) has no risk --fail-on; use a newer release (the version input)"
fi
# A shallow checkout may lack the base commit; fetch just that commit.
if ! git -C "$repo" cat-file -e "$base^{commit}" 2>/dev/null; then
  git -C "$repo" fetch --no-tags --depth=1 origin "$base" || fail "cannot fetch base revision $base"
fi

# Name the head by its commit, so the summary says which push it judged.
head=$(git -C "$repo" rev-parse --verify --end-of-options "$head^{commit}") || fail "cannot resolve head revision ${INPUT_HEAD:-HEAD}"

args=(risk --repo "$repo" --base "$base" --head "$head" --format markdown)
[[ "${INPUT_MERGE_BASE:-false}" == "true" ]] && args+=(--merge-base)
[[ -n "${INPUT_FAIL_ON:-}" ]] && args+=(--fail-on "$INPUT_FAIL_ON")
[[ -n "${INPUT_MAX_DEPENDENTS:-}" ]] && args+=(--max-dependents "$INPUT_MAX_DEPENDENTS")
[[ -n "${INPUT_MAX_ENTITIES:-}" ]] && args+=(--max-entities "$INPUT_MAX_ENTITIES")

summary="${RUNNER_TEMP:-$(mktemp -d)}/entire-graph-risk-$$.md"
"$bin" "${args[@]}" > "$summary"
code=$?
echo "exit-code=$code" >> "$GITHUB_OUTPUT"
case "$code" in
  0) echo "result=passed" >> "$GITHUB_OUTPUT" ;;
  5) echo "result=failed" >> "$GITHUB_OUTPUT" ;;
  *) echo "result=error" >> "$GITHUB_OUTPUT"; exit 0 ;;
esac
echo "summary-file=$summary" >> "$GITHUB_OUTPUT"
if [[ -n "${GITHUB_STEP_SUMMARY:-}" ]]; then
  cat "$summary" >> "$GITHUB_STEP_SUMMARY"
fi
