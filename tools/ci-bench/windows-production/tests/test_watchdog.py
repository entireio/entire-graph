"""The per-test watchdog, driven by a real child process that writes test2json.

The child stands in for `go tool test2json` running a test binary. Each case
names a scenario the child plays out: a test that never returns, a parallel
test paused longer than the timeout, a launch that goes silent outside any
test, a child whose own child keeps the output pipe open, and so on. The
deliberately hanging test lives only here, as a scenario of this fake child,
so it can never be part of the real suite.
"""

import io
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import unittest
from pathlib import Path
from unittest import mock


SCRIPT_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPT_DIR))

import watchdog  # noqa: E402


CHILD = textwrap.dedent(
    r'''
    import json, os, subprocess, sys, time
    scenario, pid_file = sys.argv[1], sys.argv[2]
    # Outside Windows a process leaves the launch's process group with its own
    # session; on Windows it is reached only through its parent's process id.
    OWN_SESSION = {} if os.name == "nt" else {"start_new_session": True}

    def event(action, test=None, output=None):
        value = {"Action": action, "Package": "example/pkg"}
        if test is not None:
            value["Test"] = test
        if output is not None:
            value["Output"] = output
        sys.stdout.write(json.dumps(value) + "\n")
        sys.stdout.flush()

    def grandchild(**kwargs):
        child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(600)"], **kwargs)
        with open(pid_file, "w") as handle:
            handle.write(str(child.pid))
        return child

    if scenario == "pass":
        event("start")
        event("run", "TestFast")
        event("output", "TestFast", "=== RUN   TestFast\n")
        event("pass", "TestFast")
        sys.stdout.buffer.write(b"raw non-JSON tail \xff")
        sys.stdout.flush()
    elif scenario == "hang":
        event("run", "TestFast")
        event("pass", "TestFast")
        event("run", "TestDeliberateHang")
        event("output", "TestDeliberateHang", "about to block on a child process\n")
        event("output", "TestDeliberateHang", "::set-output name=x::injected\n")
        event("run", "TestDeliberateHang/inner")
        grandchild(stdout=subprocess.DEVNULL)
        time.sleep(600)
    elif scenario == "paused":
        event("run", "TestParallel")
        event("pause", "TestParallel")
        for name in ("TestSequentialOne", "TestSequentialTwo"):
            event("run", name)
            for _ in range(4):
                time.sleep(0.15)
                event("output", name, "still working\n")
            event("pass", name)
        event("cont", "TestParallel")
        event("pass", "TestParallel")
    elif scenario == "silent":
        event("start")
        time.sleep(600)
    elif scenario == "pipe-held":
        event("run", "TestSpawns")
        event("pass", "TestSpawns")
        grandchild(stdout=sys.stdout)
    elif scenario == "hang-own-session":
        event("run", "TestEscapes")
        grandchild(stdout=subprocess.DEVNULL, **OWN_SESSION)
        time.sleep(600)
    elif scenario == "pipe-held-late-write":
        event("run", "TestSpawns")
        event("pass", "TestSpawns")
        # A process outside the launch's tree on every system: its own session
        # outside Windows, and started through a parent that exits at once, so
        # no live process and no recorded parent id leads to it from the launch.
        writer = (
            "import sys, time; time.sleep(4); "
            "sys.stdout.write('written after the stop\\n'); sys.stdout.flush()"
        )
        intermediate = (
            "import subprocess, sys; "
            f"child = subprocess.Popen([sys.executable, '-c', {writer!r}], stdout=sys.stdout, **{OWN_SESSION!r}); "
            f"open({pid_file!r}, 'w').write(str(child.pid))"
        )
        subprocess.run([sys.executable, "-c", intermediate], stdout=sys.stdout, check=True)
    elif scenario == "slow-but-busy":
        event("run", "TestLong")
        time.sleep(0.6)
        event("pass", "TestLong")
        time.sleep(600)
    '''
)


def alive(pid):
    return pid in {process["pid"] for process in watchdog.list_processes()}


class WatchdogLaunchTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        self.child = self.root / "child.py"
        self.child.write_text(CHILD, encoding="utf-8")
        self.pid_file = self.root / "grandchild.pid"
        self.addCleanup(self.kill_grandchild)

    def kill_grandchild(self):
        if self.pid_file.exists():
            text = self.pid_file.read_text().strip()
            if text and alive(int(text)):
                try:
                    os.kill(int(text), 9 if os.name != "nt" else 15)
                except OSError:
                    pass

    def launch(self, scenario, test_timeout=1.0, deadline_after=None, heartbeat=60.0, **extra):
        console = io.StringIO()
        started = time.monotonic()
        result = watchdog.run(
            [sys.executable, "-I", str(self.child), scenario, str(self.pid_file)],
            cwd=self.root,
            env=dict(os.environ),
            stdout_path=self.root / "out.jsonl",
            stderr_path=self.root / "out.stderr.log",
            label="shard 3 assignment 1/2",
            detail='package="example/pkg" roots=2',
            started=started,
            test_timeout=test_timeout,
            deadline=None if deadline_after is None else started + deadline_after,
            heartbeat_interval=heartbeat,
            console=console,
            poll=0.05,
            **extra,
        )
        return result, console.getvalue(), time.monotonic() - started

    def slow_listing(self, seen=None, console=None):
        """A process listing that blocks: a real command that never answers."""

        def listing(timeout):
            if seen is not None:
                seen.append((timeout, console.getvalue() if console else None))
            watchdog.bounded_output([sys.executable, "-c", "import time; time.sleep(600)"], timeout)
            return []

        return listing

    def test_a_slow_process_listing_cannot_outlast_the_stop_deadline(self):
        seen = []
        console = io.StringIO()
        started = time.monotonic()
        result = watchdog.run(
            [sys.executable, "-I", str(self.child), "hang", str(self.pid_file)],
            cwd=self.root,
            env=dict(os.environ),
            stdout_path=self.root / "out.jsonl",
            stderr_path=self.root / "out.stderr.log",
            label="shard 3 assignment 1/2",
            detail='package="example/pkg" roots=2',
            started=started,
            test_timeout=1.0,
            deadline=None,
            heartbeat_interval=60.0,
            stop_seconds=4.0,
            console=console,
            poll=0.05,
            processes=self.slow_listing(seen, console),
        )
        elapsed = time.monotonic() - started
        self.assertEqual(result.fired.reason, "test-timeout")
        # The hang fired after about a second; the whole stop took at most its deadline.
        self.assertLess(elapsed, 1.0 + 4.0 + 1.5)
        # The listing got a short share of the deadline, and the error annotation
        # and the running tests were printed before it began.
        (timeout, printed), = seen
        self.assertLessEqual(timeout, 2.0)
        self.assertIn("::error title=Per-test timeout::", printed)
        self.assertIn('watchdog running "TestDeliberateHang"', printed)
        self.assertEqual(result.report["processListingError"], "TimeoutExpired")
        self.assertIn("process listing failed: TimeoutExpired", console.getvalue())
        # Without a tree the launch itself is still killed and the stop is a failure.
        self.assertNotEqual(result.returncode, 0)

    def test_a_stop_after_the_budget_ends_within_the_budget_plus_the_stop_deadline(self):
        # The expired deadline leaves no time to wait for the kill. Reap the
        # single child outside the timed call, before Windows removes its stderr log.
        popen = subprocess.Popen

        def start_child(*args, **kwargs):
            child = popen(*args, **kwargs)
            self.addCleanup(child.wait, timeout=10)
            return child

        # The budget passed longer ago than the stop deadline, for instance while
        # an earlier launch was being stopped: this launch is killed at once.
        with mock.patch.object(watchdog.subprocess, "Popen", start_child):
            result, console, elapsed = self.launch(
                "silent", test_timeout=None, deadline_after=-30.0, stop_seconds=5.0,
                processes=self.slow_listing(),
            )
        self.assertEqual(result.fired.reason, "shard-budget")
        self.assertLess(elapsed, 3.0)
        self.assertEqual(result.report["processListingError"], "no time left in the stop deadline")
        self.assertIn("::error title=Per-test timeout::", console)
        self.assertEqual(result.returncode, watchdog.WATCHDOG_EXIT)

    def test_a_failed_process_listing_still_kills_the_hung_tests_children(self):
        # The launch stands in for `go tool test2json`; the grandchild for the
        # test binary that actually hangs. Without a listing it must still die.
        def failing_listing(timeout):
            raise RuntimeError("the system's process listing failed")

        result, console, elapsed = self.launch("hang", test_timeout=1.0, processes=failing_listing)
        self.assertEqual(result.fired.reason, "test-timeout")
        self.assertEqual(result.report["processListingError"], "RuntimeError")
        self.assertIsNone(result.report["treeKillError"])
        self.assertIn("killed without the listing", console)
        self.assertEqual(result.returncode, watchdog.WATCHDOG_EXIT)
        self.assertLess(elapsed, 20)
        grandchild = int(self.pid_file.read_text())
        deadline = time.monotonic() + 10
        while alive(grandchild) and time.monotonic() < deadline:
            time.sleep(0.1)
        self.assertFalse(alive(grandchild), "the hung test's child outlived a failed process listing")
        self.assertFalse(result.reader_detached)

    def test_a_child_that_left_the_launch_process_group_is_killed_from_the_listing(self):
        result, _, _ = self.launch("hang-own-session", test_timeout=1.0)
        self.assertEqual(result.fired.reason, "test-timeout")
        grandchild = int(self.pid_file.read_text())
        self.assertIn(grandchild, [process["pid"] for process in result.report["processes"]])
        deadline = time.monotonic() + 10
        while alive(grandchild) and time.monotonic() < deadline:
            time.sleep(0.1)
        self.assertFalse(alive(grandchild), "a child in its own session survived the stop")

    def test_output_after_a_detached_reader_is_dropped_without_an_error(self):
        errors = []
        previous = threading.excepthook
        threading.excepthook = lambda hook: errors.append(hook.exc_type.__name__)
        self.addCleanup(setattr, threading, "excepthook", previous)
        result, _, _ = self.launch("pipe-held-late-write", test_timeout=1.0, stop_seconds=2.0)
        self.assertTrue(result.reader_detached)
        self.assertEqual(result.fired.reason, "silent-outside-tests")
        written = (self.root / "out.jsonl").read_bytes()
        # The process outside the tree writes once run has returned, then exits;
        # the reader drains and drops that line, and ends with the pipe.
        deadline = time.monotonic() + 20
        while time.monotonic() < deadline and any(
            thread.name == "run-shard-watchdog-reader" for thread in threading.enumerate()
        ):
            time.sleep(0.1)
        self.assertFalse(any(thread.name == "run-shard-watchdog-reader" for thread in threading.enumerate()))
        self.assertEqual(errors, [])
        self.assertEqual((self.root / "out.jsonl").read_bytes(), written)
        self.assertNotIn(b"written after the stop", written)
        self.assertIn(b'"TestSpawns"', written)

    def test_a_failing_watch_kills_the_launch_and_raises(self):
        calls = []

        def clock():
            calls.append(None)
            if len(calls) > 40:
                raise KeyboardInterrupt
            return time.monotonic()

        with self.assertRaises(KeyboardInterrupt):
            self.launch("hang", test_timeout=600.0, clock=clock)
        grandchild = int(self.pid_file.read_text())
        deadline = time.monotonic() + 10
        while alive(grandchild) and time.monotonic() < deadline:
            time.sleep(0.1)
        self.assertFalse(alive(grandchild), "the launch outlived its failed watch")
        # The evidence file is closed and keeps what arrived.
        self.assertIn(b'"TestDeliberateHang"', (self.root / "out.jsonl").read_bytes())

    def test_a_process_listing_that_never_answers_is_bounded(self):
        started = time.monotonic()
        with self.assertRaises(subprocess.TimeoutExpired):
            watchdog.bounded_output([sys.executable, "-c", "import time; time.sleep(600)"], 1.0)
        self.assertLess(time.monotonic() - started, 4.0)

    def test_a_deliberately_hanging_test_fails_by_name_within_the_timeout(self):
        result, console, elapsed = self.launch("hang", test_timeout=1.0)
        self.assertIsNotNone(result.fired)
        self.assertEqual(result.fired.reason, "test-timeout")
        # The deepest hung test first, then the parent it holds.
        self.assertEqual(result.fired.tests, ["TestDeliberateHang/inner", "TestDeliberateHang"])
        self.assertNotEqual(result.returncode, 0)
        self.assertLess(elapsed, 20, "the hang was not stopped promptly")
        errors = [line for line in console.splitlines() if line.startswith("::error ")]
        self.assertEqual(len(errors), 1)
        self.assertIn('test "TestDeliberateHang/inner", "TestDeliberateHang"', errors[0])
        self.assertIn("1s per-test timeout", errors[0])
        # The dump names what ran and its last output, with workflow commands off.
        lines = console.splitlines()
        start = next(i for i, line in enumerate(lines) if line.startswith("::stop-commands::"))
        token = lines[start].split("::")[2]
        end = lines.index(f"::{token}::")
        dump = "\n".join(lines[start + 1 : end])
        self.assertIn('watchdog running "TestDeliberateHang"', dump)
        self.assertIn('"about to block on a child process"', dump)
        self.assertIn("name=", dump)
        for line in lines[start + 1 : end]:
            self.assertFalse(line.startswith("::"), line)
        self.assertNotIn("::set-output", "\n".join(lines[:start] + lines[end + 1 :]))
        # The process tree is in the report, and its members are gone.
        pids = [process["pid"] for process in result.report["processes"]]
        grandchild = int(self.pid_file.read_text())
        self.assertIn(grandchild, pids)
        deadline = time.monotonic() + 10
        while alive(grandchild) and time.monotonic() < deadline:
            time.sleep(0.1)
        self.assertFalse(alive(grandchild), "the hung test's child process survived")
        self.assertFalse(result.reader_detached)
        # Every byte the child wrote before the stop is kept.
        self.assertIn(b'"TestDeliberateHang/inner"', (self.root / "out.jsonl").read_bytes())

    def test_a_passing_launch_is_untouched_and_kept_byte_for_byte(self):
        result, console, _ = self.launch("pass", test_timeout=5.0)
        self.assertIsNone(result.fired)
        self.assertIsNone(result.report)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(console, "")
        content = (self.root / "out.jsonl").read_bytes()
        self.assertTrue(content.endswith(b"raw non-JSON tail \xff"))
        self.assertEqual(content.count(b"\n"), 4)

    def test_time_paused_for_parallel_tests_does_not_count(self):
        result, console, _ = self.launch("paused", test_timeout=1.0)
        self.assertIsNone(result.fired, console)
        self.assertEqual(result.returncode, 0)

    def test_silence_outside_any_test_is_reported(self):
        result, console, elapsed = self.launch("silent", test_timeout=1.0)
        self.assertEqual(result.fired.reason, "silent-outside-tests")
        self.assertEqual(result.fired.tests, [])
        self.assertIn("no running test", console)
        self.assertNotEqual(result.returncode, 0)
        self.assertLess(elapsed, 20)

    def test_a_child_holding_the_output_pipe_after_exit_cannot_hang_the_shard(self):
        result, _, elapsed = self.launch("pipe-held", test_timeout=1.0)
        self.assertEqual(result.fired.reason, "silent-outside-tests")
        self.assertLess(elapsed, 30)
        # The child itself exited 0, but a stopped launch never reads as a pass.
        self.assertEqual(result.returncode, watchdog.WATCHDOG_EXIT)

    def test_the_shard_budget_stops_a_launch_and_names_what_ran(self):
        result, console, elapsed = self.launch("hang", test_timeout=None, deadline_after=0.5)
        self.assertEqual(result.fired.reason, "shard-budget")
        self.assertIn("TestDeliberateHang", result.fired.tests)
        self.assertIn("shard budget is spent", console)
        self.assertLess(elapsed, 20)

    def test_heartbeat_names_the_longest_running_test(self):
        result, console, _ = self.launch("hang", test_timeout=1.5, heartbeat=0.3)
        beats = [line for line in console.splitlines() if " heartbeat " in line]
        self.assertTrue(beats)
        self.assertTrue(any('longest="TestDeliberateHang"' in line for line in beats), beats)
        self.assertEqual(result.fired.reason, "test-timeout")


