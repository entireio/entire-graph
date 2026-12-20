"""Refuse timing until all production snapshot bytes match. Check timed runs too."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def inspect(path, profile="fast"):
    with path.open("rb") as f:
        header = json.loads(f.readline())
        size = f.seek(0, os.SEEK_END)
        window = min(size, 65536)
        while True:
            f.seek(size - window)
            lines = f.read().rstrip(b"\n").rsplit(b"\n", 1)
            if len(lines) == 2 or window == size:
                break
            window = min(size, 2 * window)
        summary = json.loads(lines[-1])
    if (header["profile"] != profile or not header["tree"]
            or summary.get("record_type") != "summary"
            or not summary["stats"]["symbols"] or not summary["stats"]["relations"]):
        raise ValueError(f"{path} lacks a complete nonempty {profile} snapshot stream")
    return dict(tree=header["tree"], stats=summary["stats"], bytes=size, sha256=digest(path))


def run(binary, repo, output, profile="fast"):
    command = [binary, repo] if profile == "fast" else [binary, "--profile", profile, repo]
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("GIT_", "ENTIRE_", "GOGC", "GOMEMLIMIT", "GOMAXPROCS", "GODEBUG"))}
    env.update(GIT_CONFIG_SYSTEM=os.devnull, GIT_CONFIG_GLOBAL=os.devnull,
               GIT_NO_LAZY_FETCH="1", GIT_NO_REPLACE_OBJECTS="1")
    load = os.getloadavg()[0]
    with output.open("wb") as stream:
        start = time.monotonic()
        with subprocess.Popen(command, stdout=stream, env=env) as child:
            _, status, usage = os.wait4(child.pid, 0)
            wall = time.monotonic() - start
            child.returncode = os.waitstatus_to_exitcode(status)
            if child.returncode:
                raise subprocess.CalledProcessError(child.returncode, child.args)
    divisor = 1048576 if sys.platform == "darwin" else 1024
    return dict(wall_s=round(wall, 3), cpu_s=round(usage.ru_utime + usage.ru_stime, 3),
                rss_mib=round(usage.ru_maxrss / divisor, 2), load1=round(load, 2))


def verify(reference, candidate, name):
    if subprocess.run(["cmp", "-s", reference, candidate]).returncode:
        with reference.open("rb") as a, candidate.open("rb") as b:
            n = 0
            while True:
                left, right = a.readline(), b.readline()
                n += 1
                if left != right or not left:
                    raise ValueError(f"{name} mismatch at record {n}: {left[:360]!r} vs {right[:360]!r}")


def compare(args):
    profile = getattr(args, "profile", "fast")
    if profile == "full" and args.rust is None:
        raise ValueError("the full profile requires standalone Rust")
    candidate = "rust" if args.rust is not None else "hybrid"
    machines = {"go": args.go.resolve(), candidate: getattr(args, candidate).resolve()}
    if machines["go"].samefile(machines[candidate]) or digest(machines["go"]) == digest(machines[candidate]):
        raise ValueError("the two executables are identical")
    report = {"profile": profile, "binaries": {k: digest(v) for k, v in machines.items()}, "parity": {}, "runs": []}
    args.work.mkdir(exist_ok=True, parents=True)
    # Keep one Go output per repository for byte comparisons. The scratch
    # output is truncated on each pass. Hashing and cmp are outside timing.
    with tempfile.TemporaryDirectory(dir=args.work) as tmp:
        tmp = Path(tmp)
        trial = tmp / "trial"
        refs = []
        for i, repo in enumerate(args.repos):
            name = repo.name
            if name in report["parity"]:
                raise ValueError("repository basenames must be unique")
            ref = tmp / str(i)
            print("Verifying", name, file=sys.stderr, flush=True)
            if args.references is None:
                run(machines["go"], repo, ref, profile)
            else:
                # Resume from untimed Go output. Timing always runs both
                # executables and independently checks their complete output.
                ref = args.references / (name + ".ndjson")
            run(machines[candidate], repo, trial, profile)
            verify(ref, trial, name)
            info = inspect(ref, profile)
            print("Matched", name, info, file=sys.stderr, flush=True)
            report["parity"][name] = info
            refs.append(ref)
        for pair in range(args.pairs):
            for i, (repo, ref) in enumerate(zip(args.repos, refs)):
                order = list(machines)
                if (i + pair) % 2:
                    order.reverse()
                for engine in order:
                    sample = run(machines[engine], repo, trial, profile)
                    verify(ref, trial, repo.name)
                    row = dict(repo=repo.name, engine=engine, pair=pair + 1, **sample)
                    print(row, file=sys.stderr, flush=True)
                    report["runs"].append(row)
    for engine, binary in machines.items():
        if digest(binary) != report["binaries"][engine]:
            raise ValueError(f"{engine} binary changed during comparison")
    return report


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--profile", choices=("fast", "full"), default="fast")
    cli.add_argument("--go", required=True, type=Path)
    alternative = cli.add_mutually_exclusive_group(required=True)
    alternative.add_argument("--hybrid", type=Path)
    alternative.add_argument("--rust", type=Path, help="standalone Rust executable")
    cli.add_argument("--references", type=Path,
                     help="reuse untimed Go streams named REPO_BASENAME.ndjson")
    cli.add_argument("--work", required=True, type=Path)
    cli.add_argument("--pairs", type=int, default=1)
    cli.add_argument("repos", nargs="+", type=Path)
    args = cli.parse_args()
    if args.pairs < 1 or sys.platform not in ("darwin", "linux"):
        cli.error("requires at least one pair on macOS or Linux")
    print(json.dumps(compare(args), indent=2))
