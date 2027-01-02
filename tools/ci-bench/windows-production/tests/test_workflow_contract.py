"""The `test` workflow's contract for the sharded targets, asserted on the parsed file.

`contract_failures(text)` parses a workflow and compares every job on the test
path of all sharded targets (compile-and-plan, shards, non-heavy packages,
vet, and the aggregate that carries the required check name) with the job this
module builds from one table: every key of every job and step, so an edit that
could let a required check pass without the tests having passed (a dropped
`needs`, a `continue-on-error`, an `if`, an `|| true`, a hardcoded matrix)
changes the parsed structure and is reported. `MUTATIONS` is the durable proof:
each entry is such an edit, applied to the real file, and must be reported.

Changing the workflow's test path therefore means changing the table here in
the same commit, which is the point of a contract.

The one thing the table does not fix is an action's release: a step must run the
same action, pinned at least as firmly, and `ACCEPTED_ACTION_BUMPS` proves that a
version bump alone is not reported.
"""

import json
import os
import re
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import workflow_yaml  # noqa: E402

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import mutation_check  # noqa: E402
import run_shard  # noqa: E402
import watchdog  # noqa: E402


REPOSITORY = Path(__file__).resolve().parents[4]
WORKFLOW = REPOSITORY / ".github" / "workflows" / "test.yml"
HARNESS = Path(__file__).resolve().parents[1]
H = "tools/ci-bench/windows-production"

# The contract names which action each step runs and how it must be pinned, not
# which release: a version bump (Dependabot's or anyone's) is not a change to the
# test path. `<sha>` accepts only a 40-character commit SHA, never a tag or a
# branch, which can be moved to other code after review; every action in the
# repository is pinned so (scripts/check-action-pins.py).
SHA = "<sha>"
CHECKOUT = f"actions/checkout@{SHA}"
SETUP_GO = f"actions/setup-go@{SHA}"
SETUP_PYTHON = f"actions/setup-python@{SHA}"
UPLOAD = f"actions/upload-artifact@{SHA}"
DOWNLOAD = f"actions/download-artifact@{SHA}"
CACHE = SHA
COMMIT_SHA = re.compile(r"[0-9a-f]{40}")
UNIT_TESTS = f'python -B {H}/run_suites.py'
AGGREGATE_RUNNER = "ubuntu-latest"
NOT_DRAFT = "${{ !github.event.pull_request.draft }}"
DRAFT_SUFFIX = "${{ github.event.pull_request.draft && ' (draft)' || '' }}"
AGGREGATE_IF = "${{ always() && !github.event.pull_request.draft }}"
LIVE_STEP = "success() && !cancelled()"
REJECT_CANCELLED = {"name": "Reject a cancelled run", "if": "cancelled()", "run": "exit 1"}
PUSH_ONLY = "${{ github.event_name == 'push' }}"
WINDOWS_SAVE_IF = "${{ github.event_name == 'push' && steps.cache-budget.outputs.minutes != '' }}"
WINDOWS_SAVE_TIMEOUT = "${{ fromJSON(steps.cache-budget.outputs.minutes) }}"

# One row per sharded target: everything that differs between them.
TARGETS = {
    "windows": {
        "check": "test (windows-latest)",
        "label": "Windows",
        "settings": "settings.json",
        "weights": "historical-weights.json",
        "shardCount": 4,
        "target": None,
        "shell": "pwsh",
        "runners": {
            "prepare": "windows-latest",
            "shards": "windows-latest",
            "other": "windows-latest",
            "vet": "windows-latest",
        },
        "bundleCompression": 0,
        "cachePlatform": "Windows-x64",
        "cacheStart": [{
            "name": "Set the cache save deadline",
            "if": PUSH_ONLY,
            "shell": "pwsh",
            "run": "$ErrorActionPreference = 'Stop'\n"
            '"CACHE_SAVE_DEADLINE_MS=$([Environment]::TickCount64 + 13 * 60000)" >> $env:GITHUB_ENV\n',
        }],
        "cacheBudget": [{
            "name": "Calculate the remaining cache save time",
            "id": "cache-budget",
            "if": PUSH_ONLY,
            "shell": "pwsh",
            "run": "$ErrorActionPreference = 'Stop'\n"
            "$remaining = [long]$env:CACHE_SAVE_DEADLINE_MS - [Environment]::TickCount64\n"
            "$minutes = [Math]::Floor($remaining / 60000)\n"
            "if ($minutes -gt 0) {\n"
            '  "minutes=$([Math]::Min(8, [int]$minutes))" >> $env:GITHUB_OUTPUT\n'
            "}\n",
        }],
        "cacheSaveOptions": {"if": WINDOWS_SAVE_IF, "timeout-minutes": WINDOWS_SAVE_TIMEOUT, "continue-on-error": True},
        "components": ["prepare", "core", "shards", "other", "vet"],
        "otherName": "non-heavy packages",
        # run_shard.py's watchdog stops a hung test (5m) or the whole shard
        # (13m after the job started) before the job is cut; the job timeout
        # is passed to it so its stop sequence fits the gap
        # (watchdog_budget_failures).
        "shardTimeout": 15,
        "watchdog": [
            "--test-timeout 5m",
            "--shard-budget 13m",
            "--budget-start $env:SHARD_JOB_STARTED",
            "--job-timeout 15m",
        ],
    },
    "linux": {
        "check": "test (ubuntu-latest)",
        "label": "Linux",
        "settings": "settings.linux-amd64.json",
        "weights": "historical-weights.darwin-arm64.json",
        "shardCount": 12,
        "target": "linux/amd64",
        "shell": "bash",
        "runners": {"prepare": "ubuntu-24.04", "shards": "ubuntu-24.04", "other": "ubuntu-24.04"},
        "bundleCompression": 1,
        "cachePlatform": "Linux-x64-ubuntu24",
        "components": ["prepare", "core", "shards", "other"],
        "otherName": "non-heavy packages and vet",
        "shardTimeout": 35,
        "watchdog": [],
    },
    "macos": {
        "check": "test (macos-latest)",
        "label": "macOS",
        "settings": "settings.darwin-arm64.json",
        "weights": "historical-weights.darwin-arm64.json",
        "shardCount": 2,
        "target": "darwin/arm64",
        "shell": "bash",
        "runners": {"prepare": "macos-latest", "shards": "macos-latest", "other": "macos-latest"},
        "bundleCompression": 1,
        "cachePlatform": "macOS-arm64",
        # No vet job of its own: vet is a step of the short non-heavy job, so that
        # once the plan exists only the shards compete for hosted macOS runners.
        "components": ["prepare", "core", "shards", "other"],
        "otherName": "non-heavy packages and vet",
        "shardTimeout": 35,
        "watchdog": [],
    },
}
# Job timeouts, with the reasoning in the workflow comment: a hung non-heavy
# run, or a Linux or macOS shard, is cut soon after the harness's own 30-minute
# package timeout. A shard's timeout is per target (`shardTimeout`).
TIMEOUTS = {"prepare": 15, "other": 35, "vet": 10, "aggregate": 10}


def checkout(**extra):
    return {"uses": CHECKOUT, "with": {"persist-credentials": False, **extra}}


def setup_python():
    return {"uses": SETUP_PYTHON, "with": {"python-version": "3.12"}}


def setup_go_shared_cache():
    return {"uses": SETUP_GO, "with": {"go-version-file": "go.mod"}}


def download(name, directory, **keys):
    with_ = {"pattern": name} if name.endswith("*") else {"name": name}
    return {"uses": DOWNLOAD, "with": {**with_, "path": "${{ runner.temp }}/" + directory}, **keys}


def upload(step_name, name, path, **options):
    return {
        "name": step_name,
        "if": "always()",
        "uses": UPLOAD,
        "with": {
            "name": name,
            "path": "${{ runner.temp }}/" + path,
            "if-no-files-found": "error",
            **options,
            "retention-days": 3,
        },
    }


