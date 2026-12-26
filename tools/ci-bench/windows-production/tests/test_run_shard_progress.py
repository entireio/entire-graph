import argparse
import hashlib
import io
import json
import subprocess
import sys
import tempfile
import threading
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock


SCRIPT_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPT_DIR))

import run_shard  # noqa: E402


REPOSITORY_SHA = "a" * 40
GO_VERSION = "go version go1.26.0 windows/amd64"
PACKAGES = ["example/heavy", 'example/quo"te']
STDOUT_SENTINEL = b'{"Action":"output","Output":"CHILD-STDOUT-SENTINEL \\u00e9\\n"}\r\n\x00tail'
STDERR_SENTINEL = b"CHILD-STDERR-SENTINEL \xff\xfe raw bytes\r\n"
CONSOLE_MARKERS = ("heartbeat", "assignment ", "elapsed=")


class Console(io.StringIO):
    """Thread-safe capture of the runner's own stderr that signals heartbeats."""

    def __init__(self):
        super().__init__()
        self.lock = threading.Condition()
        self.heartbeat_lines = []

    def write(self, text):
        with self.lock:
            if " heartbeat " in text:
                self.heartbeat_lines.append(text)
                self.lock.notify_all()
            return super().write(text)

    def wait_for_heartbeat(self, fragment, timeout):
        """Wait until a heartbeat line containing fragment has been written."""
        with self.lock:
            return self.lock.wait_for(
                lambda: any(fragment in line for line in self.heartbeat_lines), timeout
            )


def heartbeat_threads():
    return [
        thread
        for thread in threading.enumerate()
        if thread.name.startswith("run-shard-heartbeat")
    ]


class JoinRecordingThread(threading.Thread):
    started_threads = []

    def start(self):
        JoinRecordingThread.started_threads.append(self)
        self.join_calls = 0
        super().start()

    def join(self, timeout=None):
        self.join_calls += 1
        super().join(timeout)


class FakeGo:
    """Stands in for every subprocess.run call made by run_shard.run."""

    def __init__(self, go, tool_directory, child):
        self.go = go
        self.tool_directory = tool_directory
        self.child = child
        self.test_calls = []
        self.list_calls = []
        self.listing = b"TestA\nTestB\nBenchmarkC\n"

    def __call__(self, argv, **kwargs):
        if argv[1:] == ["-test.paniconexit0", "-test.list=."]:
            self.list_calls.append((list(argv), dict(kwargs)))
            return subprocess.CompletedProcess(argv, 0, self.listing, b"")
        if argv[:1] == ["git"] and "rev-parse" in argv:
            return subprocess.CompletedProcess(argv, 0, REPOSITORY_SHA + "\n", "")
        if argv[:1] == ["git"] and "status" in argv:
            return subprocess.CompletedProcess(argv, 0, "", "")
        if argv == [self.go, "version"]:
            return subprocess.CompletedProcess(argv, 0, GO_VERSION + "\n", "")
        if argv[:3] == [self.go, "env", "-json"]:
            value = dict(run_shard.TARGET_ENVIRONMENT)
            value["GOTOOLDIR"] = str(self.tool_directory)
            return subprocess.CompletedProcess(argv, 0, json.dumps(value), "")
        if argv == [self.go, "clean", "-testcache"]:
            return subprocess.CompletedProcess(argv, 0, b"", b"")
        if argv[:3] == [self.go, "tool", "test2json"]:
            self.test_calls.append((list(argv), dict(kwargs)))
            return self.child(argv, kwargs, len(self.test_calls) - 1)
        raise AssertionError(f"unexpected subprocess.run call: {argv!r}")


def child_writing_sentinels(returncodes):
    def child(argv, kwargs, index):
        kwargs["stdout"].write(STDOUT_SENTINEL)
        kwargs["stderr"].write(STDERR_SENTINEL)
        return subprocess.CompletedProcess(argv, returncodes[index])

    return child


class RunShardProgressTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        root = Path(self.temporary.name).resolve()
        self.repository = root / "repo"
        self.bundle = root / "bundle"
        self.output = root / "out"
        self.tool_directory = root / "gotool"
        self.tool_directory.mkdir()
        go = root / "bin" / "go.exe"
        go.parent.mkdir()
        go.write_bytes(b"fake go")
        self.go = str(go.resolve())
        (self.bundle / "binaries").mkdir(parents=True)
        assignments = []
        for position, package in enumerate(PACKAGES):
            relative = f"pkg{position}"
            (self.repository / relative).mkdir(parents=True)
            binary = self.bundle / "binaries" / f"pkg{position}.test.exe"
            binary.write_bytes(f"binary {position}".encode())
            assignments.append(
                {
                    "importPath": package,
                    "binaryName": binary.name,
                    "binarySha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
                    "runRegex": "^(TestA|TestB)$",
                    "roots": ["TestA", "TestB", "TestC"][: position + 2],
                    "packageDirectoryRelative": relative,
                }
            )
        plan = {
            "schema": run_shard.PLAN_SCHEMA,
            "targetEnvironment": dict(run_shard.TARGET_ENVIRONMENT),
            "shardCount": 3,
            "repositorySha": REPOSITORY_SHA,
            "goVersion": GO_VERSION,
            "settings": {
                "shuffle": "off",
                "timeout": "25m",
                "commandLineLimit": 32767,
                "testParallel": 4,
                "goMaxProcs": 2,
            },
            "shards": [{"index": 1, "assignments": assignments}],
        }
        (self.bundle / "plan.json").write_text(json.dumps(plan), encoding="utf-8")
        self.assignments = assignments
        self.argv = [
            "--repository", str(self.repository),
            "--bundle", str(self.bundle),
            "--output", str(self.output),
            "--shard-index", "1",
            "--expected-repository-sha", REPOSITORY_SHA,
        ]

    def patched(self, fake):
        stack = [
            mock.patch.object(run_shard.sys, "platform", "win32"),
            mock.patch.object(run_shard.shutil, "which", return_value=self.go),
            mock.patch.object(run_shard.subprocess, "run", side_effect=fake),
        ]
        for patcher in stack:
            patcher.start()
            self.addCleanup(patcher.stop)

    def run_direct(self, child, interval=60.0):
        fake = FakeGo(self.go, self.tool_directory, child)
        self.patched(fake)
        console = Console()
        metadata = {"invocations": []}
        args = run_shard.parse_args(self.argv)
        with redirect_stderr(console), redirect_stdout(io.StringIO()):
            exit_code = run_shard.run(args, metadata, heartbeat_interval=interval)
        return fake, console.getvalue(), metadata, exit_code

    def artifact_files(self):
        return sorted(path for path in self.output.rglob("*") if path.is_file())

    def assert_no_console_markers_in_artifacts(self):
        files = self.artifact_files()
        self.assertTrue(files)
        for path in files:
            content = path.read_bytes()
            for marker in CONSOLE_MARKERS:
                self.assertNotIn(marker.encode(), content, f"{marker!r} leaked into {path.name}")

    def test_duration_excludes_heartbeat_shutdown(self):
        clock = [0.0]
        original = run_shard.stop_heartbeat
        def shutdown(*args):
            clock[0] += 1.0
            return original(*args)
        def child(argv, kwargs, index):
            clock[0] += 0.25
            return subprocess.CompletedProcess(argv, 0)
        with mock.patch.object(run_shard.time, "monotonic", side_effect=lambda: clock[0]), mock.patch.object(run_shard, "stop_heartbeat", side_effect=shutdown):
            _, console, metadata, _ = self.run_direct(child)
        self.assertEqual([row["durationSeconds"] for row in metadata["invocations"]], [0.25, 0.25])
        self.assertEqual(console.count("elapsed=0.250s"), 2)

    def test_start_and_end_lines_identify_each_assignment_on_the_console(self):
        _, console, _, exit_code = self.run_direct(child_writing_sentinels([0, 7]))
        self.assertEqual(exit_code, 7)
        lines = [line for line in console.splitlines() if " assignment " in line]
        starts = [line for line in lines if " start " in line]
        ends = [line for line in lines if " end " in line]
        self.assertEqual(len(starts), 2)
        self.assertEqual(len(ends), 2)
        for ordinal, (package, start, end) in enumerate(zip(PACKAGES, starts, ends), 1):
            label = f"shard 1 assignment {ordinal}/2"
            roots = len(self.assignments[ordinal - 1]["roots"])
            for line in (start, end):
                self.assertIn(label, line)
                self.assertIn(f"package={json.dumps(package)}", line)
                self.assertIn(f"roots={roots}", line)
            self.assertRegex(end, r"elapsed=\d+\.\d{3}s")
        self.assertIn("exit=0", ends[0])
        self.assertIn("exit=7", ends[1])
        self.assertLess(console.index(starts[0]), console.index(ends[0]))
        self.assertLess(console.index(ends[0]), console.index(starts[1]))
        self.assertEqual(heartbeat_threads(), [])

    def test_heartbeat_reports_the_running_assignment_and_stops_afterwards(self):
        observed = []

        def child(argv, kwargs, index):
            observed.append(bool(heartbeat_threads()))
            # Each assignment must produce its own beat: wait for this assignment's
            # prefix, not merely any earlier heartbeat.
            self.assertTrue(
                console.wait_for_heartbeat(f"assignment {index + 1}/2 heartbeat", 5),
                f"no heartbeat while assignment {index + 1} ran",
            )
            kwargs["stdout"].write(STDOUT_SENTINEL)
            kwargs["stderr"].write(STDERR_SENTINEL)
            return subprocess.CompletedProcess(argv, 0)

        fake = FakeGo(self.go, self.tool_directory, child)
        self.patched(fake)
        console = Console()
        args = run_shard.parse_args(self.argv)
        with redirect_stderr(console):
            exit_code = run_shard.run(args, {"invocations": []}, heartbeat_interval=0.001)
        self.assertEqual(exit_code, 0)
        self.assertEqual(observed, [True, True])
        text = console.getvalue()
        beats = [line for line in text.splitlines() if " heartbeat " in line]
        self.assertTrue(beats)
        for position in (1, 2):
            self.assertTrue(any(f"shard 1 assignment {position}/2 heartbeat" in line for line in beats))
        for line in beats:
            self.assertRegex(line, r"^shard 1 assignment [12]/2 heartbeat package=\"[^\n]*\" roots=\d+ elapsed=\d+\.\d+s$")
        self.assertEqual(heartbeat_threads(), [])
        self.assert_no_console_markers_in_artifacts()

    def test_child_bytes_land_only_in_artifacts(self):
        fake, console, _, _ = self.run_direct(child_writing_sentinels([0, 0]))
        for position, package in enumerate(PACKAGES):
            stem = f"{position:02d}-{package.replace('/', '_').replace(chr(34), '_')}"
            self.assertEqual((self.output / f"{stem}.jsonl").read_bytes(), STDOUT_SENTINEL)
            self.assertEqual((self.output / f"{stem}.stderr.log").read_bytes(), STDERR_SENTINEL)
        self.assertEqual(
            (self.output / "shard-events.jsonl").read_bytes(),
            (STDOUT_SENTINEL + b"\n") * 2,
        )
        self.assertNotIn("SENTINEL", console)
        self.assertEqual(len(fake.test_calls), 2)
        self.assert_no_console_markers_in_artifacts()

    def test_child_invocation_arguments_are_unchanged(self):
        fake, _, _, _ = self.run_direct(child_writing_sentinels([0, 0]))
        environment = dict(run_shard.os.environ)
        environment.update({"GOOS": "windows", "GOARCH": "amd64", "CGO_ENABLED": "1", "GOMAXPROCS": "2"})
        for position, (argv, kwargs) in enumerate(fake.test_calls):
            assignment = self.assignments[position]
            package_directory = self.repository / assignment["packageDirectoryRelative"]
            binary = (self.bundle / "binaries" / assignment["binaryName"]).resolve()
            expected_argv = [
                self.go, "tool", "test2json", "-t", "-p", assignment["importPath"], str(binary),
                "-test.paniconexit0", "-test.timeout=25m", "-test.run=^(TestA|TestB)$",
                "-test.shuffle=off", "-test.parallel=4", "-test.v=test2json",
            ]
            self.assertEqual(argv, expected_argv)
            self.assertEqual(sorted(kwargs), ["check", "cwd", "env", "stderr", "stdout"])
            self.assertIs(kwargs["check"], False)
            self.assertEqual(kwargs["cwd"], package_directory)
            self.assertEqual(
                kwargs["env"],
                run_shard.direct_test_environment(environment, package_directory, self.tool_directory),
            )
            stem = f"{position:02d}-{assignment['importPath'].replace('/', '_').replace(chr(34), '_')}"
            self.assertEqual(Path(kwargs["stdout"].name), self.output / f"{stem}.jsonl")
            self.assertEqual(Path(kwargs["stderr"].name), self.output / f"{stem}.stderr.log")
            self.assertEqual(kwargs["stdout"].mode, "wb")
            self.assertEqual(kwargs["stderr"].mode, "wb")
            self.assertTrue(kwargs["stdout"].closed)
            self.assertTrue(kwargs["stderr"].closed)

    def test_nonzero_child_exit_propagates_with_unchanged_metadata(self):
        fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([23, 0]))
        self.patched(fake)
        console = Console()
        with redirect_stderr(console), redirect_stdout(io.StringIO()):
            exit_code = run_shard.main(self.argv)
        self.assertEqual(exit_code, 23)
        metadata = json.loads((self.output / "shard-metadata.json").read_text(encoding="utf-8"))
        self.assertEqual(metadata["exitCode"], 23)
        self.assertEqual(metadata["errors"], [])
        self.assertEqual([item["exitCode"] for item in metadata["invocations"]], [23, 0])
        self.assertEqual(
            sorted(metadata["invocations"][0]),
            sorted(
                [
                    "package", "binaryName", "binarySha256", "rootCount", "listedNames", "commandLineUtf16Units",
                    "durationSeconds", "exitCode", "paniconexit0", "workingDirectoryRelative",
                    "pwdMatchesPackageDirectory", "goToolDirectoryPrependedToPath",
                ]
            ),
        )
        self.assertNotIn("heartbeat", json.dumps(metadata))
        self.assertIn("exit=23", console.getvalue())
        self.assertEqual(heartbeat_threads(), [])
        self.assert_no_console_markers_in_artifacts()

    def test_watched_launches_record_the_watchdog_and_stop_at_the_shard_budget(self):
        calls = []

        def fake_watch(argv, **kwargs):
            calls.append((argv, kwargs))
            kwargs["stdout_path"].write_bytes(STDOUT_SENTINEL)
            kwargs["stderr_path"].write_bytes(b"")
            fired = run_shard.watchdog.Trigger("shard-budget", ["TestA"], "the shard budget is spent")
            return run_shard.watchdog.Result(124, fired, {"reason": "shard-budget"}, False)

        fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([0, 0]))
        self.patched(fake)
        metadata = {"invocations": []}
        args = run_shard.parse_args(self.argv + ["--test-timeout", "5m", "--shard-budget", "9m"])
        console = Console()
        with mock.patch.object(run_shard.watchdog, "run", side_effect=fake_watch), redirect_stderr(console):
            exit_code = run_shard.run(args, metadata, heartbeat_interval=60.0)
        self.assertEqual(exit_code, 124)
        # The budget stopped the first launch, so the second was never started.
        self.assertEqual(len(calls), 1)
        self.assertEqual(fake.test_calls, [])
        argv, kwargs = calls[0]
        self.assertEqual(argv[1:4], ["tool", "test2json", "-t"])
        self.assertEqual(kwargs["test_timeout"], 300.0)
        self.assertIsNotNone(kwargs["deadline"])
        self.assertEqual(metadata["testTimeout"], "5m")
        self.assertEqual(metadata["shardBudget"], "9m")
        self.assertEqual(metadata["skippedAfterShardBudget"], [PACKAGES[1]])
        self.assertEqual(
            metadata["invocations"][0]["watchdog"],
            {"fired": "shard-budget", "tests": ["TestA"], "readerDetached": False},
        )
        self.assertEqual(metadata["invocations"][0]["exitCode"], 124)
        report = json.loads((self.output / "00-example_heavy.watchdog.json").read_text(encoding="utf-8"))
        self.assertEqual(report, {"reason": "shard-budget"})
        self.assertIn("exit=124", console.getvalue())

    def test_the_shard_budget_counts_from_the_job_start(self):
        calls = []

        def fake_watch(argv, **kwargs):
            calls.append(kwargs)
            kwargs["stdout_path"].write_bytes(b"")
            kwargs["stderr_path"].write_bytes(b"")
            return run_shard.watchdog.Result(0, None, None, False)

        fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([0, 0]))
        self.patched(fake)
        started = int(run_shard.time.time()) - 120
        metadata = {"invocations": []}
        args = run_shard.parse_args(
            self.argv + ["--shard-budget", "10m", "--budget-start", str(started)]
        )
        before = run_shard.time.monotonic()
        with mock.patch.object(run_shard.watchdog, "run", side_effect=fake_watch), redirect_stderr(Console()):
            self.assertEqual(run_shard.run(args, metadata), 0)
        remaining = calls[0]["deadline"] - before
        # Ten minutes from a job start two minutes ago leaves about eight.
        self.assertGreater(remaining, 470)
        self.assertLess(remaining, 481)
        self.assertIsNone(calls[0]["test_timeout"])
        self.assertEqual(metadata["budgetStart"], started)
        self.assertEqual(len(calls), 2)

    def test_watchdog_durations_are_validated(self):
        fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([0, 0]))
        self.patched(fake)
        future = str(int(run_shard.time.time()) + 3600)
        for bad in (
            ["--test-timeout", "5"],
            ["--shard-budget", "0m"],
            ["--budget-start", "1700000000"],
            ["--shard-budget", "10m", "--budget-start", "soon"],
            ["--shard-budget", "10m", "--budget-start", future],
        ):
            with self.subTest(bad=bad):
                args = run_shard.parse_args(self.argv + bad)
                with redirect_stderr(Console()), self.assertRaises(ValueError):
                    run_shard.run(args, {"invocations": []})

    def test_heartbeat_thread_is_joined_when_child_raises(self):
        for error in (
            subprocess.TimeoutExpired(["go"], 1),
            RuntimeError("child launcher exploded"),
        ):
            with self.subTest(error=type(error).__name__):
                alive_during = []

                def child(argv, kwargs, index, error=error):
                    alive_during.append(len(heartbeat_threads()))
                    raise error

                fake = FakeGo(self.go, self.tool_directory, child)
                with mock.patch.object(run_shard.sys, "platform", "win32"), mock.patch.object(
                    run_shard.shutil, "which", return_value=self.go
                ), mock.patch.object(run_shard.subprocess, "run", side_effect=fake):
                    args = run_shard.parse_args(self.argv)
                    with redirect_stderr(Console()):
                        with self.assertRaises(type(error)):
                            run_shard.run(args, {"invocations": []}, heartbeat_interval=60.0)
                self.assertEqual(alive_during, [1])
                self.assertEqual(heartbeat_threads(), [])

    def test_raising_child_still_prints_one_terminal_end_line(self):
        for error in (
            subprocess.TimeoutExpired(["go", "SECRET-ARGV"], 1),
            RuntimeError("SECRET-EXCEPTION-PAYLOAD"),
        ):
            with self.subTest(error=type(error).__name__):

                def child(argv, kwargs, index, error=error):
                    raise error

                fake = FakeGo(self.go, self.tool_directory, child)
                console = Console()
                with mock.patch.object(run_shard.sys, "platform", "win32"), mock.patch.object(
                    run_shard.shutil, "which", return_value=self.go
                ), mock.patch.object(run_shard.subprocess, "run", side_effect=fake):
                    args = run_shard.parse_args(self.argv)
                    with redirect_stderr(console):
                        with self.assertRaises(type(error)) as raised:
                            run_shard.run(args, {"invocations": []}, heartbeat_interval=60.0)
                # The original exception object propagates unchanged.
                self.assertIs(raised.exception, error)
                lines = console.getvalue().splitlines()
                starts = [line for line in lines if " start " in line]
                ends = [line for line in lines if " end " in line]
                self.assertEqual(len(starts), 1)
                self.assertEqual(len(ends), 1)
                self.assertRegex(
                    ends[0],
                    r"^shard 1 assignment 1/2 end package=\"[^\n]*\" roots=\d+ "
                    rf"elapsed=\d+\.\d{{3}}s exit=exception:{type(error).__name__}$",
                )
                # The end line is terminal: it follows the start and nothing follows it.
                self.assertEqual(lines[-1], ends[0])
                self.assertLess(lines.index(starts[0]), lines.index(ends[0]))
                # Only the exception class is reported; no payload or argv leaks.
                self.assertNotIn("SECRET", console.getvalue())
                self.assertEqual(heartbeat_threads(), [])

    def test_a_watched_launch_that_raises_prints_one_terminal_end_line(self):
        for error in (OSError("SECRET-POPEN-FAILURE"), KeyboardInterrupt()):
            with self.subTest(error=type(error).__name__):
                fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([0, 0]))
                self.patched(fake)
                args = run_shard.parse_args(self.argv + ["--test-timeout", "5m"])
                console = Console()
                with mock.patch.object(run_shard.watchdog, "run", side_effect=error), redirect_stderr(console):
                    with self.assertRaises(type(error)) as raised:
                        run_shard.run(args, {"invocations": []}, heartbeat_interval=60.0)
                self.assertIs(raised.exception, error)
                lines = console.getvalue().splitlines()
                ends = [line for line in lines if " end " in line]
                self.assertEqual(len(ends), 1)
                self.assertRegex(
                    ends[0],
                    r"^shard 1 assignment 1/2 end package=\"[^\n]*\" roots=\d+ "
                    rf"elapsed=\d+\.\d{{3}}s exit=exception:{type(error).__name__}$",
                )
                self.assertEqual(lines[-1], ends[0])
                self.assertNotIn("SECRET", console.getvalue())

    def test_the_stop_deadline_is_the_gap_between_the_budget_and_the_job_timeout(self):
        calls = []

        def fake_watch(argv, **kwargs):
            calls.append(kwargs)
            kwargs["stdout_path"].write_bytes(b"")
            kwargs["stderr_path"].write_bytes(b"")
            return run_shard.watchdog.Result(0, None, None, False)

        fake = FakeGo(self.go, self.tool_directory, child_writing_sentinels([0, 0]))
        self.patched(fake)
        metadata = {"invocations": []}
        args = run_shard.parse_args(self.argv + ["--shard-budget", "13m", "--job-timeout", "15m"])
        with mock.patch.object(run_shard.watchdog, "run", side_effect=fake_watch), redirect_stderr(Console()):
            self.assertEqual(run_shard.run(args, metadata), 0)
        # 15m job - 13m budget - 60s for the upload leaves the stop one minute.
        self.assertEqual([call["stop_seconds"] for call in calls], [60.0, 60.0])
        self.assertEqual(metadata["stopSeconds"], 60.0)
        self.assertEqual(metadata["jobTimeout"], "15m")
        # Without a job timeout the watchdog keeps its own default.
        self.assertEqual(run_shard.stop_deadline(780.0, None), run_shard.watchdog.STOP_SECONDS)
        for budget, job, pattern in (
            ("14m", "15m", "leaves 0s"),
            ("13m", "13m", "leaves -60s"),
            ("13m", "869s", "leaves 29s"),
            (None, "15m", "needs --shard-budget"),
        ):
            with self.subTest(budget=budget, job=job):
                extra = ["--job-timeout", job] + ([] if budget is None else ["--shard-budget", budget])
                if budget is None:
                    extra += ["--test-timeout", "5m"]
                args = run_shard.parse_args(self.argv + extra)
                with redirect_stderr(Console()), self.assertRaisesRegex(ValueError, pattern):
                    run_shard.run(args, {"invocations": []})

    def test_heartbeat_thread_is_joined_after_nonzero_exit(self):
        alive_during = []

        def child(argv, kwargs, index):
            alive_during.append(len(heartbeat_threads()))
            return subprocess.CompletedProcess(argv, 5)

        _, _, _, exit_code = self.run_direct(child, interval=60.0)
        self.assertEqual(exit_code, 5)
        self.assertEqual(alive_during, [1, 1])
        self.assertEqual(heartbeat_threads(), [])

    def test_every_heartbeat_thread_is_explicitly_joined(self):
        def raising(argv, kwargs, index):
            raise subprocess.TimeoutExpired(argv, 1)

        def failing(argv, kwargs, index):
            return subprocess.CompletedProcess(argv, 5)

        for name, child, expected_starts in (("raises", raising, 1), ("nonzero", failing, 2)):
            with self.subTest(child=name):
                JoinRecordingThread.started_threads = []
                fake = FakeGo(self.go, self.tool_directory, child)
                with mock.patch.object(run_shard.sys, "platform", "win32"), mock.patch.object(
                    run_shard.shutil, "which", return_value=self.go
                ), mock.patch.object(run_shard.subprocess, "run", side_effect=fake), mock.patch.object(
                    run_shard.threading, "Thread", JoinRecordingThread
                ):
                    args = run_shard.parse_args(self.argv)
                    with redirect_stderr(Console()):
                        try:
                            run_shard.run(args, {"invocations": []}, heartbeat_interval=60.0)
                        except subprocess.TimeoutExpired:
                            pass
                started = JoinRecordingThread.started_threads
                self.assertEqual(len(started), expected_starts)
                for thread in started:
                    self.assertGreaterEqual(thread.join_calls, 1)
                    self.assertFalse(thread.is_alive())


    def test_heartbeat_stop_is_bounded_when_console_writer_is_blocked(self):
        stop = threading.Event()
        unblock = threading.Event()
        thread = threading.Thread(target=unblock.wait, daemon=True)
        thread.start()
        try:
            self.assertFalse(run_shard.stop_heartbeat(stop, thread, timeout=0.01))
            self.assertTrue(stop.is_set())
        finally:
            unblock.set()
            thread.join(timeout=1)
        self.assertFalse(thread.is_alive())


if __name__ == "__main__":
    unittest.main()
