"""Exclusive, opt-in growth check for malformed regex recovery (Linux/macOS).

Run on an idle machine with the built companion. Each sample gets a new
process group so the limit includes its disposable parser. Never run against
a checkout or with uncontrolled source sizes.
"""
import argparse
import json
import os
from pathlib import Path
import signal
import statistics
import subprocess
import sys
import tempfile
import time


def sample(binary, suffix, line, count):
    language = "JavaScript" if suffix == "js" else "TypeScript"
    path = f"broken.{suffix}"
    source = b"function before() {}\n" + line * count + b"\nfunction after() {}\n"
    header = {"version": 2, "key": "test", "profile": "full", "workers": 1}
    file = {"id": f"file:{path}", "path": path, "language": language,
            "size": len(source), "skip": False, "cached": None}
    with tempfile.TemporaryFile() as request, tempfile.TemporaryFile() as output:
        for row in (header, file):
            request.write(json.dumps(row).encode() + b"\n")
        request.write(source + b"null\n")
        request.seek(0)
        peak = 0
        start = time.monotonic()
        proc = subprocess.Popen([binary, "--provider-v2"], stdin=request, stdout=output,
                                start_new_session=True)
        try:
            while True:
                pid, status, usage = os.wait4(proc.pid, os.WNOHANG)
                if pid:
                    proc.returncode = os.waitstatus_to_exitcode(status)
                    break
                table = subprocess.check_output(["ps", "-axo", "pgid=,rss="], text=True)
                rss = sum(int(rss) for group, rss in map(str.split, table.splitlines())
                          if group == str(proc.pid))
                peak = max(peak, rss)
                if peak > 384 * 1024 or time.monotonic() - start > 20:
                    raise RuntimeError("case exceeded 384 MiB or 20 seconds")
                time.sleep(0.02)
        finally:
            if proc.returncode is None:
                os.killpg(proc.pid, signal.SIGKILL)
                proc.wait()
        if proc.returncode:
            raise RuntimeError(f"companion exit {proc.returncode}")
        peak = max(peak, usage.ru_maxrss / (1024 if sys.platform == "darwin" else 1))
        if peak > 384 * 1024:
            raise RuntimeError("peak exceeded 384 MiB")
        output.seek(0)
        frames = [json.loads(row) for row in output]
        failures = frames[-1]["failures"]
        if [failure["code"] for failure in failures] != ["E_PARSE_ERROR"]:
            raise RuntimeError(f"expected one syntax diagnostic, got {failures}")
        names = {row["symbol"]["name"] for row in frames if "symbol" in row}
        if not {"before", "after"} <= names:
            raise RuntimeError("declarations lost during recovery")
        return usage.ru_utime + usage.ru_stime, peak


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("companion", type=Path)
    args = parser.parse_args()
    for suffix in ("ts", "tsx", "js"):
        for line in (b"x=/[;\n", b"x=/[;", b"x=/a[;", b"x=/\\d[;\n"):
            results = []
            for count in (2048, 8192):
                samples = [sample(args.companion.resolve(), suffix, line, count) for _ in range(3)]
                cpu, peak = map(statistics.median, zip(*samples))
                print(suffix, repr(line), count, f"{cpu:.4f} CPU seconds, {peak:.0f} KiB", flush=True)
                results.append((cpu, peak))
            # Four times the input, with 25% headroom for sampling noise.
            if any(large > 5 * small for small, large in zip(*results)):
                raise SystemExit(f"superlinear growth for {suffix} {line!r}")


if __name__ == "__main__":
    main()