def prepare_job(prefix, target):
    cache_prefix = f"test-prepare-{target['cachePlatform']}-go-${{{{ steps.setup-go.outputs.go-version }}}}-"
    cache_key = cache_prefix + "${{ hashFiles('go.sum') }}-${{ github.sha }}"
    cache_paths = "${{ steps.go-caches.outputs.modcache }}\n${{ steps.go-caches.outputs.buildcache }}\n"
    bundle = f"{prefix}-test-bundle"
    if target["shell"] == "bash":
        locate = (
            'echo "modcache=$(go env GOMODCACHE)" >> "$GITHUB_OUTPUT"\n'
            'echo "buildcache=$(go env GOCACHE)" >> "$GITHUB_OUTPUT"\n'
        )
        compile_ = (
            f"python -B {H}/prepare.py \\\n"
            f"  --target {target['target']} \\\n"
            '  --repository "$PWD" \\\n'
            f'  --output "$RUNNER_TEMP/{bundle}" \\\n'
            f"  --settings {H}/{target['settings']} \\\n"
            f"  --weights {H}/{target['weights']} \\\n"
            "  --expected-repository-sha '${{ github.sha }}'\n"
        )
        export = (
            "matrix=\"$(python -B -c '\n"
            "import json, sys\n"
            'plan = json.load(open(sys.argv[1], encoding="utf-8"))\n'
            'indexes = [shard["index"] for shard in plan["shards"]]\n'
            'if not indexes or len(indexes) != plan["shardCount"]:\n'
            '    raise SystemExit("plan shard indexes do not match shardCount")\n'
            'print(json.dumps(indexes, separators=(",", ":")))\n'
            f"' \"$RUNNER_TEMP/{bundle}/plan.json\")\"\n"
            'echo "value=$matrix" >> "$GITHUB_OUTPUT"\n'
        )
    else:
        out_file = "Out-File -LiteralPath $env:GITHUB_OUTPUT -Encoding utf8 -Append\n"
        locate = (
            "$ErrorActionPreference = 'Stop'\n"
            '"modcache=$(go env GOMODCACHE)" | ' + out_file + '"buildcache=$(go env GOCACHE)" | ' + out_file
        )
        compile_ = (
            "$ErrorActionPreference = 'Stop'\n"
            "$repository = (Resolve-Path -LiteralPath '.').Path\n"
            f"$output = Join-Path $env:RUNNER_TEMP '{bundle}'\n"
            f"& python -B {H}/prepare.py `\n"
            "  --repository $repository `\n"
            "  --output $output `\n"
            f"  --settings {H}/{target['settings']} `\n"
            f"  --weights {H}/{target['weights']} `\n"
            "  --expected-repository-sha '${{ github.sha }}'\n"
            "if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }\n"
        )
        export = (
            "$ErrorActionPreference = 'Stop'\n"
            f"$planPath = Join-Path $env:RUNNER_TEMP '{bundle}/plan.json'\n"
            "$plan = Get-Content -LiteralPath $planPath -Raw | ConvertFrom-Json\n"
            "$indexes = @($plan.shards | ForEach-Object { [int] $_.index })\n"
            "if ($indexes.Count -ne [int] $plan.shardCount -or $indexes.Count -eq 0) {\n"
            "  throw 'plan shard indexes do not match shardCount'\n"
            "}\n"
            "$matrix = ConvertTo-Json -InputObject $indexes -Compress\n"
            '"value=$matrix" | ' + out_file
        )
    shell = target["shell"]
    return {
        "name": f"{target['check']} / compile and plan",
        "if": NOT_DRAFT,
        "runs-on": target["runners"]["prepare"],
        "timeout-minutes": TIMEOUTS["prepare"],
        "outputs": {"shard-matrix": "${{ steps.shard-matrix.outputs.value }}"},
        "steps": [
            *target.get("cacheStart", []),
            checkout(),
            {"uses": SETUP_GO, "id": "setup-go", "with": {"go-version-file": "go.mod", "cache": False}},
            {"name": "Locate the Go caches", "id": "go-caches", "shell": shell, "run": locate},
            {
                "name": "Restore the newest compile-and-plan build cache",
                "uses": f"actions/cache/restore@{CACHE}",
                "with": {
                    "path": cache_paths,
                    "key": cache_key,
                    "restore-keys": (
                        cache_prefix + "${{ hashFiles('go.sum') }}-\n"
                        + cache_prefix + "\n"
                        + f"setup-go-{target['cachePlatform']}-go-${{{{ steps.setup-go.outputs.go-version }}}}-\n"
                    ),
                },
            },
            setup_python(),
            {"name": "Compile once and inventory default-runnable roots", "shell": shell, "run": compile_},
            {
                "name": "Export the authoritative shard matrix",
                "id": "shard-matrix",
                "shell": shell,
                "run": export,
            },
            upload(
                f"Upload immutable {target['label']} test bundle",
                bundle,
                bundle,
                **{"compression-level": target["bundleCompression"]},
            ),
            *target.get("cacheBudget", []),
            {
                "name": "Save the build cache for later runs",
                # Pull requests restore only; a push (to main, the only push trigger) saves.
                **target.get("cacheSaveOptions", {"if": PUSH_ONLY}),
                "uses": f"actions/cache/save@{CACHE}",
                "with": {"path": cache_paths, "key": cache_key},
            },
        ],
    }


def launch(prefix, target, script, output, shard):
    """The run script of run_shard.py or run_other.py in the target's shell."""
    bundle = f"{prefix}-test-bundle"
    if target["shell"] == "bash":
        lines = [
            f"python -B {H}/{script} \\",
            f"  --target {target['target']} \\",
            '  --repository "$PWD" \\',
            f'  --bundle "$RUNNER_TEMP/{bundle}" \\',
            f'  --output "$RUNNER_TEMP/{output}" \\',
        ]
        if shard:
            lines.append("  --shard-index '${{ matrix.shard }}' \\")
        lines.append("  --expected-repository-sha '${{ github.sha }}'")
        return "\n".join(lines) + "\n"
    lines = [
        "$ErrorActionPreference = 'Stop'",
        "$repository = (Resolve-Path -LiteralPath '.').Path",
        "$bundle = (Resolve-Path -LiteralPath '${{ runner.temp }}/" + bundle + "').Path",
        f"$output = Join-Path $env:RUNNER_TEMP '{output}'",
        f"& python -B {H}/{script} `",
        "  --repository $repository `",
        "  --bundle $bundle `",
        "  --output $output `",
    ]
    if shard:
        lines.append("  --shard-index '${{ matrix.shard }}' `")
        lines += [f"  {argument} `" for argument in target["watchdog"]]
    lines += ["  --expected-repository-sha '${{ github.sha }}'", "exit $LASTEXITCODE"]
    return "\n".join(lines) + "\n"


def core_job(prefix, target):
    job = {
        "name": f"Rust companion ({prefix})",
        "if": NOT_DRAFT,
        "runs-on": target["runners"]["prepare"],
        "timeout-minutes": 15,
        "steps": [
            checkout(),
            {"uses": SETUP_GO, "with": {"go-version-file": "go.mod", "cache": False}},
            setup_python(),
            {"uses": "./.github/actions/graph-core"},
            {
                "uses": UPLOAD,
                "with": {
                    "name": f"{prefix}-core",
                    "path": "dist/core/standalone-graph*",
                    "if-no-files-found": "error",
                    "retention-days": 1,
                },
            },
        ],
    }
    if prefix == "windows":
        job["steps"].append({
            "name": "Check native Rust inventory behavior",
            "run": "python -B scripts/graph-core.py host-tests",
        })
    return job


def companion_steps(prefix):
    if prefix == "windows":
        select = {
            "shell": "pwsh",
            "run": (
                "$ErrorActionPreference = 'Stop'\n"
                '"ENTIRE_GRAPH_RUST_BINARY=$env:RUNNER_TEMP/core/standalone-graph.exe" >> $env:GITHUB_ENV\n'
            ),
        }
    else:
        select = {
            "shell": "bash",
            "run": (
                'chmod +x "$RUNNER_TEMP/core/standalone-graph"\n'
                'echo "ENTIRE_GRAPH_RUST_BINARY=$RUNNER_TEMP/core/standalone-graph" >> "$GITHUB_ENV"\n'
            ),
        }
    return [download(f"{prefix}-core", "core"), select]


def job_start_steps(target):
    """A watched shard's budget counts from the first step of its job."""
    if not target["watchdog"]:
        return []
    return [
        {
            "name": "Record when the job started",
            "shell": "pwsh",
            "run": "$ErrorActionPreference = 'Stop'\n"
            '"SHARD_JOB_STARTED=$([DateTimeOffset]::UtcNow.ToUnixTimeSeconds())" >> $env:GITHUB_ENV\n',
        }
    ]


def shards_job(prefix, target):
    evidence = f"{prefix}-test-shard-${{{{ matrix.shard }}}}"
    return {
        "name": f"{target['check']} / shard ${{{{ matrix.shard }}}}",
        "needs": [f"{prefix}-test-prepare", f"{prefix}-test-core"],
        "runs-on": target["runners"]["shards"],
        "timeout-minutes": target["shardTimeout"],
        "strategy": {
            "fail-fast": False,
            "max-parallel": target["shardCount"],
            # The matrix is the plan's own shard list, never a literal.
            "matrix": {"shard": f"${{{{ fromJSON(needs.{prefix}-test-prepare.outputs.shard-matrix) }}}}"},
        },
        "steps": [
            *job_start_steps(target),
            checkout(),
            {"uses": SETUP_GO, "with": {"go-version-file": "go.mod", "cache": False}},
            setup_python(),
            download(f"{prefix}-test-bundle", f"{prefix}-test-bundle"),
            *companion_steps(prefix),
            {
                "name": "Execute the assigned compiled roots",
                "shell": target["shell"],
                "run": launch(prefix, target, "run_shard.py", evidence, shard=True),
            },
            upload("Upload shard evidence", evidence, evidence),
        ],
    }


