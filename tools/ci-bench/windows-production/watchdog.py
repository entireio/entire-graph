"""Watch one test2json launch: name a hung test, dump what ran, and stop it.

Go's own `-test.timeout` bounds a whole test binary, not one test, and on
Windows nothing outside the binary can make it print its goroutines. A shard
that hangs therefore used to sit silent until the job timeout cut it, and a
cut job keeps neither its log nor its evidence. This module reads the
test2json stream as it arrives, so it knows which tests are running and for
how long, and stops the launch itself, well before the job timeout, when:

- one test has run longer than the per-test timeout (time spent paused for
  `t.Parallel` does not count),
- no test is running and the stream has been silent that long (a hang in
  `TestMain`, in package setup, or a child process that keeps the output pipe
  open after the binary exits), or
- the shard's own budget is spent, so the dump lands before the job timeout.

When it fires it reports the overdue tests by name as a workflow error
annotation and dumps every running test with the tail of its output, before
it asks the system for the launch's process tree; then it prints that tree
and kills it. The whole stop sequence has one deadline (`stop_seconds`), so
a slow process listing cannot push the report or the kill past the job
timeout: the listing gets a short bound inside it, and when it fails or runs
out the whole launch tree is still killed, by the system's own tree kill
(`taskkill /T` on Windows, the launch's process group elsewhere), which needs
no listing. Everything the child wrote is
still stored byte for byte in the launch's own artifact file. On the console
it is printed only inside a dump, quoted, and with workflow commands
suspended.
"""

from __future__ import annotations

import collections
import json
import os
import re
import secrets
import signal
import subprocess
import sys
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Callable, TextIO


DURATION = re.compile(r"([1-9][0-9]*)(s|m)")
TAIL_LINES = 40
POLL_SECONDS = 0.5
# The stop sequence's total deadline when the caller does not derive one.
STOP_SECONDS = 60.0
# The process listing's share of the stop sequence: normally a second or two.
LISTING_SECONDS = 15.0
# How long the killed launch's reader gets to reach the end of the pipe. A
# process outside the killed tree that holds the pipe never lets it, so
# waiting longer only spends the stop deadline.
READER_JOIN_SECONDS = 5.0
# Reported for every launch the watchdog stopped, whatever code the killed
# process left, so a stopped launch reads the same on every platform and can
# never read as a pass.
WATCHDOG_EXIT = 124
TERMINAL_ACTIONS = {"pass", "fail", "skip"}


def parse_duration(text: str) -> float:
    """Seconds in a `<n>s` or `<n>m` duration."""
    match = DURATION.fullmatch(text) if isinstance(text, str) else None
    if match is None:
        raise ValueError(f"invalid duration {text!r}: expected <n>s or <n>m")
    return float(int(match.group(1)) * (60 if match.group(2) == "m" else 1))


def quoted(text: str) -> str:
    """One printable ASCII line, whatever the child wrote."""
    return json.dumps(text, ensure_ascii=True)


def annotation_escape(text: str) -> str:
    return text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")


@dataclass
class RunningTest:
    started_order: int
    active: float = 0.0
    resumed_at: float | None = None
    tail: collections.deque = field(default_factory=lambda: collections.deque(maxlen=TAIL_LINES))

    def seconds(self, now: float) -> float:
        # The reader thread stamps events with its own clock reads, so a stamp
        # can be a moment later than the watcher's `now`.
        return self.active + (max(0.0, now - self.resumed_at) if self.resumed_at is not None else 0.0)


