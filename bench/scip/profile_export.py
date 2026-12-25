#!/usr/bin/env python3
"""Profile full SCIP snapshots with disposable source copies and Go overlays."""
import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from compare import COMMANDS, build_order, check_result, measure

ROOT = Path(__file__).resolve().parents[2]
CALLS = 32768
LIMIT = 4096


def replace(text, anchor, change):
    if text.count(anchor) != 1:
        raise ValueError(f"Unexpected instrumentation point: {anchor!r}")
    return text.replace(anchor, change)


def build_rust(source, build):
    """Isolate timers from the real build. Share only the unmodified grammar sources."""
    core = build / "rust/graph-core"
    shutil.copytree(source / "rust/graph-core", core, ignore=shutil.ignore_patterns("target"))
    (build / "internal").symlink_to(source / "internal", target_is_directory=True)
    path = core / "src/provider.rs"
    text = replace(path.read_text(), "fn row(", """
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static OUTPUT: AtomicU64 = AtomicU64::new(0);
        fn row(""")
    text = replace(text, "serde_json::to_writer(", "let start = std::time::Instant::now(); serde_json::to_writer(")
    text = replace(text, 'out.write_all(b"\\n")', r'''out.write_all(b"\n")?;
        OUTPUT.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
        Ok(())''')
    text = replace(text, "crate::populate_", "let start = std::time::Instant::now(); crate::populate_")
    text = replace(text, "// The resolver needs source", "let scan = start.elapsed(); // The resolver needs source")
    text = replace(text, "out.flush()?;", """
        let flushing = std::time::Instant::now();
        out.flush()?;
        let first_flush = flushing.elapsed().as_nanos() as u64;
        let sent = OUTPUT.load(Relaxed);
        let resolving = std::time::Instant::now();""")
    text = replace(text, "    out.flush()\n}", """
        let resolve = resolving.elapsed().as_nanos() as u64 - (OUTPUT.load(Relaxed) - sent);
        let flushing = std::time::Instant::now();
        out.flush()?;
        let output = OUTPUT.load(Relaxed) + first_flush + flushing.elapsed().as_nanos() as u64;
        std::fs::write(env!("PROFILE_FILE"), serde_json::json!({
            "scan_ns": scan.as_nanos(), "resolve_ns": resolve, "output_ns": output
        }).to_string())
    }""")
    path.write_text(text)
    module = subprocess.check_output(["go", "list", "-m", "-f", "{{.Dir}}", "github.com/smacker/go-tree-sitter"],
                                     cwd=source, text=True).strip()
    env = dict(os.environ, TREE_SITTER_DIR=module, PROFILE_FILE=str(build / "rust.json"),
               CARGO_TARGET_DIR=str(build / "target"))
    subprocess.run(["cargo", "build", "--release", "--locked", "--offline"], cwd=core, env=env, check=True)
    shutil.copy2(build / "target/release/standalone-graph", build)


def build_go(source, build):
    sem = source / "internal/sem"
    path = sem / "rust_provider.go"
    text = replace(path.read_text(), "*json.Decoder", "timedDecoder")
    text = replace(text, "json.NewDecoder(out)", "timedDecoder{json.NewDecoder(timedOutput{out})}")
    text = replace(text, "bufio.NewWriterSize(in,", "bufio.NewWriterSize(timedInput{in},")
    (build / path.name).write_text(text)
    compact = sem / "compact_snapshot.go"
    text = replace(compact.read_text(), "*SCIPSnapshotEncoder) marshalIndex()", "*SCIPSnapshotEncoder) profiledIndex()")
    (build / compact.name).write_text(text)
    overlay = build / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {
        str(path): str(build / path.name),
        str(compact): str(build / compact.name),
        str(sem / "stage_profile.go"): str(ROOT / "bench/scip/profile_host.go.txt"),
    }}))
    subprocess.run(["go", "build", "-overlay", overlay, "-o", build / "entire-graph", "./cmd/entire-graph"],
                   check=True, cwd=source)


def make_fixture(repo, env):
    repo.mkdir()
    (repo / "large.go").write_text("package large\nfunc target() {}\nfunc caller() {\n"
                                   + "\ttarget() // repeated call\n" * CALLS + "}\n")
    for args in (["init", "-q"], ["add", "."],
                 ["-c", "user.name=Performance", "-c", "user.email=perf@example.invalid", "commit", "-qm", "fixture"]):
        subprocess.run(["git", *args], cwd=repo, env=env, check=True)