def other_job(prefix, target):
    command = UNIT_TESTS + f' --harness-output "${{{{ runner.temp }}}}/{prefix}-test-other/harness.json"'
    unit_tests = {"name": "Validate the sharding harness", "run": command}
    if target["shell"] == "bash":
        unit_tests = {"name": "Validate the sharding harness", "shell": "bash", "run": command}
    steps = [
        checkout(),
        setup_go_shared_cache(),
        setup_python(),
        download(f"{prefix}-test-bundle", f"{prefix}-test-bundle"),
        *companion_steps(prefix),
        unit_tests,
        {
            "name": f"Run every target-{target['label']} non-heavy package once",
            "shell": target["shell"],
            "run": launch(prefix, target, "run_other.py", f"{prefix}-test-other", shard=False),
        },
        upload("Upload non-heavy package evidence", f"{prefix}-test-other", f"{prefix}-test-other"),
    ]
    if prefix == "macos":
        steps.append({
            "name": "Check native Rust inventory behavior",
            "if": "${{ !cancelled() }}",
            "run": "python -B scripts/graph-core.py host-tests",
        })
    if "vet" not in target["components"]:
        steps.append(
            {
                "name": f"Vet the {target['target'].split('/')[0]}-selected files natively",
                # Vet runs, and can fail the job, whatever the tests before it did.
                "if": "${{ !cancelled() }}",
                "shell": "bash",
                "run": "go vet ./...",
            }
        )
    return {
        "name": f"{target['check']} / {target['otherName']}",
        "needs": [f"{prefix}-test-prepare", f"{prefix}-test-core"],
        "runs-on": target["runners"]["other"],
        "timeout-minutes": TIMEOUTS["other"],
        "steps": steps,
    }


def vet_job(prefix, target):
    return {
        "name": f"{target['check']} / vet",
        "if": NOT_DRAFT,
        "runs-on": target["runners"]["vet"],
        "timeout-minutes": TIMEOUTS["vet"],
        "steps": [checkout(), setup_go_shared_cache(), {"run": "go vet ./..."}],
    }


def require_script(target):
    variables = " ".join(f'"${component.upper()}_RESULT"' for component in target["components"])
    return (
        f"for result in {variables}; do\n"
        '  if [ "$result" != success ]; then\n'
        f'    echo "A required {target["label"]} test component ended with: $result" >&2\n'
        "    exit 1\n"
        "  fi\n"
        "done\n"
    )


def aggregate_job(prefix, target):
    # A failed shard still gets a coverage report. Stop the work on cancellation.
    planned = f"${{{{ !cancelled() && needs.{prefix}-test-prepare.result == 'success' }}}}"
    verify = f"python -B {H}/verify_results.py \\\n"
    if target["target"]:
        verify += f"  --target {target['target']} \\\n"
    if prefix != "linux":
        verify += '  --linux-report "${{ runner.temp }}/linux-test-verification/linux-test-verification.json" \\\n'
    verify += (
        f'  --bundle "${{{{ runner.temp }}}}/{prefix}-test-bundle" \\\n'
        f'  --shard-results "${{{{ runner.temp }}}}/{prefix}-test-shards" \\\n'
        f'  --other-results "${{{{ runner.temp }}}}/{prefix}-test-other" \\\n'
        f'  --output "${{{{ runner.temp }}}}/{prefix}-test-verification.json" \\\n'
        # The one input that is not evidence: the commit this run is for.
        "  --expected-repository-sha '${{ github.sha }}'\n"
    )
    report = upload(
        "Upload verification report",
        f"{prefix}-test-verification",
        f"{prefix}-test-verification.json",
    )
    report["if"] = planned
    job = {
        # A skipped required check reads as passing. Drafts use a different
        # name and cancelled ready runs still reach the failure checks.
        "name": target["check"] + DRAFT_SUFFIX,
        "needs": [f"{prefix}-test-{component}" for component in target["components"]],
        "if": AGGREGATE_IF,
        "runs-on": AGGREGATE_RUNNER,
        "timeout-minutes": TIMEOUTS["aggregate"],
        "steps": [
            {**checkout(**{"sparse-checkout": H}), "if": LIVE_STEP},
            {**setup_python(), "if": LIVE_STEP},
            download(f"{prefix}-test-bundle", f"{prefix}-test-bundle", **{"if": planned}),
            download(f"{prefix}-test-shard-*", f"{prefix}-test-shards", **{"if": planned}),
            download(f"{prefix}-test-other", f"{prefix}-test-other", **{"if": planned}),
            {
                "name": "Verify exact root, package, process, and artifact coverage",
                "if": planned,
                "run": verify,
            },
            report,
            # The corpus shards skip rather than fail, and the verifier counts a
            # skip as success, so every run must show the corpus replayed.
            {
                "name": "Require the fixture corpus replay",
                "if": planned,
                "run": (
                    f"python -B {H}/corpus_replay.py \\\n"
                    f'  --shard-results "${{{{ runner.temp }}}}/{prefix}-test-shards" \\\n'
                    f'  --other-results "${{{{ runner.temp }}}}/{prefix}-test-other"\n'
                ),
            },
            REJECT_CANCELLED,
            {
                "name": f"Require every {target['label']} test component",
                "if": "always()",
                "env": {
                    f"{component.upper()}_RESULT": f"${{{{ needs.{prefix}-test-{component}.result }}}}"
                    for component in target["components"]
                },
                "run": require_script(target),
            },
        ],
    }
    if prefix != "linux":
        job["needs"].insert(0, "linux-test")
        steps = job["steps"]
        steps.remove(next(step for step in steps if step.get("name") == "Require the fixture corpus replay"))
        steps.insert(5, download("linux-test-verification", "linux-test-verification", **{"if": planned}))
    return job


BUILDERS = {"core": core_job, "prepare": prepare_job, "shards": shards_job, "other": other_job, "vet": vet_job}

EXPECTED_TOP_LEVEL = {
    "name": "test",
    "on": {
        "push": {"branches": ["main"]},
        "pull_request": {"types": ["opened", "synchronize", "reopened", "ready_for_review", "converted_to_draft"]},
        "workflow_dispatch": None,
    },
    "permissions": {"contents": "read"},
    # Only a pull request's superseded run is cancelled; every other run has a
    # group of its own and completes.
    "concurrency": {
        "group": "test-${{ github.event.pull_request.number || github.run_id }}",
        "cancel-in-progress": "${{ github.event_name == 'pull_request' }}",
    },
}


def expected_jobs():
    jobs = {}
    for prefix, target in TARGETS.items():
        for component in target["components"]:
            jobs[f"{prefix}-test-{component}"] = BUILDERS[component](prefix, target)
        jobs[f"{prefix}-test"] = aggregate_job(prefix, target)
    return jobs


def uses_differences(expected, actual, where):
    """A step's action: the same action, pinned at least as firmly as the contract asks."""
    if expected.startswith("./") and actual == expected:
        return []
    name = expected.partition("@")[0]
    if not isinstance(actual, str) or "@" not in actual:
        return [f"{where}: {actual!r}, want {expected!r}"]
    actual_name, _, ref = actual.partition("@")
    if actual_name != name:
        return [f"{where}: {actual!r} is not the action {name!r}"]
    if COMMIT_SHA.fullmatch(ref):
        return []
    return [f"{where}: {actual!r} must be pinned to a 40-character commit SHA"]


def differences(expected, actual, where):
    """Every path at which two parsed values differ, as readable lines."""
    if isinstance(expected, dict) and isinstance(actual, dict):
        found = []
        for key in sorted(set(expected) | set(actual)):
            if key not in actual:
                found.append(f"{where}.{key}: missing, want {expected[key]!r}")
            elif key not in expected:
                found.append(f"{where}.{key}: unexpected {actual[key]!r}")
            elif key == "uses" and isinstance(expected[key], str):
                found += uses_differences(expected[key], actual[key], f"{where}.{key}")
            else:
                found += differences(expected[key], actual[key], f"{where}.{key}")
        return found
    if isinstance(expected, list) and isinstance(actual, list):
        if len(expected) != len(actual):
            def label(item):
                if isinstance(item, dict):
                    return item.get("name") or item.get("uses") or item.get("run")
                return item

            return [
                f"{where}: has {len(actual)} entries {[label(item) for item in actual]!r}, "
                f"want {len(expected)} {[label(item) for item in expected]!r}"
            ]
        found = []
        for position, (want, got) in enumerate(zip(expected, actual)):
            found += differences(want, got, f"{where}[{position}]")
        return found
    if type(expected) is not type(actual) or expected != actual:
        return [f"{where}: {actual!r}, want {expected!r}"]
    return []