class Tracker:
    """Which tests a test2json stream says are running, from the events alone."""

    def __init__(self, now: float):
        self.lock = threading.Lock()
        self.running: dict[str, RunningTest] = {}
        self.package_tail: collections.deque = collections.deque(maxlen=TAIL_LINES)
        self.last_event = now
        self.events = 0
        self.order = 0

    def feed(self, line: bytes, now: float) -> None:
        with self.lock:
            self.last_event = now
            try:
                event = json.loads(line)
            except ValueError:
                event = None
            if not isinstance(event, dict):
                self.package_tail.append(line.decode("utf-8", "replace").rstrip("\r\n"))
                return
            self.events += 1
            action = event.get("Action")
            test = event.get("Test")
            if not isinstance(test, str) or not test:
                if action == "output" and isinstance(event.get("Output"), str):
                    self.package_tail.append(event["Output"].rstrip("\r\n"))
                return
            state = self.running.get(test)
            if action == "run":
                self.order += 1
                self.running[test] = RunningTest(self.order, resumed_at=now)
            elif action == "pause" and state is not None and state.resumed_at is not None:
                state.active += now - state.resumed_at
                state.resumed_at = None
            elif action == "cont" and state is not None and state.resumed_at is None:
                state.resumed_at = now
            elif action in TERMINAL_ACTIONS:
                self.running.pop(test, None)
            elif action == "output" and state is not None and isinstance(event.get("Output"), str):
                state.tail.append(event["Output"].rstrip("\r\n"))

    def snapshot(self, now: float) -> list[dict[str, Any]]:
        """Running tests, longest-running first."""
        with self.lock:
            rows = [
                {
                    "test": name,
                    "seconds": round(state.seconds(now), 3),
                    "paused": state.resumed_at is None,
                    "outputTail": list(state.tail),
                    "_order": state.started_order,
                }
                for name, state in self.running.items()
            ]
        rows.sort(key=lambda row: (-row["seconds"], row["_order"]))
        for row in rows:
            del row["_order"]
        return rows

    def idle_seconds(self, now: float) -> float:
        with self.lock:
            return max(0.0, now - self.last_event)


@dataclass
class Trigger:
    reason: str
    tests: list[str]
    detail: str


def check(
    tracker: Tracker,
    now: float,
    test_timeout: float | None,
    deadline: float | None,
) -> Trigger | None:
    snapshot = tracker.snapshot(now)
    if test_timeout is not None:
        overdue = [row for row in snapshot if not row["paused"] and row["seconds"] > test_timeout]
        if overdue:
            # A hung subtest also holds its parents: name the deepest test first.
            overdue.sort(key=lambda row: (-row["test"].count("/"), -row["seconds"]))
            return Trigger(
                "test-timeout",
                [row["test"] for row in overdue],
                f"ran over the {test_timeout:g}s per-test timeout",
            )
        idle = tracker.idle_seconds(now)
        if not any(not row["paused"] for row in snapshot) and idle > test_timeout:
            return Trigger(
                "silent-outside-tests",
                [],
                f"no test was running and the launch wrote no test event for {idle:.0f}s",
            )
    if deadline is not None and now >= deadline:
        return Trigger(
            "shard-budget",
            [row["test"] for row in snapshot],
            "the shard budget is spent",
        )
    return None