class TrackerTests(unittest.TestCase):
    def feed(self, tracker, now, action, test=None, output=None):
        value = {"Action": action}
        if test:
            value["Test"] = test
        if output is not None:
            value["Output"] = output
        tracker.feed(json.dumps(value).encode() + b"\n", now)

    def test_running_tests_follow_run_pause_cont_and_terminal_events(self):
        tracker = watchdog.Tracker(0.0)
        self.feed(tracker, 0.0, "run", "TestA")
        self.feed(tracker, 1.0, "pause", "TestA")
        self.feed(tracker, 1.0, "run", "TestB")
        self.feed(tracker, 9.0, "pass", "TestB")
        self.feed(tracker, 9.0, "cont", "TestA")
        rows = tracker.snapshot(10.0)
        self.assertEqual([(row["test"], row["seconds"], row["paused"]) for row in rows], [("TestA", 2.0, False)])
        self.assertIsNone(watchdog.check(tracker, 10.0, 5.0, None))
        self.assertEqual(watchdog.check(tracker, 14.0, 5.0, None).tests, ["TestA"])
        self.feed(tracker, 14.0, "skip", "TestA")
        self.assertEqual(tracker.snapshot(14.0), [])

    def test_a_paused_test_never_times_out(self):
        tracker = watchdog.Tracker(0.0)
        self.feed(tracker, 0.0, "run", "TestP")
        self.feed(tracker, 0.0, "pause", "TestP")
        self.feed(tracker, 0.0, "run", "TestBusy")
        self.feed(tracker, 99.0, "output", "TestBusy", "tick\n")
        trigger = watchdog.check(tracker, 99.0, 100.0, None)
        self.assertIsNone(trigger)
        trigger = watchdog.check(tracker, 101.0, 100.0, None)
        self.assertEqual(trigger.tests, ["TestBusy"])

    def test_an_event_stamped_after_the_watchers_clock_read_counts_as_no_time(self):
        tracker = watchdog.Tracker(0.0)
        self.feed(tracker, 5.0, "run", "TestA")
        self.assertEqual(tracker.snapshot(4.6)[0]["seconds"], 0.0)
        self.assertEqual(tracker.idle_seconds(4.6), 0.0)

    def test_output_outside_tests_and_non_json_lines_go_to_the_package_tail(self):
        tracker = watchdog.Tracker(0.0)
        self.feed(tracker, 0.0, "output", None, "panic: boom\n")
        tracker.feed(b"not json \xff\n", 0.0)
        self.assertEqual(list(tracker.package_tail), ["panic: boom", "not json \ufffd"])
        self.assertEqual(tracker.events, 1)

    def test_durations(self):
        self.assertEqual(watchdog.parse_duration("5m"), 300.0)
        self.assertEqual(watchdog.parse_duration("45s"), 45.0)
        for bad in ("0m", "5", "1h", "-1s", "5m ", None):
            with self.assertRaises(ValueError):
                watchdog.parse_duration(bad)

    def test_descendants_walk_the_tree_from_the_root_only(self):
        processes = [
            {"pid": 1, "ppid": 0, "name": "init", "command": ""},
            {"pid": 10, "ppid": 1, "name": "go", "command": ""},
            {"pid": 11, "ppid": 10, "name": "pkg.test", "command": ""},
            {"pid": 12, "ppid": 11, "name": "git", "command": ""},
            {"pid": 20, "ppid": 1, "name": "other", "command": ""},
        ]
        self.assertEqual([item["pid"] for item in watchdog.descendants(processes, 10)], [10, 11, 12])

    def test_annotation_text_cannot_break_out_of_its_line(self):
        self.assertEqual(watchdog.annotation_escape("a%b\r\nc"), "a%25b%0D%0Ac")


if __name__ == "__main__":
    unittest.main()