EXPECTED_MUTATION_CHECK_JOB = {
    "strategy": {"fail-fast": False, "matrix": {"shard": [1, 2, 3]}},
    "if": NOT_DRAFT,
    "runs-on": AGGREGATE_RUNNER,
    "timeout-minutes": 15,
    "steps": [checkout(), setup_python(), {"run": f"python -B {H}/mutation_check.py" + " --shard '${{ matrix.shard }}/3'"}],
}


def watchdog_budget_failures(jobs):
    """A watched shard job states budget + stop deadline + upload allowance <= its timeout.

    Read from the workflow itself, so a change that moves the model and the
    workflow together still cannot leave the watchdog's report and the
    evidence upload outside the job.
    """
    failures = []
    for prefix, target in TARGETS.items():
        job = jobs.get(f"{prefix}-test-shards")
        if not target["watchdog"] or not isinstance(job, dict):
            continue
        where = f"jobs.{prefix}-test-shards"
        steps = [step for step in job.get("steps", []) if step.get("name") == "Execute the assigned compiled roots"]
        if len(steps) != 1:
            failures.append(f"{where}: no single shard launch step")
            continue
        tokens = steps[0].get("run", "").split()
        values = {}
        for flag in ("--shard-budget", "--job-timeout"):
            if tokens.count(flag) != 1 or tokens.index(flag) + 1 >= len(tokens):
                failures.append(f"{where}: the launch does not pass {flag} exactly once")
                continue
            values[flag] = tokens[tokens.index(flag) + 1]
        if len(values) != 2:
            continue
        timeout = job.get("timeout-minutes")
        try:
            budget = watchdog.parse_duration(values["--shard-budget"])
            job_timeout = watchdog.parse_duration(values["--job-timeout"])
            stop = run_shard.stop_deadline(budget, values["--job-timeout"])
        except ValueError as error:
            failures.append(f"{where}: {error}")
            continue
        if not isinstance(timeout, int) or job_timeout != timeout * 60:
            failures.append(f"{where}: --job-timeout {values['--job-timeout']} is not timeout-minutes {timeout!r}")
        elif budget + stop + run_shard.UPLOAD_ALLOWANCE_SECONDS > timeout * 60:
            failures.append(f"{where}: budget {budget:g}s + stop {stop:g}s + upload exceeds the job timeout")
    return failures


def contract_failures(text):
    """Every way the workflow text departs from the contract; empty when it holds."""
    try:
        workflow = workflow_yaml.load(text)
    except workflow_yaml.UnsupportedYaml as error:
        return [f"workflow is outside the YAML subset the contract can read: {error}"]
    if not isinstance(workflow, dict) or not isinstance(workflow.get("jobs"), dict):
        return ["workflow has no jobs mapping"]
    failures = []
    for key, expected in EXPECTED_TOP_LEVEL.items():
        if key not in workflow:
            failures.append(f"{key}: missing")
        else:
            failures += differences(expected, workflow[key], key)
    unexpected_top = set(workflow) - set(EXPECTED_TOP_LEVEL) - {"jobs"}
    if unexpected_top:
        failures.append(f"unexpected top-level keys {sorted(unexpected_top)!r}")
    jobs = workflow["jobs"]
    expected = expected_jobs()
    sharded = {name for name in jobs if name.startswith(tuple(f"{prefix}-test" for prefix in TARGETS))}
    for name in sorted(sharded - set(expected)):
        failures.append(f"jobs.{name}: unexpected job on a sharded target's test path")
    for name, job in expected.items():
        if name not in jobs:
            failures.append(f"jobs.{name}: missing")
        else:
            failures += differences(job, jobs[name], f"jobs.{name}")
    if "harness-mutation-check" not in jobs:
        failures.append("jobs.harness-mutation-check: missing")
    else:
        failures += differences(
            EXPECTED_MUTATION_CHECK_JOB, jobs["harness-mutation-check"], "jobs.harness-mutation-check"
        )
    # The required check names exist exactly once across the whole workflow.
    names = [job.get("name", key).removesuffix(DRAFT_SUFFIX)
             for key, job in jobs.items() if isinstance(job, dict)]
    for target in TARGETS.values():
        if names.count(target["check"]) != 1:
            failures.append(f"check name {target['check']!r} is carried by {names.count(target['check'])} jobs")
    # The plan a workflow asks for is the one the committed settings describe.
    for prefix, target in TARGETS.items():
        settings = json.loads((HARNESS / target["settings"]).read_text(encoding="utf-8"))
        if settings["timeout"] != "30m":
            failures.append(f"{target['settings']}: package timeout must match the local full suite")
        if settings["shardCount"] != target["shardCount"]:
            failures.append(f"{target['settings']}: shardCount {settings['shardCount']} is not pinned")
    failures += watchdog_budget_failures(jobs)
    return failures


def replace_once(old, new):
    def mutate(text):
        if text.count(old) != 1:
            raise AssertionError(f"mutation anchor occurs {text.count(old)} times: {old!r}")
        return text.replace(old, new)

    return mutate


def replace_every(pattern, new):
    """Replace every match of a regular expression; at least one must match."""

    def mutate(text):
        mutated, count = re.subn(pattern, new, text)
        if count == 0:
            raise AssertionError(f"mutation anchor never occurs: {pattern!r}")
        return mutated

    return mutate


# Edits to action references that are not a change to the test path: a newer
# commit for the same action.
ACCEPTED_ACTION_BUMPS = [
    ("setup-python commit bump", replace_every(
        r"actions/setup-python@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/setup-python@" + "12" * 20 + " # v99.1.2"
    )),
    ("checkout commit bump", replace_every(
        r"actions/checkout@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/checkout@" + "ab" * 20 + " # v99.0.0"
    )),
    ("setup-go commit bump", replace_every(
        r"actions/setup-go@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/setup-go@" + "34" * 20 + " # v99.0.0"
    )),
    ("download-artifact commit bump", replace_every(
        r"actions/download-artifact@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/download-artifact@" + "cd" * 20 + " # v99.0.0"
    )),
    ("upload-artifact commit bump", replace_every(
        r"actions/upload-artifact@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/upload-artifact@" + "ef" * 20 + " # v99.0.0"
    )),
    ("cache commit bump", replace_every(
        r"actions/cache/(restore|save)@[0-9a-f]{40} # v\d+\.\d+\.\d+", r"actions/cache/\1@" + "01" * 20 + " # v99.0.0"
    )),
]


def replace_in_job(job, old, new, count=1):
    """Replace old with new inside one top-level job's text."""

    def mutate(text):
        start = text.index(f"\n  {job}:\n") + 1
        following = [
            text.index(f"\n  {other}:\n", start) + 1
            for other in list(expected_jobs()) + ["bm25-adapter"]
            if f"\n  {other}:\n" in text[start + 1:]
        ]
        end = min(following)
        block = text[start:end]
        if block.count(old) != count:
            raise AssertionError(f"mutation anchor occurs {block.count(old)} times in {job}: {old!r}")
        return text[:start] + block.replace(old, new) + text[end:]

    return mutate


def all_targets(build):
    """One mutation per sharded target, so all are proven symmetrically."""
    return [(f"{label} [{prefix}]", mutate) for prefix in TARGETS for label, mutate in build(prefix)]


