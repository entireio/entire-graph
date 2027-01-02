"""Historical selector harness. Only the pre-switch checkout can run it.

Compare full snapshots of the frozen private repository cohort.

Use Python 3.11+ on macOS. Keep all output under a private directory.
The manifest is local and contains repository paths. The source checkouts,
their configuration and their current refs are never changed.

python3 tools/phase1/repos.py --pins PINS.json --bin-dir BUILD --out PRIVATE
python3 tools/phase1/repos_report.py PRIVATE > PRIVATE/results.jsonl

For the final pass use --mode final. Index every pin before reading any
snapshots. Each lane runs both selectors consecutively for a given pin,
alternating their order by ID. The second wave replays both cached trees
and checks them against uncached builds. The report writes medians.json.
Peak RSS is the larger of the two index process high-water marks reported
by macOS time -l.

Each pin has an id with a three-digit prefix, path, objects (absolute Git
objects directory), commit, tree, and edit containing path, mode, original_blob,
base_blob (edited), tree and commit. Only the historical edits are accepted.
The public report uses the numeric prefixes. Raw output stays private.
"""

import argparse
import hashlib
import json
import os
import re
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def save(path, data):
    tmp = path.with_suffix(".tmp")
    tmp.write_text(json.dumps(data, indent=2) + "\n")
    tmp.replace(path)


def environment(root, companion, route):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "ENTIRE_"))}
    env.update(
        GIT_CONFIG_NOSYSTEM="1",
        GIT_CONFIG_GLOBAL=os.devnull,
        GIT_ALLOW_PROTOCOL="",
        GIT_TERMINAL_PROMPT="0",
        GIT_NO_LAZY_FETCH="1",
        GIT_NO_REPLACE_OBJECTS="1",
        GIT_ATTR_NOSYSTEM="1",
        ENTIRE_GRAPH_ENGINE="rust",
        ENTIRE_GRAPH_NEXT=route,
        ENTIRE_GRAPH_RUST_BINARY=str(companion),
        ENTIRE_PLUGIN_DATA_DIR=str(root / ("data-" + route)),
    )
    return env


def prepare(pin, repo, env):
    """Use an alternate for reads and write all synthetic objects locally."""

    def git(*args, data=b""):
        return subprocess.run(
            ["git", *args],
            input=data,
            capture_output=True,
            check=True,
            cwd=repo,
            env=env,
        ).stdout

    def oid(*args, **kwargs):
        return git(*args, **kwargs).decode().strip()

    fmt = "sha1" if len(pin["commit"]) == 40 else "sha256"
    repo.mkdir()
    git("init", "-q", "--template=", "--object-format=" + fmt)
    objects = pin["objects"]
    require(
        Path(objects).is_absolute() and "\n" not in objects, "invalid objects directory"
    )
    (repo / ".git/objects/info/alternates").write_text(objects + "\n")
    edit = pin["edit"]
    path = edit["path"]
    require(oid("rev-parse", pin["commit"] + "^{tree}") == pin["tree"], "wrong tree")
    require(
        oid("rev-parse", pin["tree"] + ":" + path) == edit["original_blob"],
        "wrong input blob",
    )
    old = git("cat-file", "blob", edit["original_blob"])
    new = old + (b"\r\n" if old.endswith(b"\r\n") else b"\n")
    if oid("hash-object", "--stdin", data=new) != edit["base_blob"]:
        new += (
            b"func localReplaySentinel() int { return 913 }\n"
            if path.endswith(".go")
            else b"## Local replay sentinel\n"
        )
    require(
        oid("hash-object", "-w", "--stdin", data=new) == edit["base_blob"], "wrong edit"
    )
    git("read-tree", pin["tree"])
    git("update-index", "--cacheinfo", edit["mode"], edit["base_blob"], path)
    require(oid("write-tree") == edit["tree"], "wrong edited tree")
    changed = git("diff-tree", "--name-only", "-r", "-z", pin["tree"], edit["tree"])
    require(changed == os.fsencode(path) + b"\0", "expected one modified file")
    author = "Private edit <offline@example.invalid> 1700000000 +0000"
    for msg in ("Local newline", "Local additional declaration"):
        raw = (
            f"tree {edit['tree']}\nparent {pin['commit']}\nauthor {author}\n"
            f"committer {author}\n\n{msg}\n"
        )
        if (
            oid("hash-object", "-w", "-t", "commit", "--stdin", data=raw.encode())
            == edit["commit"]
        ):
            return {
                stage: hashlib.sha256(data).hexdigest()
                for stage, data in (("base", old), ("edit", new))
            }
    raise ValueError("wrong synthetic commit")


