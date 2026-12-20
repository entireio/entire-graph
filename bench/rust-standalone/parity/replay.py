"""Reproject admitted source into clean Git trees and compare real committed-tree snapshots."""
import argparse
import base64
import collections
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import hashlib
import itertools
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import zlib

ENV = {k:v for k,v in os.environ.items() if not k.startswith(("GIT_", "ENTIRE_", "GRAPH_"))}
ENV.update(GIT_CONFIG_SYSTEM=os.devnull,GIT_CONFIG_GLOBAL=os.devnull,GIT_NO_REPLACE_OBJECTS="1",GIT_NO_LAZY_FETCH="1")

def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()

def materialize(repo, files):
    """Build fresh loose Git objects. Never check out a fixture, use its Git
    config, or use a fixture path as a filesystem path."""
    git = repo / ".git"
    head = git / "refs/heads/main"
    if head.exists():
        return
    head.parent.mkdir(parents=True, exist_ok=True)
    (git / "HEAD").write_text("ref: refs/heads/main\n")
    (git / "config").write_text("[core]\n\trepositoryformatversion = 0\n\tbare = false\n")

    def obj(kind, raw):
        data = kind + b" " + str(len(raw)).encode() + b"\0" + raw
        oid = hashlib.sha1(data).hexdigest()
        file = git / "objects" / oid[:2] / oid[2:]
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_bytes(zlib.compress(data, 1))
        return bytes.fromhex(oid)

    def tree(root):
        entries = []
        for name, value in root.items():
            directory = isinstance(value, dict)
            mode = b"40000 " if directory else b"100644 "
            oid = tree(value) if directory else obj(b"blob", value)
            entries.append((name + (b"/" if directory else b""), mode + name + b"\0" + oid))
        return obj(b"tree", b"".join(v for _, v in sorted(entries)))

    root = {}
    for path, data in files.items():
        parts = path.split("/")
        if any(s.lower() in ("", ".", "..", ".git") or "\0" in s or "\ufffd" in s for s in parts):
            raise ValueError(f"unrepresentable source path {path!r}")
        node = root
        for part in parts[:-1]:
            node = node.setdefault(part.encode(), {})
            if not isinstance(node, dict):
                raise ValueError(f"conflicting paths at {path!r}")
        if parts[-1].encode() in node:
            raise ValueError(f"conflicting paths at {path!r}")
        node[parts[-1].encode()] = base64.b64decode(data, validate=True)
    identity = b"fixture <fixture@example.invalid> 1700000000 +0000\n"
    commit = obj(b"commit", b"tree " + tree(root).hex().encode() + b"\nauthor " + identity +
                 b"committer " + identity + b"\nfixture\n")
    head.write_text(commit.hex() + "\n")

def matches_repo(stream, repo):
    # A fixture directory may be copied or linked into another replay.
    # repo_root is part of the bytes being compared, even for the same tree.
    try:
        with stream.open("rb") as src:
            header = json.loads(src.readline())
    except (OSError, ValueError):
        return False
    return isinstance(header, dict) and header.get("repo_root") == str(repo)

def execute(case, name, binary, sha, timeout, *, refresh=False, profile="fast"):
    if profile != "fast":
        sha = f"{profile}:{sha}"
    repo = (case / "repo").resolve()
    stream = case / (name + ".ndjson")
    stamp = case / (name + ".sha256")
    if not refresh and stamp.exists() and stamp.read_text() == sha and matches_repo(stream, repo):
        return stream
    with stream.with_suffix(".tmp").open("wb") as out:
        command = [binary, repo] if profile == "fast" else [binary, "--profile", profile, repo]
        p = subprocess.run(command, stdout=out, stderr=subprocess.PIPE,
                           env=ENV, timeout=timeout)
    if p.returncode:
        raise RuntimeError(f"{name} exited {p.returncode}: {p.stderr[:320]!r}")
    stream.with_suffix(".tmp").replace(stream)
    # Replace a linked stamp instead of mutating another replay's cache.
    stamp_tmp = stamp.with_suffix(".sha256.tmp")
    stamp_tmp.write_text(sha)
    stamp_tmp.replace(stamp)
    return stream

def compare(case, args, *, refresh=False):
    streams = [execute(case, key, path, sha, args.timeout, refresh=refresh, profile=getattr(args, "profile", "fast"))
               for key, path, sha in args.engines]
    return compare_streams(streams, profile=getattr(args, "profile", "fast"))

def compare_streams(streams, *, profile=None):
    with streams[0].open("rb") as a, streams[1].open("rb") as b:
        last = None
        for i, (go, rust) in enumerate(itertools.zip_longest(a, b), 1):
            if go != rust:
                return dict(status="different", line=i, go=(go or b"")[:240].decode(errors="replace"),
                            rust=(rust or b"")[:240].decode(errors="replace"))
            if i == 1 and profile is not None and json.loads(go).get("profile") != profile:
                raise ValueError(f"expected a {profile} snapshot header")
            last = go
        if not last or json.loads(last).get("record_type") != "summary":
            raise ValueError("no summary")
        return dict(status="equal", files=json.loads(last)["stats"]["files"])