def bounded_output(argv: list[str], timeout: float) -> bytes:
    """A command's stdout, or TimeoutExpired once `timeout` seconds have passed.

    Unlike subprocess.run, nothing here waits without a bound after the
    timeout: the command is killed and its pipe is abandoned if a process it
    started still holds it.
    """
    process = subprocess.Popen(argv, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        output, _ = process.communicate(timeout=max(0.0, timeout))
    except subprocess.TimeoutExpired:
        process.kill()
        try:
            process.communicate(timeout=1.0)
        except subprocess.TimeoutExpired:
            pass
        raise
    return output


def list_processes(timeout: float = LISTING_SECONDS) -> list[dict[str, Any]]:
    """Every process on the machine: pid, parent pid, name and command line."""
    if sys.platform == "win32":
        script = (
            "Get-CimInstance Win32_Process | "
            "Select-Object ProcessId,ParentProcessId,Name,CommandLine | "
            "ConvertTo-Json -Compress"
        )
        output = bounded_output(["powershell", "-NoProfile", "-NonInteractive", "-Command", script], timeout)
        value = json.loads(output.decode("utf-8", "replace") or "[]")
        if isinstance(value, dict):
            value = [value]
        return [
            {
                "pid": int(item.get("ProcessId") or 0),
                "ppid": int(item.get("ParentProcessId") or 0),
                "name": str(item.get("Name") or ""),
                "command": str(item.get("CommandLine") or ""),
            }
            for item in value
            if isinstance(item, dict)
        ]
    output = bounded_output(["ps", "-A", "-o", "pid=", "-o", "ppid=", "-o", "args="], timeout)
    rows = []
    for line in output.decode("utf-8", "replace").splitlines():
        parts = line.split(None, 2)
        if len(parts) >= 2 and parts[0].isdigit() and parts[1].isdigit():
            command = parts[2] if len(parts) > 2 else ""
            rows.append(
                {
                    "pid": int(parts[0]),
                    "ppid": int(parts[1]),
                    "name": os.path.basename(command.split(" ", 1)[0]),
                    "command": command,
                }
            )
    return rows


def descendants(processes: list[dict[str, Any]], root: int) -> list[dict[str, Any]]:
    """The root and everything below it, parents before children."""
    children: dict[int, list[dict[str, Any]]] = collections.defaultdict(list)
    by_pid = {}
    for process in processes:
        by_pid[process["pid"]] = process
        if process["pid"] != process["ppid"]:
            children[process["ppid"]].append(process)
    result = []
    queue = collections.deque([by_pid.get(root, {"pid": root, "ppid": 0, "name": "", "command": ""})])
    seen = set()
    while queue:
        process = queue.popleft()
        if process["pid"] in seen:
            continue
        seen.add(process["pid"])
        result.append(process)
        queue.extend(sorted(children.get(process["pid"], []), key=lambda item: item["pid"]))
    return result


def kill_launch_tree(process: subprocess.Popen, timeout: float) -> str | None:
    """Kill the launch and every process the system still counts below it.

    This needs no process listing, so a listing that fails or runs out of time
    cannot leave the hung test binary running behind its launcher. On Windows
    `taskkill /T` walks the tree from the launch, which must still be alive
    (a dead launch has no tree to walk, and its children are reached through
    the listing); elsewhere the launch leads its own process group. Returns
    the error that stopped the kill, if any.
    """
    if sys.platform == "win32":
        if process.poll() is not None:
            return None
        if timeout <= 0:
            return "no time left in the stop deadline"
        try:
            bounded_output(["taskkill", "/F", "/T", "/PID", str(process.pid)], timeout)
        except Exception as error:
            return type(error).__name__
        return None
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except OSError as error:
        # The group is already empty.
        return None if isinstance(error, ProcessLookupError) else type(error).__name__
    return None


def kill_tree(tree: list[dict[str, Any]], process: subprocess.Popen) -> None:
    """Kill children before parents, then the launch itself."""
    # On Windows os.kill with SIGTERM is TerminateProcess, which cannot be ignored.
    kill_signal = signal.SIGTERM if sys.platform == "win32" else signal.SIGKILL
    for item in reversed(tree):
        if item["pid"] in (0, os.getpid()):
            continue
        try:
            os.kill(item["pid"], kill_signal)
        except OSError:
            pass
    try:
        process.kill()
    except OSError:
        pass


@dataclass
class Result:
    returncode: int
    fired: Trigger | None
    report: dict[str, Any] | None
    reader_detached: bool


class Evidence:
    """The launch's stdout file, written by the reader thread until `close`.

    After a stop, a process outside the killed tree can still hold the output
    pipe. The reader thread then keeps draining it, so that process never
    blocks on a full pipe, but drops what it reads: the file belongs to the
    launch, and the caller reads and copies it as soon as `run` returns.
    """

    def __init__(self, file: Any):
        self.file = file
        self.lock = threading.Lock()
        self.open = True
        self.dropped_bytes = 0

    def write(self, line: bytes) -> None:
        with self.lock:
            if self.open:
                self.file.write(line)
            else:
                self.dropped_bytes += len(line)

    def close(self) -> None:
        with self.lock:
            self.open = False
            self.file.close()


def run(
    argv: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    stdout_path: Path,
    stderr_path: Path,
    label: str,
    detail: str,
    started: float,
    test_timeout: float | None,
    deadline: float | None,
    heartbeat_interval: float,
    stop_seconds: float = STOP_SECONDS,
    console: TextIO | None = None,
    clock: Callable[[], float] = time.monotonic,
    poll: float = POLL_SECONDS,
    processes: Callable[[float], list[dict[str, Any]]] = list_processes,
) -> Result:
    """Launch argv with its stdout watched, and stop it if a limit is crossed.

    A stop that fires at `t` ends by `min(t, deadline) + stop_seconds`: the
    report, the process listing, the kill and the waits for the launch and
    its reader all share that one deadline, and no stop, however late, ends
    after `deadline + stop_seconds`.
    """
    console = console if console is not None else sys.stderr
    tracker = Tracker(clock())
    with stderr_path.open("wb") as stderr:
        evidence = Evidence(stdout_path.open("wb"))
        try:
            return watch(
                argv, cwd, env, stderr, evidence, label, detail, started, test_timeout,
                deadline, heartbeat_interval, stop_seconds, console, clock, poll, processes, tracker,
            )
        finally:
            # A detached reader keeps draining the pipe for whoever still holds
            # it and drops those bytes (see Evidence).
            evidence.close()


def watch(
    argv: list[str],
    cwd: Path,
    env: dict[str, str],
    stderr: Any,
    evidence: Evidence,
    label: str,
    detail: str,
    started: float,
    test_timeout: float | None,
    deadline: float | None,
    heartbeat_interval: float,
    stop_seconds: float,
    console: TextIO,
    clock: Callable[[], float],
    poll: float,
    processes: Callable[[float], list[dict[str, Any]]],
    tracker: Tracker,
) -> Result:
    """The body of `run`, which owns the files."""
    # Its own process group outside Windows, so the whole launch can be killed
    # without a process listing (see kill_launch_tree).
    process = subprocess.Popen(
        argv, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=stderr,
        start_new_session=sys.platform != "win32",
    )
    assert process.stdout is not None
    pipe = process.stdout

    def read() -> None:
        # The reader owns the pipe and closes it at the end, even when that
        # comes after `run` returned (a detached reader).
        try:
            for line in iter(pipe.readline, b""):
                evidence.write(line)
                tracker.feed(line, clock())
        finally:
            pipe.close()

    reader = threading.Thread(target=read, name="run-shard-watchdog-reader", daemon=True)
    fired: Trigger | None = None
    report: dict[str, Any] | None = None
    stop_end: float | None = None
    try:
        reader.start()
        next_beat = started + heartbeat_interval
        while reader.is_alive() or process.poll() is None:
            reader.join(poll)
            now = clock()
            if now >= next_beat:
                running = [row for row in tracker.snapshot(now) if not row["paused"]]
                longest = (
                    f" longest={quoted(running[0]['test'])} {running[0]['seconds']:.0f}s"
                    if running
                    else ""
                )
                print(
                    f"{label} heartbeat {detail} elapsed={now - started:.1f}s "
                    f"running={len(running)}{longest}",
                    file=console,
                    flush=True,
                )
                next_beat = now + heartbeat_interval
            if not reader.is_alive() and process.poll() is not None:
                break
            fired = check(tracker, now, test_timeout, deadline)
            if fired is not None:
                stop_end = (now if deadline is None else min(now, deadline)) + stop_seconds
                report = {
                    "reason": fired.reason,
                    "detail": fired.detail,
                    "tests": fired.tests,
                    "testTimeoutSeconds": test_timeout,
                    "stopSeconds": stop_seconds,
                    "elapsedSeconds": round(now - started, 3),
                    "secondsSinceLastEvent": round(tracker.idle_seconds(now), 3),
                    "testEvents": tracker.events,
                    "running": tracker.snapshot(now),
                    "packageOutputTail": list(tracker.package_tail),
                    "processes": [],
                    "processListingError": None,
                    "treeKillError": None,
                }
                # What is known goes out first: the listing below may be slow.
                print_report(console, label, detail, report)
                listing_seconds = min(LISTING_SECONDS, (stop_end - clock()) / 2)
                listing: list[dict[str, Any]] = []
                if listing_seconds <= 0:
                    report["processListingError"] = "no time left in the stop deadline"
                else:
                    try:
                        listing = processes(listing_seconds)
                    except Exception as error:  # the dump must not hide the hang
                        report["processListingError"] = type(error).__name__
                tree = descendants(listing, process.pid)
                report["processes"] = tree
                print_processes(console, label, report)
                # The system's tree kill first, while the launch it walks from
                # is alive; then whatever the listing found below it.
                report["treeKillError"] = kill_launch_tree(process, stop_end - clock())
                kill_tree(tree, process)
                break
    except BaseException:
        # The watch itself failed: never leave the launch running behind it.
        try:
            tree = descendants(processes(LISTING_SECONDS), process.pid)
        except Exception:
            tree = []
        kill_launch_tree(process, LISTING_SECONDS)
        kill_tree(tree, process)
        try:
            process.wait(timeout=READER_JOIN_SECONDS)
        except subprocess.TimeoutExpired:
            pass
        raise
    if stop_end is not None:
        try:
            process.wait(timeout=max(0.0, stop_end - clock()))
        except subprocess.TimeoutExpired:
            pass
        reader.join(max(0.0, min(READER_JOIN_SECONDS, stop_end - clock())))
    else:
        # The launch exited and its reader saw end of file.
        reader.join()
    detached = reader.is_alive()
    returncode = process.poll()
    if returncode is None:
        returncode = WATCHDOG_EXIT
    # A stopped launch always reports the watchdog's own code: the code a
    # killed process leaves depends on the platform and on timing (15 or 1 on
    # Windows, -9 elsewhere, or none yet), and a stop must never read as a pass.
    if fired is not None:
        returncode = WATCHDOG_EXIT
    return Result(returncode, fired, report, detached)


def print_suspended(console: TextIO, lines: list[str]) -> None:
    """Print lines with workflow commands suspended, so child output stays text."""
    token = secrets.token_hex(16)
    print("\n".join([f"::stop-commands::{token}", *lines, f"::{token}::"]), file=console, flush=True)


def print_report(console: TextIO, label: str, detail: str, report: dict[str, Any]) -> None:
    tests = report["tests"]
    if report["reason"] == "test-timeout":
        subject = "test " + ", ".join(quoted(test) for test in tests)
    elif tests:
        subject = "running test " + ", ".join(quoted(test) for test in tests)
    else:
        subject = "no running test"
    message = f"{label} {detail}: {subject}: {report['detail']}; stopped after {report['elapsedSeconds']:.0f}s"
    print(f"::error title=Per-test timeout::{annotation_escape(message)}", file=console, flush=True)
    lines = [
        f"{label} watchdog reason={report['reason']} elapsed={report['elapsedSeconds']:.1f}s "
        f"since-last-event={report['secondsSinceLastEvent']:.1f}s test-events={report['testEvents']}"
    ]
    for row in report["running"]:
        state = " paused" if row["paused"] else ""
        lines.append(f"{label} watchdog running {quoted(row['test'])} {row['seconds']:.1f}s{state}")
        for text in row["outputTail"]:
            lines.append(f"{label} watchdog   | {quoted(text)}")
    if report["packageOutputTail"]:
        lines.append(f"{label} watchdog output outside tests:")
        for text in report["packageOutputTail"]:
            lines.append(f"{label} watchdog   | {quoted(text)}")
    print_suspended(console, lines)


def print_processes(console: TextIO, label: str, report: dict[str, Any]) -> None:
    lines = []
    if report["processListingError"]:
        lines.append(f"{label} watchdog process listing failed: {report['processListingError']}")
        lines.append(f"{label} watchdog the launch tree is killed without the listing")
    for process in report["processes"]:
        lines.append(
            f"{label} watchdog process pid={process['pid']} ppid={process['ppid']} "
            f"name={quoted(process['name'])} command={quoted(process['command'])}"
        )
    print_suspended(console, lines)