def execute(args, repo, env, out):
    """Measure the index command independently from any output processing."""
    timing = out.with_suffix(".time")
    with out.open("wb") as stdout, out.with_suffix(".stderr").open("wb") as stderr:
        load = os.getloadavg()
        start_ns = time.time_ns()
        start = time.monotonic()
        result = subprocess.run(
            ["/usr/bin/time", "-l", "-o", timing, *args],
            cwd=repo,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=stdout,
            stderr=stderr,
        )
        wall = time.monotonic() - start
    match = re.search(r"(\d+)\s+maximum resident set size", timing.read_text())
    return dict(
        code=result.returncode,
        wall_s=wall,
        rss=int(match[1]) if match else None,
        started_ns=start_ns,
        load_average=load,
    )


def snapshot(path, edit_path, blob, target):
    """Hash ordered bytes including diagnostics and verify the edit was indexed."""
    sha = hashlib.sha256()
    files = []
    with path.open("rb") as stream:
        header = json.loads(stream.readline())
        stream.seek(0)
        for n, line in enumerate(stream, 1):
            sha.update(line)
            if line.startswith(b'{"record_type":"file",'):
                record = json.loads(line)
                if record["path"] == edit_path:
                    files.append(record["blob"])
    require(files == [blob], "edit is not visible in snapshot")
    require(
        all(header[k] == target[k] for k in ("commit", "tree")),
        "wrong snapshot revision",
    )
    summary = json.loads(line)
    require(summary["record_type"] == "summary", "missing terminal summary")
    return dict(rows=n, sha256=sha.hexdigest(), languages=summary["languages"])


def require_historical_checkout():
    require((Path(__file__).resolve().parents[2] / "internal/sem/next.go").exists(),
            "Retired selector harness. Use compare.py with an independent reference.")