def timeouts(streams):
    timed_out = []
    for path in streams:
        if not path.exists():
            continue
        # The final NDJSON record is the summary. Skip preceding records
        # without materializing the full graph, including for large fixtures.
        with path.open("rb") as stream:
            size = stream.seek(0, os.SEEK_END)
            width = 8192
            while True:
                offset = max(size - width, 0)
                stream.seek(offset)
                data = stream.read().rstrip(b"\n")
                if not offset or b"\n" in data:
                    break
                width *= 2
        summary = json.loads(data.rsplit(b"\n", 1)[-1])
        if summary.get("record_type") != "summary":
            raise ValueError(f"{path}: missing summary")
        if any(d.get("code") == "E_PARSE_TIMEOUT" for d in summary.get("partial_failures", [])):
            timed_out.append(path.stem)
    return timed_out

def replay(case, files, args):
    audit = {}
    try:
        materialize(case / "repo", files)
        if not args.recheck_timeouts:
            return compare(case, args)
        streams = [case / (name + ".ndjson") for name, _, _ in args.engines]
        timed_out = timeouts(streams)
        if not timed_out:
            result = compare(case, args)
            timed_out = timeouts(streams)
            if not timed_out:
                return result
        # Preserve evidence before either cached stream is replaced. Retry
        # exactly once and compare the entire new pair with no normalization.
        archive = Path(tempfile.mkdtemp(prefix="timeout-", dir=case))
        for stream in streams:
            for path in [stream, stream.with_suffix(".sha256")]:
                if path.exists():
                    shutil.copyfile(path, archive / path.name)
        prior = (compare_streams(streams) if all(p.exists() for p in streams)
                 else dict(status="incomplete"))
        retry = dict(archive=archive.name, prior=prior, timed_out=timed_out)
        (archive / "comparison.json").write_text(json.dumps(retry, indent=2) + "\n")
        audit["timeout_retry"] = retry
        result = compare(case, args, refresh=True)
        retry["still_timed_out"] = timeouts(streams)
        return dict(**result, **audit)
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as error:
        return dict(status="error", detail=str(error), **audit)

def consume(args, seen, results, pool):
    # Bound queued inputs while letting the pool make progress when one
    # pathological fixture takes much longer than its neighbors. The log
    # uses capture IDs, independent of completion order.
    waiting = collections.defaultdict(list)

    def completed():
        done, _ = wait(waiting, return_when=FIRST_COMPLETED)
        for future in done:
            result = future.result()
            for row in waiting.pop(future):
                row.update(result)
                yield row

    for fixture in sorted((args.work / "fixtures").glob("*.json")):
        if fixture in seen:
            continue
        try:
            row = json.loads(fixture.read_bytes())
        except json.JSONDecodeError:
            if args.follow:
                continue
            raise
        seen.add(fixture)
        files = row.pop("Files")
        row.update(capture=fixture.stem, inputs=len(files), replay_profile=getattr(args, "profile", "fast"))
        if not files:
            row.update(status="no-source")
            yield row
            continue
        key = hashlib.sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()
        row["key"] = key
        if key not in results:
            case = args.work / "cases" / key
            results[key] = pool.submit(replay, case, files, args)
        waiting[results[key]].append(row)
        if len(waiting) >= args.jobs * 2:
            yield from completed()
    while waiting:
        yield from completed()

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("work", type=Path)
    parser.add_argument("--profile", choices=("fast", "full"), default="fast")
    parser.add_argument("--go", required=True, type=Path)
    parser.add_argument("--rust", required=True, type=Path)
    parser.add_argument("--follow", action="store_true", help="watch for more fixtures until WORK/done exists")
    parser.add_argument("--timeout", type=int, default=120)
    parser.add_argument("--recheck-timeouts", action="store_true",
                        help="archive E_PARSE_TIMEOUT results and rerun both engines once")
    parser.add_argument("--jobs", type=int, default=1, help="concurrent tree comparisons (default 1)")
    args = parser.parse_args()
    if args.jobs < 1:
        parser.error("--jobs must be positive")
    args.work = args.work.resolve()
    args.engines = [(key, path.resolve(), digest(path)) for key,path in [("go",args.go),("rust",args.rust)]]
    if args.engines[0][2] == args.engines[1][2]:
        parser.error("identical binaries")
    seen, results = set(), {}
    with ThreadPoolExecutor(max_workers=args.jobs) as pool, (args.work / "replay.jsonl").open("w") as log:
        while True:
            last = not args.follow or (args.work / "done").exists()
            for row in consume(args, seen, results, pool):
                print(json.dumps(row), file=log, flush=True)
            if last:
                break
            time.sleep(2)
    if any(digest(path)!=sha for _,path,sha in args.engines):
        raise SystemExit("binary changed during replay, rerun with a stable binary")
    if len(seen)!=len(list((args.work / "fixtures").glob("*.json"))):
        raise SystemExit("incomplete fixture capture")
    counts = collections.Counter(future.result()["status"] for future in results.values())
    retried = [r.result() for r in results.values() if "timeout_retry" in r.result()]
    if retried:
        print("Timeout retries:", dict(collections.Counter(r["status"] for r in retried)))
    print(len(seen), "captures,", len(results), "unique nonempty trees,", dict(counts))
    if not results or counts["equal"]!=len(results):
        raise SystemExit(1)

if __name__=="__main__":
    main()