def per_target_mutations(prefix):
    target = TARGETS[prefix]
    aggregate, prepare, shards, other = (f"{prefix}-test{suffix}" for suffix in ("", "-prepare", "-shards", "-other"))
    planned = f"        if: ${{{{ !cancelled() && needs.{prefix}-test-prepare.result == 'success' }}}}\n"
    verify_tail = "            --expected-repository-sha '${{ github.sha }}'\n"
    first_result = f'"${target["components"][0].upper()}_RESULT" '
    last_component = target["components"][-1]
    # The leading newline anchors the job-level key, not a step's deeper `if`.
    job_if = f"\n    if: {AGGREGATE_IF}\n"
    yield "aggregate job-level if removed", replace_in_job(aggregate, job_if, "\n")
    yield "aggregate skipped on workflow cancellation", replace_in_job(
        aggregate, job_if, "\n    if: ${{ !cancelled() && !github.event.pull_request.draft }}\n"
    )
    yield "cancelled run can pass with successful dependencies", replace_in_job(
        aggregate, "        if: cancelled()\n        run: exit 1\n", "        if: false\n        run: exit 1\n"
    )
    yield "aggregate keeps working after cancellation", replace_in_job(
        aggregate, planned, planned.replace("!cancelled()", "always()"), count=6
    )
    yield "skipped draft can satisfy the required check", replace_in_job(
        aggregate, DRAFT_SUFFIX, ""
    )
    yield "aggregate skips failed dependencies", replace_in_job(aggregate, job_if, f"\n    if: {NOT_DRAFT}\n")
    yield "aggregate runs on drafts", replace_in_job(aggregate, job_if, "\n    if: always()\n")
    yield "prepare runs on drafts", replace_in_job(prepare, f"\n    if: {NOT_DRAFT}\n", "\n")
    yield "aggregate job-level if is !cancelled()", replace_in_job(
        aggregate, job_if, "\n    if: ${{ !cancelled() }}\n"
    )
    yield "aggregate job-level if requires prepare success", replace_in_job(
        aggregate, job_if, f"\n    if: needs.{prefix}-test-prepare.result == 'success'\n"
    )
    yield "aggregate job continue-on-error", replace_in_job(
        aggregate, job_if, job_if + "    continue-on-error: true\n"
    )
    yield "shards job continue-on-error", replace_in_job(
        shards, "    strategy:\n", "    continue-on-error: true\n    strategy:\n"
    )
    yield "shard step continue-on-error", replace_in_job(
        shards,
        "      - name: Execute the assigned compiled roots\n",
        "      - name: Execute the assigned compiled roots\n        continue-on-error: true\n",
    )
    yield "shard step if: false", replace_in_job(
        shards,
        "      - name: Execute the assigned compiled roots\n",
        "      - name: Execute the assigned compiled roots\n        if: false\n",
    )
    yield "shard job if: false", replace_in_job(shards, "    strategy:\n", "    if: false\n    strategy:\n")
    yield "fail-fast: false removed", replace_in_job(shards, "      fail-fast: false\n", "")
    yield "max-parallel changed", replace_in_job(
        shards, f"      max-parallel: {target['shardCount']}\n", "      max-parallel: 1\n"
    )
    yield "matrix is a literal", replace_in_job(
        shards, f"${{{{ fromJSON(needs.{prefix}-test-prepare.outputs.shard-matrix) }}}}", "[0]"
    )
    yield "matrix output is hardcoded", replace_in_job(
        prepare, "${{ steps.shard-matrix.outputs.value }}", "'[0]'"
    )
    yield "shards do not need the plan", replace_in_job(shards, f"    needs: [{prefix}-test-prepare, {prefix}-test-core]\n", "")
    yield "shard job timeout raised", replace_in_job(
        shards, f"    timeout-minutes: {target['shardTimeout']}\n", "    timeout-minutes: 105\n"
    )

    yield "verifier escapes with || true", replace_in_job(
        aggregate, verify_tail, verify_tail.rstrip("\n") + " || true\n"
    )
    yield "verifier loses its commit anchor", replace_in_job(
        aggregate,
        f'--output "${{{{ runner.temp }}}}/{prefix}-test-verification.json" \\\n' + verify_tail,
        f'--output "${{{{ runner.temp }}}}/{prefix}-test-verification.json"\n',
    )
    yield "verifier deleted", replace_in_job(
        aggregate,
        "      - name: Verify exact root, package, process, and artifact coverage\n" + planned,
        "      - name: Verify exact root, package, process, and artifact coverage\n" + planned.replace(
            "!cancelled() &&", "false &&"
        ),
    )
    yield "verifier step continue-on-error", replace_in_job(
        aggregate,
        "      - name: Verify exact root, package, process, and artifact coverage\n",
        "      - name: Verify exact root, package, process, and artifact coverage\n        continue-on-error: true\n",
    )
    yield "final step exits 0", replace_in_job(aggregate, "              exit 1\n", "              exit 0\n")
    yield "final step if removed", replace_in_job(
        aggregate,
        f"      - name: Require every {target['label']} test component\n        if: always()\n",
        f"      - name: Require every {target['label']} test component\n",
    )
    yield "result dropped from the final loop", replace_in_job(aggregate, first_result, "")
    yield "result env mapped to another job", replace_in_job(
        aggregate,
        f"SHARDS_RESULT: ${{{{ needs.{prefix}-test-shards.result }}}}",
        f"SHARDS_RESULT: ${{{{ needs.{prefix}-test-prepare.result }}}}",
    )
    yield "job dropped from needs", replace_in_job(aggregate, f", {prefix}-test-{last_component}]", "]")
    yield "check renamed", replace_in_job(
        aggregate, f"    name: {target['check']}{DRAFT_SUFFIX}\n", f"    name: {target['check']} (all){DRAFT_SUFFIX}\n"
    )
    yield "unit-test step if: false", replace_in_job(
        other,
        "      - name: Validate the sharding harness\n",
        "      - name: Validate the sharding harness\n        if: false\n",
    )
    yield "unit-test step removed", replace_in_job(other, UNIT_TESTS, "echo no tests")
    yield "non-heavy job continue-on-error", replace_in_job(
        other, f"    needs: [{prefix}-test-prepare, {prefix}-test-core]\n", f"    needs: [{prefix}-test-prepare, {prefix}-test-core]\n    continue-on-error: true\n"
    )
    yield "go vet || true", replace_in_job(
        f"{prefix}-test-vet" if "vet" in target["components"] else other,
        "run: go vet ./...\n",
        "run: go vet ./... || true\n",
    )
    yield "prepare escapes with || true", replace_in_job(
        prepare, "prepare.py", "prepare.py --help || true; python -B prepare.py"
    )


def workflow_mutations():
    mutations = all_targets(per_target_mutations)
    mutations += [
        ("windows cache save loses its deadline", replace_in_job(
            "windows-test-prepare", f"        timeout-minutes: {WINDOWS_SAVE_TIMEOUT}\n", ""
        )),
        ("windows cache save ignores slow preparation", replace_in_job(
            "windows-test-prepare", WINDOWS_SAVE_TIMEOUT, "8"
        )),
        ("windows cache save runs without a whole minute left", replace_in_job(
            "windows-test-prepare", WINDOWS_SAVE_IF, PUSH_ONLY
        )),
        ("windows cache save becomes required", replace_in_job(
            "windows-test-prepare", "        continue-on-error: true\n", ""
        )),
        ("windows bundle upload becomes optional", replace_in_job(
            "windows-test-prepare", "      - name: Upload immutable Windows test bundle\n",
            "      - name: Upload immutable Windows test bundle\n        continue-on-error: true\n",
        )),
        ("windows vet job continue-on-error", replace_in_job(
            "windows-test-vet", "    timeout-minutes: 10\n", "    timeout-minutes: 10\n    continue-on-error: true\n"
        )),
        ("windows shard per-test timeout dropped", replace_in_job(
            "windows-test-shards", "            --test-timeout 5m `\n", ""
        )),
        ("windows shard per-test timeout raised", replace_in_job(
            "windows-test-shards", "            --test-timeout 5m `\n", "            --test-timeout 30m `\n"
        )),
        ("windows shard budget dropped", replace_in_job(
            "windows-test-shards", "            --shard-budget 13m `\n", ""
        )),
        ("windows shard budget counts from the runner, not the job", replace_in_job(
            "windows-test-shards", "            --budget-start $env:SHARD_JOB_STARTED `\n", ""
        )),
        ("windows shard stop deadline not derived from the job timeout", replace_in_job(
            "windows-test-shards", "            --job-timeout 15m `\n", ""
        )),
        ("windows shard job timeout leaves no room to stop and upload", replace_in_job(
            "windows-test-shards", "    timeout-minutes: 15\n", "    timeout-minutes: 14\n"
        )),
        ("windows shard exit code discarded", replace_in_job("windows-test-shards", "          exit $LASTEXITCODE\n", "          exit 0\n")),
        ("windows prepare exit code unchecked", replace_in_job(
            "windows-test-prepare", "          if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }\n", ""
        )),
        ("macos vet step if: false", replace_in_job(
            "macos-test-other", "        if: ${{ !cancelled() }}\n        shell: bash\n        run: go vet ./...\n",
            "        if: false\n        shell: bash\n        run: go vet ./...\n",
        )),
        ("macos native Rust assertions dropped", replace_in_job(
            "macos-test-other", "python -B scripts/graph-core.py host-tests", "echo skipped"
        )),
        ("windows native Rust assertions skipped on cache hit", replace_in_job(
            "windows-test-core", "        run: python -B scripts/graph-core.py host-tests\n",
            "        if: steps.core.outputs.cache-hit != 'true'\n        run: python -B scripts/graph-core.py host-tests\n",
        )),
        ("windows native Rust failure ignored", replace_in_job(
            "windows-test-core", "      - name: Check native Rust inventory behavior\n",
            "      - name: Check native Rust inventory behavior\n        continue-on-error: true\n",
        )),
        ("pull_request trigger removed", replace_once(
            "  pull_request:\n    types: [opened, synchronize, reopened, ready_for_review, converted_to_draft]\n", ""
        )),
        ("marking ready does not start checks", replace_once(", ready_for_review", "")),
        ("returning to draft does not supersede a run", replace_once(", converted_to_draft", "")),
        ("push trigger narrowed", replace_once("    branches: [main]\n", "    branches: [release]\n")),
        ("pull requests no longer cancel superseded runs", replace_once(
            "  cancel-in-progress: ${{ github.event_name == 'pull_request' }}\n", "  cancel-in-progress: true\n"
        )),
        ("runs on main share a concurrency group", replace_once(
            "  group: test-${{ github.event.pull_request.number || github.run_id }}\n",
            "  group: test-${{ github.ref }}\n",
        )),
        ("permissions widened", replace_once("permissions:\n  contents: read\n", "permissions:\n  contents: write\n")),
        ("linux vet step if: false", replace_in_job(
            "linux-test-other", "        if: ${{ !cancelled() }}\n", "        if: false\n"
        )),
        ("linux aggregate stops checking the corpus replay", replace_in_job(
            "linux-test",
            "      - name: Require the fixture corpus replay\n        if: ${{ !cancelled() && needs.linux-test-prepare.result == 'success' }}\n",
            "      - name: Require the fixture corpus replay\n        if: false\n",
        )),
        ("a second verify job appears", replace_once(
            "\n  bm25-adapter:\n",
            "\n  macos-test-verify:\n    runs-on: ubuntu-24.04\n    steps:\n      - run: exit 0\n\n  bm25-adapter:\n",
        )),
        ("harness mutation check may fail", replace_once(
            "      - run: python -B tools/ci-bench/windows-production/mutation_check.py --shard '${{ matrix.shard }}/3'\n",
            "      - run: python -B tools/ci-bench/windows-production/mutation_check.py --shard '${{ matrix.shard }}/3' || true\n",
        )),
        ("an anchor the reader cannot parse", replace_once("permissions:\n", "permissions: &p\n")),
        ("download-artifact unpinned to a tag", replace_every(
            r"actions/download-artifact@[0-9a-f]{40} # (v\d+\.\d+\.\d+)", r"actions/download-artifact@\1"
        )),
        ("upload-artifact unpinned to a moving tag", replace_every(
            r"actions/upload-artifact@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/upload-artifact@v7"
        )),
        ("cache unpinned to a tag", replace_every(
            r"actions/cache/(restore|save)@[0-9a-f]{40} # (v\d+\.\d+\.\d+)", r"actions/cache/\1@\2"
        )),
        ("download-artifact swapped for another action", replace_every(
            r"actions/download-artifact@", "someone-else/download-artifact@"
        )),
        ("checkout swapped for another action", replace_every(r"actions/checkout@", "actions/checkout-fork@")),
        ("checkout on a moving major tag", replace_every(
            r"actions/checkout@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/checkout@v7"
        )),
        ("checkout unpinned to its release tag", replace_every(
            r"actions/checkout@[0-9a-f]{40} # (v\d+\.\d+\.\d+)", r"actions/checkout@\1"
        )),
        ("setup-go on a branch", replace_every(
            r"actions/setup-go@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/setup-go@main"
        )),
        ("setup-python without a ref", replace_every(
            r"actions/setup-python@[0-9a-f]{40} # v\d+\.\d+\.\d+", "actions/setup-python"
        )),
    ]
    return mutations