def run(pin, options, builds, root, retained=None):
    require_historical_checkout()
    label = pin["id"][:3]
    dest = options.out / label
    info = dest / "result.json"
    scratch = root / label
    repo = scratch / Path(pin["path"]).name
    engine = options.bin_dir / "standalone-graph"
    if retained is None:
        dest.mkdir()
        scratch.mkdir()
        routes = ["off", "all"]
        if options.mode == "final" and int(label) % 2 == 0:
            routes.reverse()
        result = dict(
            id=label,
            builds=builds,
            mode=options.mode,
            status="running",
            routes=routes,
            workers=4,
            jobs=options.jobs,
            runs={},
        )
        save(info, result)
        print("START", label, flush=True)
        blobs = prepare(pin, repo, environment(scratch, engine, "off"))
        actions = ["index"] if options.mode == "final" else ["fresh", "index", "replay"]
    else:
        result, blobs = retained
        routes = result["routes"]
        actions = ["replay", "fresh"]
    runs = result["runs"]
    for route in routes:
        env = environment(scratch, engine, route)
        for stage, target in (("base", pin), ("edit", pin["edit"])):
            (repo / ".git/HEAD").write_text(target["commit"] + "\n")
            for action in actions:
                index = action == "index"
                name = f"{route}-{stage}-{action}"
                path = dest / (name + (".json" if index else ".ndjson"))
                cmd = [
                    options.bin_dir / "entire-graph",
                    "index" if index else "snapshot",
                    "--repo",
                    repo,
                    "--profile",
                    "full",
                    "--workers",
                    str(result["workers"]),
                    "--cache-dir",
                    scratch / ("cache-" + route),
                ]
                if index:
                    cmd += ["--head", "--format", "json"]
                else:
                    cmd += [
                        "--format",
                        "ndjson",
                        "--no-cache" if action == "fresh" else "--progress",
                    ]
                data = runs[name] = execute(cmd, repo, env, path)
                save(info, result)
                if data["code"]:
                    # Preserve both exits and raw outputs. Do not count failed runs as matches.
                    continue
                if index:
                    idx = json.loads(path.read_bytes())
                    require(
                        all(idx[k] == target[k] for k in ("commit", "tree")),
                        "wrong index revision",
                    )
                    require(not idx["index_cache_hit"], "unexpected existing tree")
                    data["files_reused"] = idx.get("files_reused", 0)
                    if stage == "base":
                        require(not data["files_reused"], "base cache not empty")
                else:
                    if action == "replay":
                        data["source_index"] = (
                            b"phase=cache-hit source=index"
                            in path.with_suffix(".stderr").read_bytes()
                        )
                        require(data["source_index"], "snapshot did not replay index")
                    data.update(
                        snapshot(path, pin["edit"]["path"], blobs[stage], target)
                    )
    require(
        all(r["code"] == 0 and r["rss"] for r in runs.values()),
        f"check exit status for {label}",
    )
    if actions == ["index"]:
        save(info, result)
        print("INDEXED", label, flush=True)
        return result, blobs
    different = any(
        len(
            {
                r["sha256"]
                for k, r in runs.items()
                if f"-{stage}-" in k and "sha256" in r
            }
        )
        > 1
        for stage in ("base", "edit")
    )
    result["status"] = "difference" if different else "match"
    save(info, result)
    if not different:
        for p in dest.glob("*.ndjson"):
            p.unlink()
    print("DONE", label, result["status"], flush=True)


def main():
    require_historical_checkout()
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("pins", "bin-dir", "out"):
        parser.add_argument(
            "--" + name, required=True, type=lambda s: Path(s).resolve()
        )
    parser.add_argument("--jobs", type=int, choices=range(1, 7))
    parser.add_argument("--mode", choices=["proof", "final"], default="proof")
    parser.add_argument(
        "--only", nargs="+", help="restricted diagnostic run by numeric ID"
    )
    options = parser.parse_args()
    os.umask(0o077)
    options.out.mkdir(parents=True, exist_ok=True)
    pins = json.loads(options.pins.read_text())
    labels = {pin["id"][:3] for pin in pins}
    require(
        len(labels) == len(pins) == len({p["tree"] for p in pins}) == 91,
        "expected 91 unique inputs",
    )
    require(all(re.fullmatch("[0-9]{3}", x) for x in labels), "invalid pin IDs")
    if options.only:
        require(set(options.only) <= labels, "unknown input")
        pins = [p for p in pins if p["id"][:3] in options.only]
    pins.sort(key=lambda p: -p.get("prior_rows", 0))
    options.jobs = options.jobs or (4 if options.mode == "final" else 6)

    def versions():
        return {
            name: digest(options.bin_dir / name)
            for name in ("entire-graph", "standalone-graph")
        }

    builds = versions()
    with tempfile.TemporaryDirectory(dir=options.out) as scratch:
        root = Path(scratch)
        with ThreadPoolExecutor(options.jobs) as pool:
            retained = list(pool.map(lambda p: run(p, options, builds, root), pins))
        if options.mode == "final":
            require(versions() == builds, "binary changed during indexing")
            print("REPLAY", len(pins), flush=True)
            with ThreadPoolExecutor(6) as pool:
                list(
                    pool.map(
                        lambda p, state: run(p, options, builds, root, state),
                        pins,
                        retained,
                    )
                )
    require(versions() == builds, "binary changed during run")


if __name__ == "__main__":
    main()