def companion_probe(directory, binary):
    """Measure the release companion's own high-water mark in a separate pass."""
    wrapper = directory / "probe"
    wrapper.write_text(f"""#!{sys.executable}
import os, subprocess, sys
with subprocess.Popen([{str(binary)!r}, *sys.argv[1:]]) as child:
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    with open({str(directory / "rss")!r}, "w") as out:
        print(usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024), file=out)
    sys.exit(child.returncode)
""")
    wrapper.chmod(0o700)
    return wrapper


def export(repo, env, build, label, instrumented):
    directory = repo.parent / label
    artifacts = [directory / "go.json", directory / "rust.json"] if instrumented else [directory / "rss"]
    for file in artifacts:
        file.unlink(missing_ok=True)
    binary = build / "standalone-graph"
    companion = binary if instrumented else companion_probe(directory, binary)
    child = dict(env, ENTIRE_GRAPH_RUST_BINARY=str(companion), PROFILE_FILE=str(artifacts[0]),
                 CHECK_POSITIONS=str(int(label == "after")))
    command = [build / "entire-graph", *COMMANDS["scip"], "--repo", "."]
    host = []
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        with subprocess.Popen(command, cwd=repo, stdout=out, stderr=err, env=child) as proc:
            if not instrumented:
                while proc.poll() is None:
                    rss = subprocess.run(["ps", "-p", str(proc.pid), "-o", "rss="], capture_output=True)
                    if rss.stdout.strip():
                        host.append(int(rss.stdout) * 1024)
                    try:
                        proc.wait(timeout=.01)
                    except subprocess.TimeoutExpired:
                        continue
        out.seek(0)
        err.seek(0)
        if proc.returncode:
            raise RuntimeError(err.read())
        data, note = out.read(), json.load(err)
    check_result("scip", note, label)
    expected = LIMIT if label == "after" else 1
    if note["emitted_definitions"] != 2 or note["emitted_references"] != expected:
        raise ValueError(note)
    sites = note.get("reference_sites", {})
    if label == "after" and (sites.get("truncated_sites") != CALLS - LIMIT or
                             sites.get("duplicate_sites") or sites.get("omitted_sites")):
        raise ValueError(note)
    metrics = dict(output_bytes=len(data), references=expected, truncated=sites.get("truncated_sites", 0))
    if instrumented:
        for file in artifacts:
            metrics.update(json.loads(file.read_text()))
        if label == "after" and metrics["correct_positions"] != LIMIT:
            raise ValueError(metrics)
    else:
        metrics["companion_rss_bytes"] = int(artifacts[0].read_text())
        metrics.update(host_observed_bytes=max(host), samples=len(host))
    return metrics, (data, note)


def run(root, builds):
    env = dict(HOME=str(root), PATH=os.environ["PATH"], GIT_CONFIG_GLOBAL=os.devnull,
               GIT_CONFIG_SYSTEM=os.devnull, GIT_NO_LAZY_FETCH="1", ENTIRE_GRAPH_ENGINE="rust",
               GOMAXPROCS="4", LANG="C", TZ="UTC")
    repo = root / "fixture"
    make_fixture(repo, env)
    binaries = {label: {name: hashlib.sha256((path / name).read_bytes()).hexdigest()
                        for name in ("entire-graph", "standalone-graph")} for label, path in builds.items()}
    print(json.dumps(dict(builds=binaries, source_bytes=(repo / "large.go").stat().st_size)), flush=True)
    reference = {}
    for mode in ("release", "memory", "stages"):
        # First launch may include OS validation of the newly linked binaries.
        if mode == "stages":
            for label in builds:
                _, warm = export(repo, env, root / label, label, True)
                if warm != reference[label]:
                    raise ValueError(f"{label}: instrumented SCIP output differs from release")
        for i in range(4):
            for label in build_order(i, medium=True):
                if mode == "release":
                    row = measure(repo, env, builds[label], root / "cache", "scip", label)
                else:
                    build = root / label if mode == "stages" else builds[label]
                    row, output = export(repo, env, build, label, mode == "stages")
                    if reference.setdefault(label, output) != output:
                        raise ValueError(f"{label}: SCIP bytes or accounting changed across runs")
                print(json.dumps(dict(row, build=label, mode=mode, round=i)), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline-source", type=Path, required=True)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    root = args.out.resolve()
    root.mkdir(mode=0o700)
    for label, source in (("before", args.baseline_source.resolve()), ("after", ROOT)):
        build_rust(source, root / label)
        build_go(source, root / label)
    run(root, {"before": args.before.resolve(), "after": args.after.resolve()})


if __name__ == "__main__":
    main()
