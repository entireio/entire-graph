import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import merge_time as timing  # noqa: E402


REQUIRED = timing.NATIVE | {"lint", "test (ubuntu-latest)"}
RUN = {"run_number": 1, "run_attempt": 1, "path": ".github/workflows/test.yml",
       "event": "pull_request", "created_at": "2026-12-23T12:00:00Z",
       "status": "completed", "conclusion": "success"}


def job(name, minute=4, result="success", attempt=1):
    return {"name": name, "run_attempt": attempt, "conclusion": result,
            "created_at": "2026-12-23T12:01:00Z", "started_at": "2026-12-23T12:02:00Z",
            "completed_at": f"2026-12-23T12:{minute:02}:00Z"}


class MergeTimeTests(unittest.TestCase):
    def test_linux_aggregate_is_required_even_in_the_shadow_comparison(self):
        linux = "test (ubuntu-latest)"
        jobs = [job(name) for name in (REQUIRED | timing.SHADOW) - {linux}]
        row = timing.measure(RUN, jobs + [job(linux, 12)], REQUIRED)
        for key in ("required", "shadowInputs"):
            self.assertEqual(row[key]["last"], linux)


    def test_last_required_and_shadow_input_include_wait_and_other_checks(self):
        jobs = [job(name) for name in REQUIRED | timing.SHADOW if name not in {timing.WINDOWS, "lint"}]
        jobs += [job(timing.WINDOWS, 10), job("lint", 7), job("optional", 15)]
        row = timing.measure(RUN, jobs, REQUIRED)
        self.assertEqual(row["required"]["seconds"], 600)
        self.assertEqual(row["shadowInputs"], {"status": "success", "seconds": 420, "last": "lint"})

    def test_partial_retry_uses_original_queue_and_latest_result(self):
        shard = job(timing.MACOS + " / shard 3")
        copied = dict(shard, run_attempt=2, created_at="2026-12-23T12:12:00Z")
        jobs = [job(name) for name in REQUIRED - {timing.WINDOWS}]
        jobs += [job(timing.WINDOWS, 18, attempt=2), job(timing.WINDOWS, 10, "failure"), shard, copied]
        row = timing.measure(dict(RUN, run_attempt=2), jobs, REQUIRED)
        self.assertEqual(row["required"]["seconds"], 1080)
        self.assertEqual(row["native"][timing.MACOS]["maxQueueSeconds"], 60)
        self.assertEqual(row["shadowInputs"]["status"], "missing")

    def test_missing_skipped_failed_and_cancelled_never_look_fast(self):
        rows = []
        for result in ("skipped", "failure", "cancelled", None):
            jobs = [job(name) for name in REQUIRED - {"lint"}]
            if result:
                jobs.append(job("lint", result=result))
            rows.append(timing.measure(RUN, jobs, REQUIRED))
        rows.append(timing.measure(dict(RUN, conclusion="cancelled"), [job(n) for n in REQUIRED], REQUIRED))
        self.assertEqual(timing.summary(rows)["required"], {"count": 0})

    def test_only_pairs_successful_pr_samples_with_both_shadows_and_rust(self):
        jobs = [job(name) for name in REQUIRED | timing.SHADOW]
        rows = [timing.measure(RUN, jobs, REQUIRED),
                timing.measure(dict(RUN, event="workflow_dispatch"), jobs, REQUIRED)]
        for name in ("native shadow (windows)", "native shadow (macos)", "rust-tests"):
            rows.append(timing.measure(RUN, [j for j in jobs if j["name"] != name], REQUIRED))
        summary = timing.summary(rows)
        self.assertEqual(summary["required"]["count"], 4)
        self.assertEqual(summary["pairedRequired"]["count"], 1)
        self.assertEqual(summary["pairedShadowInputs"]["count"], 1)

    def test_optional_failures_keep_required_times_and_only_exclude_failed_pairs(self):
        def failed_run(number, failed_job, minute):
            jobs = [job(name, minute, "failure" if name == failed_job else "success")
                    for name in REQUIRED | timing.SHADOW | {"optional"}]
            return timing.measure(dict(RUN, run_number=number, conclusion="failure"), jobs, REQUIRED)

        report = timing.summary([
            failed_run(1, "native shadow (windows)", 10),
            failed_run(2, "optional", 4),
            failed_run(3, "lint", 15),
        ])
        self.assertEqual(report["required"], {"count": 2, "medianSeconds": 420, "p95Seconds": 600})
        self.assertEqual(report["nonRequiredFailureRuns"], [1, 2])
        self.assertEqual(report["prOutcomes"], {"failure": 3})
        for key in ("pairedRequired", "pairedShadowInputs"):
            self.assertEqual(report[key], {"count": 1, "medianSeconds": 240, "p95Seconds": 240})

    def test_nearest_rank_and_even_median(self):
        rows = [timing.measure(RUN, [job(n, minute) for n in REQUIRED], REQUIRED) for minute in range(3, 23)]
        self.assertEqual(timing.summary(rows)["required"],
                         {"count": 20, "medianSeconds": 750, "p95Seconds": 1260})