MUTATIONS = workflow_mutations()


class WorkflowContractTests(unittest.TestCase):
    def setUp(self):
        self.text = WORKFLOW.read_text(encoding="utf-8")

    def test_mutation_matrix_is_an_exact_partition(self):
        job = workflow_yaml.load(self.text)["jobs"]["harness-mutation-check"]
        shards = job["strategy"]["matrix"]["shard"]
        selected = [edit for i in shards for edit in mutation_check.select_mutations(f"{i}/3")]
        self.assertCountEqual(selected, mutation_check.MUTATIONS)
        for invalid in ("0/3", "4/3", "1/0", "1/10000", "a/b"):
            with self.assertRaises(ValueError):
                mutation_check.select_mutations(invalid)

    def test_native_rust_build_uses_only_the_focused_crate(self):
        module = runpy.run_path(str(REPOSITORY / "scripts/graph-core.py"))
        with mock.patch("subprocess.run") as build, mock.patch("subprocess.check_output") as output, \
             mock.patch("builtins.print"):
            output.return_value = ("".join(f"test {name} ... ok\n" for name in module["HOST_TESTS"])
                                   + "test result: ok. 2 passed; 0 failed; 0 ignored;\n")
            module["host_tests"]()
            binary = output.call_args.args[0][0]
            build.assert_called_once_with((
                "rustc", "--edition=2021", "--test", REPOSITORY / "rust/graph-core/host_tests.rs",
                "-o", binary), check=True)
            self.assertEqual(output.call_args.args[0][1:4], ("--exact", *module["HOST_TESTS"]))
            self.assertFalse(binary.parent.exists())

    def test_native_rust_compile_failure_stops_before_execution(self):
        module = runpy.run_path(str(REPOSITORY / "scripts/graph-core.py"))
        with mock.patch("subprocess.run", side_effect=subprocess.CalledProcessError(1, "rustc")), \
             mock.patch("subprocess.check_output") as output:
            with self.assertRaises(subprocess.CalledProcessError):
                module["host_tests"]()
            output.assert_not_called()

    def test_native_rust_tests_require_both_passes_and_zero_exit(self):
        module = runpy.run_path(str(REPOSITORY / "scripts/graph-core.py"))
        tests = ("inventory::platform::tests::constraints",
                 "inventory::standalone_git_disables_transport_and_lazy_fetch")
        self.assertEqual(module["HOST_TESTS"], tests)
        passes = "".join(f"test {name} ... ok\n" for name in tests)
        summary = "test result: ok. 2 passed; 0 failed; 0 ignored;\n"
        good = passes + summary
        with mock.patch("subprocess.run"), mock.patch("subprocess.check_output") as output, \
             mock.patch("builtins.print"):
            for text in ("", passes, good.replace("ok", "ignored", 1), good.replace(tests[0], "renamed"),
                         passes.splitlines(keepends=True)[0] + summary, passes + good, good + summary):
                output.return_value = text
                with self.assertRaises(SystemExit):
                    module["host_tests"]()
            output.side_effect = subprocess.CalledProcessError(1, "host-tests")
            with self.assertRaises(subprocess.CalledProcessError):
                module["host_tests"]()

    def test_release_target_split_matches_local_gate(self):
        # Capture the actual local test command without compiling. Drift in the
        # default mode, flags, manifest or an extra step needs explicit review.
        script = REPOSITORY / "scripts/graph-core.py"
        with mock.patch.object(sys, "argv", [str(script), "test"]), \
             mock.patch("os.chdir"), mock.patch("subprocess.check_output", return_value=b'{"Dir":"fixture"}'), \
             mock.patch("subprocess.run") as run:
            runpy.run_path(str(script), run_name="__main__")
        manifest = REPOSITORY / "rust/graph-core/Cargo.toml"
        self.assertEqual([call.args[0] for call in run.call_args_list], [
            ("cargo", "fmt", "--manifest-path", manifest, "--", "--check"),
            ("cargo", "test", "--release", "--locked", "--manifest-path", manifest),
        ])
        jobs = workflow_yaml.load(self.text)["jobs"]
        self.assert_release_jobs(jobs)

    def assert_release_jobs(self, jobs):
        self.assertEqual(differences({
            "if": NOT_DRAFT, "runs-on": "ubuntu-24.04",
            "strategy": {"fail-fast": False, "matrix": {"suite": ["library", "binary", "integration"]}},
            "steps": [
                checkout(),
                {"uses": SETUP_GO, "with": {"go-version-file": "go.mod", "cache": False}},
                {"name": "Test release targets", "env": {"SUITE": "${{ matrix.suite }}"},
                 "run": """set -euo pipefail
TREE_SITTER_DIR=$(python3 -c 'import runpy; print(runpy.run_path("scripts/graph-core.py")["cargo_environment"]()["TREE_SITTER_DIR"])')
export TREE_SITTER_DIR
manifest=rust/graph-core/Cargo.toml
suite=(cargo --locked test --release --manifest-path "$manifest")
case "$SUITE" in
  library)
    rustup component add rustfmt
    cargo fmt --manifest-path "$manifest" -- --check
    "${suite[@]}" --lib
    python3 -I scripts/merge-base-compare_test.py
    ;;
  binary)
    "${suite[@]}" --bins
    bash scripts/test-selected-families.sh
    "${suite[@]}" --doc
    ;;
  integration)
    "${suite[@]}" --test '*' --examples
    ;;
  *) exit 1 ;;
esac
"""},
            ],
        }, jobs["rust-targets"], "rust-targets"), [])
        self.assertEqual(jobs["rust-tests"], {
            "needs": "rust-targets", "if": AGGREGATE_IF, "runs-on": "ubuntu-24.04",
            "steps": [
                {"name": "Require every release target", "if": "always()",
                 "run": 'test "${{ needs.rust-targets.result }}" = success'},
                REJECT_CANCELLED,
            ],
        })

    def test_parity_workers_and_gates_cover_the_original_shards(self):
        workflow = workflow_yaml.load(WORKFLOW.with_name("family-parity.yml").read_text())
        self.assert_parity(workflow)

    def assert_parity(self, workflow):
        shared = {"timeout-minutes": 120, "runs-on": "ubuntu-24.04"}
        shards = [1, 2, 3, 4]
        core = "${{ needs.build.outputs.core }}"
        bundle = "${{ needs.build.outputs.bundle }}"
        shard = "${{ matrix.shard }}"
        part = "${{ matrix.part }}"
        prefix = f"parity-{bundle}-{shard}"
        expected = {
            "name": "Rust family parity",
            "on": {"pull_request": EXPECTED_TOP_LEVEL["on"]["pull_request"]},
            "permissions": {"contents": "read"},
            "concurrency": {"group": "family-parity-${{ github.event.pull_request.number }}",
                            "cancel-in-progress": True},
            "jobs": {
                "build": {
                    **shared, "if": NOT_DRAFT,
                    "outputs": {"reference": "${{ steps.pin.outputs.reference }}", "core": "${{ steps.pin.outputs.core }}", "worker": "${{ steps.pin.outputs.worker }}",
                                "bundle": "${{ steps.upload.outputs.artifact-id }}"},
                    "steps": [
                        checkout(), {"uses": SETUP_GO, "with": {"go-version-file": "go.mod", "cache": False}},
                        setup_python(), {"uses": "./.github/actions/graph-core"},
                        {"name": "Check comparison failure cases",
                         "run": "python3 -B -m unittest discover -s tools/phase1 -p '*_test.py'"},
                        {"uses": CHECKOUT, "with": {
                            "ref": "e21ebc2a567b5bdbf66ff766fa90372972312d44",
                            "path": "dist/reference-src", "persist-credentials": False}},
                        {"name": "Build and pin independent reference and candidate pairs", "id": "pin",
                         "run": '''go build -o dist/core/replay ./tools/phase1
mkdir -p dist/core/reference
(
  cd dist/reference-src
  test "$(git rev-parse HEAD)" = e21ebc2a567b5bdbf66ff766fa90372972312d44
  python3 -B scripts/graph-core.py build ../core/reference
  cp ../../tools/phase1/replay.go tools/phase1/replay.go
  go build -o ../core/reference/replay ./tools/phase1
)
echo "reference=$(sha256sum dist/core/reference/{replay,standalone-graph} | sha256sum | cut -d' ' -f1)" >> "$GITHUB_OUTPUT"
echo "core=$(sha256sum dist/core/standalone-graph | cut -d' ' -f1)" >> "$GITHUB_OUTPUT"
echo "worker=$(sha256sum dist/core/replay | cut -d' ' -f1)" >> "$GITHUB_OUTPUT"
'''},
                        {"uses": UPLOAD, "id": "upload", "with": {
                            "name": "parity-tools-${{ github.run_attempt }}",
                            "path": "dist/core/replay\ndist/core/reference/\ndist/core/standalone-graph\n",
                            "if-no-files-found": "error", "retention-days": 1}},
                    ],
                },
                "replay": {
                    **shared, "needs": "build",
                    "strategy": {"fail-fast": False, "matrix": {"shard": shards, "part": [0, 1, 2, 3]}},
                    "steps": [
                        checkout(), setup_python(),
                        {"uses": DOWNLOAD, "with": {"artifact-ids": bundle, "merge-multiple": True, "path": "dist/core"}},
                        {"name": "Compare ordered snapshots and cache replays against the pinned reference",
                         "env": {"CORE": core, "REFERENCE": "${{ needs.build.outputs.reference }}", "WORKER": "${{ needs.build.outputs.worker }}", "SHARD": shard, "PART": part},
                         "run": r'''test "$(sha256sum dist/core/standalone-graph | cut -d' ' -f1)" = "$CORE"
test "$(sha256sum dist/core/replay | cut -d' ' -f1)" = "$WORKER"
test "$(sha256sum dist/core/reference/{replay,standalone-graph} | sha256sum | cut -d' ' -f1)" = "$REFERENCE"
chmod +x dist/core/{replay,standalone-graph} dist/core/reference/{replay,standalone-graph}
python3 -B tools/phase1/compare.py --reference "$PWD/dist/core/reference" --shard "$((SHARD + 4 * PART))/16" --jobs 4 \
  --worker "$PWD/dist/core/replay" --core "$PWD/dist/core/standalone-graph" \
  --output "$RUNNER_TEMP/phase1"
'''},
                        {"uses": UPLOAD, "with": {"name": f"{prefix}-{part}", "path": "${{ runner.temp }}/phase1",
                                                  "retention-days": 1, "overwrite": True, "if-no-files-found": "error"}},
                    ],
                },
                "compare": {
                    **shared, "needs": ["build", "replay"], "if": AGGREGATE_IF,
                    "strategy": {"fail-fast": False, "matrix": {"shard": shards}},
                    "env": {"PREFIX": prefix},
                    "steps": [
                        {"name": "Require every replay", "if": "always()",
                         "run": 'test "${{ needs.build.result }}" = success\ntest "${{ needs.replay.result }}" = success\n'},
                        checkout(), setup_python(), download("${{ env.PREFIX }}-*", "parts"),
                        {"name": "Check the complete original shard against the ledger",
                         "env": {"CORE": core, "SHARD": shard + "/4"},
                         "run": r'''for part in 0 1 2 3; do
  mv "$RUNNER_TEMP/parts/$PREFIX-$part" "$RUNNER_TEMP/parts/part-$part"
done
python3 -B tools/phase1/gate.py --public-only --shard "$SHARD" \
  --parts-core "$CORE" "$RUNNER_TEMP/parts"
'''},
                        REJECT_CANCELLED,
                    ],
                },
            },
        }
        self.assertEqual(differences(expected, workflow, "family-parity"), [])

    def test_partition_contracts_reject_early_success_and_disabled_steps(self):
        parity = WORKFLOW.with_name("family-parity.yml").read_text()
        for source, name, command in (
            (self.text, "rust-targets", '"${suite[@]}" --lib'),
            (self.text, "rust-targets", '"${suite[@]}" --bins'),
            (self.text, "rust-targets", '"${suite[@]}" --doc'),
            (self.text, "rust-targets", '"${suite[@]}" --test'),
            (parity, "build", "python3 -B -m unittest"),
            (parity, "replay", "python3 -B tools/phase1/compare.py"),
            (parity, "compare", "python3 -B tools/phase1/gate.py"),
        ):
            for edit in ("exit", "if", "continue-on-error"):
                with self.subTest(job=name, command=command, edit=edit):
                    workflow = workflow_yaml.load(source)
                    steps = workflow["jobs"][name]["steps"]
                    step, = [s for s in steps if command in s.get("run", "")]
                    if edit == "exit":
                        step["run"] = step["run"].replace(command, "exit 0\n" + command)
                    else:
                        step[edit] = edit == "continue-on-error"
                    with self.assertRaises(AssertionError):
                        if name == "rust-targets":
                            self.assert_release_jobs(workflow["jobs"])
                        else:
                            self.assert_parity(workflow)

    def test_workflow_meets_the_contract(self):
        self.assertEqual(contract_failures(self.text), [])

    def test_every_fail_open_edit_is_reported(self):
        self.assertGreater(len(MUTATIONS), 70)
        for label, mutate in MUTATIONS:
            with self.subTest(mutation=label):
                mutated = mutate(self.text)
                self.assertNotEqual(mutated, self.text)
                self.assertNotEqual(contract_failures(mutated), [], f"{label}: not reported")

    def test_the_watchdog_stops_and_uploads_inside_the_job_timeout(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        self.assertEqual(watchdog_budget_failures(jobs), [])
        job = jobs["windows-test-shards"]
        launch = next(step for step in job["steps"] if step.get("name") == "Execute the assigned compiled roots")
        self.assertEqual(job["timeout-minutes"] * 60, 13 * 60 + run_shard.stop_deadline(780.0, "15m") + 60)
        original = launch["run"]
        # The model and the workflow moved together still cannot squeeze the gap.
        for label, old, new, timeout in (
            ("budget eats the stop deadline", "--shard-budget 13m", "--shard-budget 14m", 15),
            ("job timeout and its flag disagree", "--job-timeout 15m", "--job-timeout 15m", 16),
            ("job timeout not passed", "--job-timeout 15m", "", 15),
        ):
            with self.subTest(label):
                self.assertIn(old, original)
                launch["run"] = original.replace(old, new)
                job["timeout-minutes"] = timeout
                self.assertNotEqual(watchdog_budget_failures(jobs), [], label)
        launch["run"], job["timeout-minutes"] = original, 15
        self.assertEqual(watchdog_budget_failures(jobs), [])

    def test_action_version_bumps_are_not_contract_changes(self):
        for label, mutate in ACCEPTED_ACTION_BUMPS:
            with self.subTest(bump=label):
                bumped = mutate(self.text)
                self.assertNotEqual(bumped, self.text)
                self.assertEqual(contract_failures(bumped), [], label)

    def test_mutations_cover_all_targets_equally(self):
        counts = {prefix: sum(1 for label, _ in MUTATIONS if label.endswith(f"[{prefix}]")) for prefix in TARGETS}
        self.assertEqual(len(set(counts.values())), 1, counts)

    def test_aggregates_are_the_only_jobs_with_the_required_check_names(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        for prefix, target in TARGETS.items():
            with self.subTest(target=prefix):
                job = jobs[f"{prefix}-test"]
                self.assertEqual(job["name"], target["check"] + DRAFT_SUFFIX)
                self.assertEqual(job["name"].replace(DRAFT_SUFFIX, ""), target["check"])
                self.assertEqual(job["if"], AGGREGATE_IF)
                self.assertEqual(
                    job["needs"], ([] if prefix == "linux" else ["linux-test"]) + [f"{prefix}-test-{component}" for component in target["components"]]
                )
                # Everything on the path to the check is in `needs`: each component, and
                # nothing a component needs that the aggregate does not.
                for component in target["components"]:
                    needed = jobs[f"{prefix}-test-{component}"].get("needs", [])
                    for upstream in [needed] if isinstance(needed, str) else needed:
                        self.assertIn(upstream, job["needs"])

    def test_skipped_draft_jobs_cannot_supply_any_required_check(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        required = {"lint", "statusline (ubuntu-latest)", "statusline (macos-latest)"}
        for target in TARGETS.values():
            required.update([target["check"], target["check"].replace("test (", "build (")])
        ready, draft = [], []
        for key, job in jobs.items():
            name = job.get("name", key)
            for runner in job.get("strategy", {}).get("matrix", {}).get("os", [""]):
                expanded = name.replace("${{ matrix.os }}", runner)
                ready.append(expanded.replace(DRAFT_SUFFIX, ""))
                draft.append(expanded.replace(DRAFT_SUFFIX, " (draft)"))
        for check in required:
            with self.subTest(check=check):
                self.assertEqual(ready.count(check), 1)
                self.assertNotIn(check, draft)
                self.assertEqual(draft.count(check + " (draft)"), 1)

    def test_cancelled_ready_runs_stop_work_and_fail_even_after_successful_dependencies(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        for name in ["lint", *(f"{prefix}-test" for prefix in TARGETS)]:
            with self.subTest(job=name):
                job = jobs[name]
                self.assertEqual(job["if"], AGGREGATE_IF)
                self.assertNotIn("continue-on-error", job)
                steps = job["steps"] if name == "lint" else job["steps"][:-1]
                self.assertEqual(steps[-1], REJECT_CANCELLED)
                for step in steps[:-1]:
                    self.assertIn("!cancelled()", step["if"])

    def test_no_test_path_job_or_step_can_pass_without_running(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        # Step conditions are independent of the job-level draft guard.
        allowed_conditions = {"always()", "${{ !cancelled() }}", PUSH_ONLY}
        for prefix in TARGETS:
            allowed = allowed_conditions | {
                f"${{{{ !cancelled() && needs.{prefix}-test-prepare.result == 'success' }}}}"
            }
            for name, job in jobs.items():
                if not name.startswith(f"{prefix}-test"):
                    continue
                with self.subTest(job=name):
                    self.assertNotIn("continue-on-error", job)
                    if name == f"{prefix}-test":
                        self.assertEqual(job["if"], AGGREGATE_IF)
                    elif "needs" in job:
                        self.assertNotIn("if", job)
                    else:
                        self.assertEqual(job["if"], NOT_DRAFT)
                    for step in job["steps"]:
                        windows_save = name == "windows-test-prepare" and step is job["steps"][-1]
                        if not windows_save:
                            self.assertNotIn("continue-on-error", step)
                        if windows_save:
                            self.assertEqual(step["uses"].split("@")[0], "actions/cache/save")
                            self.assertIs(step["continue-on-error"], True)
                            self.assertEqual(step["if"], WINDOWS_SAVE_IF)
                            self.assertEqual(step["timeout-minutes"], WINDOWS_SAVE_TIMEOUT)
                        elif name == f"{prefix}-test" and step["if"] == "cancelled()":
                            self.assertEqual(step, REJECT_CANCELLED)
                        elif name == f"{prefix}-test" and step["if"] == LIVE_STEP:
                            self.assertIn(step["uses"].split("@")[0], {"actions/checkout", "actions/setup-python"})
                        elif "if" in step:
                            self.assertIn(step["if"], allowed)
                        script = step.get("run", "")
                        for escape in ("||", "exit 0", "set +e", "SilentlyContinue", "; true"):
                            self.assertNotIn(escape, script)
                        if step.get("shell") == "pwsh":
                            self.assertTrue(script.startswith("$ErrorActionPreference = 'Stop'\n"))

    @unittest.skipUnless(shutil.which("pwsh"), "needs PowerShell")
    def test_windows_cache_save_fits_after_slow_preparation(self):
        job = workflow_yaml.load(self.text)["jobs"]["windows-test-prepare"]
        steps = job["steps"]
        self.assertEqual(steps[-3]["name"], "Upload immutable Windows test bundle")
        self.assertEqual(steps[-2]["id"], "cache-budget")
        # Elapsed milliseconds to allowed whole minutes. Zero means no output.
        cases = {
            192_000: 8,  # Warm preparation leaves more than the cap.
            300_000: 8,
            300_001: 7,
            420_000: 6,
            600_000: 3,  # Cold preparation.
            720_000: 1,
            720_001: 0,
            840_000: 0,
        }
        # Replace only the clock reads. Start beyond a 32-bit tick count.
        script = f"""
$start = $now = 5000000000L
{steps[0]["run"]}
$env:CACHE_SAVE_DEADLINE_MS = (Get-Content $env:GITHUB_ENV).Split('=')[1]
foreach ($elapsed in {", ".join(map(str, cases))}) {{
  $now = $start + $elapsed
  "elapsed=$elapsed" >> $env:GITHUB_OUTPUT
  {steps[-2]["run"]}
}}
"""
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "output"
            subprocess.run(
                ["pwsh", "-NoProfile", "-NonInteractive", "-Command", script.replace("[Environment]::TickCount64", "$now")],
                env={
                    "PATH": os.environ["PATH"],
                    "HOME": directory,
                    "GITHUB_ENV": str(Path(directory) / "env"),
                    "GITHUB_OUTPUT": str(output),
                    "POWERSHELL_TELEMETRY_OPTOUT": "1",
                    "POWERSHELL_UPDATECHECK": "Off",
                },
                timeout=30,
                check=True,
            )
            expected = []
            for elapsed, minutes in cases.items():
                expected.append(f"elapsed={elapsed}")
                if minutes:
                    self.assertLessEqual(elapsed + minutes * 60000, (job["timeout-minutes"] - 2) * 60000)
                    expected.append(f"minutes={minutes}")
            self.assertEqual(output.read_text(encoding="utf-8").splitlines(), expected)

    @unittest.skipUnless(os.name == "posix" and shutil.which("bash"), "needs a POSIX bash")
    def test_final_step_fails_for_any_result_other_than_success(self):
        jobs = workflow_yaml.load(self.text)["jobs"]
        for prefix, target in TARGETS.items():
            step = jobs[f"{prefix}-test"]["steps"][-1]
            variables = sorted(step["env"])
            self.assertEqual(variables, sorted(f"{c.upper()}_RESULT" for c in target["components"]))

            def run(results):
                environment = {"PATH": os.environ["PATH"], **dict(zip(variables, results))}
                # GitHub runs `run:` steps with `bash -e`.
                return subprocess.run(
                    ["bash", "-e", "-c", step["run"]], env=environment, capture_output=True, text=True
                ).returncode

            with self.subTest(target=prefix):
                self.assertEqual(run(["success"] * len(variables)), 0)
                for position in range(len(variables)):
                    for result in ("failure", "cancelled", "skipped", ""):
                        results = ["success"] * len(variables)
                        results[position] = result
                        self.assertEqual(run(results), 1, (variables[position], result))

    def test_every_action_that_moves_artifacts_or_caches_is_pinned_to_a_commit(self):
        for line in self.text.splitlines():
            if "uses: actions/" in line and any(
                name in line for name in ("upload-artifact", "download-artifact", "actions/cache")
            ):
                self.assertRegex(line, r"@[0-9a-f]{40} # v\d+\.\d+\.\d+$")

    def test_every_workflow_python_command_disables_bytecode_writes(self):
        scripts = [
            step["run"]
            for job in workflow_yaml.load(self.text)["jobs"].values()
            for step in job["steps"]
            if "run" in step
        ]
        commands = [line for script in scripts for line in script.splitlines() if "python " in line]
        self.assertTrue(commands)
        for command in commands:
            self.assertEqual(command.count("python "), command.count("python -B "), command)

    def test_workflow_uses_only_ephemeral_hosted_runners_and_no_baseline(self):
        lowered = self.text.lower()
        for forbidden in ("self-hosted", "monolithic-baseline", "baseline-events", "-test.bench"):
            self.assertNotIn(forbidden, lowered)


if __name__ == "__main__":
    unittest.main()
