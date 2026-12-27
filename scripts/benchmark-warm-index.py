"""Verify committed index reuse on generated Go files. Timing is opt-in."""

import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
BINARY = ROOT / ("entire-graph.exe" if os.name == "nt" else "entire-graph")
FOCUS = "FindQuartzSpindle"
LOOKUPS = {
    "query": ["--query", FOCUS, "--top-k", "8", "--max-context-bytes", "4096"],
    "def": [FOCUS],
    "neighbors": ["--symbol", FOCUS, "--direction", "in"],
    "impact": ["--symbol", FOCUS, "--depth", "2"],
}


def git(repo, *args):
    return subprocess.check_output(["git", *args], cwd=repo, text=True).strip()


def fixture(repo, count):
    repo.mkdir()
    git(repo, "init", "-q", "-b", "main")
    bodies = {"focus.go": f"{FOCUS}() int {{ return 17 }}",
              "caller.go": f"ReadPivot() int {{ return {FOCUS}() }}"}
    for i in range(2, count):
        bodies[f"part{i:05d}.go"] = f"Part{i:05d}() int {{ return {i} }}"
    for path, body in bodies.items():
        (repo / path).write_text(f"package samples\n\nfunc {body}\n", encoding="utf-8")
    git(repo, "add", "--", "*.go")
    git(repo, "-c", "user.name=Graph Fixture", "-c", "user.email=fixture@example.invalid",
        "-c", "maintenance.auto=false", "commit", "-q", "-m", "Add sample functions")
    return git(repo, "rev-parse", "HEAD")


class AccessProbe:
    """Observe actual file and loose object opens, including Git subprocesses."""

    marker = 946684800_000_000_000

    def __init__(self, repo):
        self.paths = {}
        names = []
        for row in git(repo, "ls-tree", "HEAD").splitlines():
            _, _, oid, name = row.split()
            names.append(name)
            self.paths[repo / name] = ("worktree", name)
            self.paths[repo / ".git/objects" / oid[:2] / oid[2:]] = ("blob", name)
        self.reset()
        working, committed = names[:2]
        (repo / working).read_bytes()
        git(repo, "show", f"HEAD:{committed}")
        if self.reads() != {("worktree", working), ("blob", committed)}:
            raise RuntimeError("file access markers are unreliable on this volume")

    def reset(self):
        for path in self.paths:
            os.utime(path, ns=(self.marker, path.stat().st_mtime_ns))

    def reads(self):
        return {item for path, item in self.paths.items()
                if path.stat().st_atime_ns != self.marker}


def verify_lookup(verb, data, commit):
    if data["commit"] != commit or data["partial_failures"]:
        raise RuntimeError(f"{verb} answered from another commit or with incomplete data")
    if verb == "query":
        valid = (data["results"][0]["symbol_name"] == FOCUS and
                 data["results"][0]["file_path"] == "focus.go")
    elif verb == "def":
        valid = data["declarations"][0]["name"] == FOCUS
    else:
        entries = (data["matches"][0]["incoming"] if verb == "neighbors"
                   else data["callers"]["entries"])
        valid = any(item["endpoint"]["name"] == "ReadPivot" for item in entries)
    if not valid:
        raise RuntimeError(f"{verb} lost the indexed definition or caller")


def check(directory, binary, size, probe_reads, repetitions):
    repo = directory / "repo"
    cache = directory / "cache"
    commit = fixture(repo, size)
    common = ["--repo", repo, "--cache-dir", cache, "--profile", "full"]
    head = [*common, "--head", "--format", "json"]
    probe = AccessProbe(repo) if probe_reads else None

    def run(verb, arguments, measured=False):
        if probe:
            probe.reset()
        command = [binary, verb, *arguments]
        if measured:
            start = time.perf_counter_ns()
        result = subprocess.run(command, cwd=repo, capture_output=True, check=True)
        elapsed = time.perf_counter_ns() - start if measured else None
        return result, elapsed

    cold, _ = run("index", head)
    built = json.loads(cold.stdout)
    if (built["commit"] != commit or built["index_cache_hit"] or
            built["counts"]["parsed_files"] != size or built["partial_failures"]):
        raise RuntimeError("expected a fresh complete index of the generated files")
    report = {"files": size, "tree": built["tree"], "cache_hits": [], "reads": {}}

    def require(condition, message):
        # A baseline can fail several independent checks. Finish the read
        # probe so that an export miss does not hide a query's source scan.
        if not condition:
            if not probe:
                raise RuntimeError(message)
            report.setdefault("failures", []).append(message)

    def observe(verb, hit, answer=b""):
        require(hit, f"{verb} missed the index")
        if hit and verb not in report["cache_hits"]:
            report["cache_hits"].append(verb)
        if probe:
            reads = probe.reads()
            paths = sorted({path for _, path in reads})
            report["reads"][verb] = {
                "blobs": sum(kind == "blob" for kind, _ in reads),
                "worktree": sum(kind == "worktree" for kind, _ in reads),
                "first_paths": paths[:4],
            }
            # Exports and warm index need no source, even for named paths.
            returned = {p for p in ("focus.go", "caller.go") if p.encode() in answer}
            unexpected = set(paths) - returned
            require(not unexpected, f"{verb} made unexpected source reads on {len(unexpected)} paths")

    for verb in ("edges", "symbols", "snapshot"):
        export, _ = run(verb, [*common, "--progress"])
        if json.loads(export.stdout.splitlines()[-1])["stats"]["files"] != size:
            raise RuntimeError(f"{verb} did not return the complete graph")
        observe(verb, b"phase=cache-hit source=index" in export.stderr)
        parses = export.stderr.count(b"phase=parse")
        require(not parses, f"{verb} emitted {parses} parse events")

    if probe:
        warm, _ = run("index", head)
        observe("index", json.loads(warm.stdout)["index_cache_hit"])
        # The JSON ranking includes the caller. The bounded agent answer
        # returns just the definition, so neither copy of the caller is needed.
        agent, _ = run("query", [*common, "--head", "--format", "agent", *LOOKUPS["query"]])
        require(b"focus.go:" in agent.stdout and b"caller.go" not in agent.stdout
                and b"other result omitted" in agent.stdout, "expected an exact-name answer")
        observe("query-agent", b"Index: cache-hit" in agent.stdout, agent.stdout)
        tight, _ = run("query", [*common, "--head", "--format", "agent", "--query", FOCUS,
                                 "--top-k", "8", "--max-context-bytes", "64"])
        require(b"focus.go:" in tight.stdout and b"caller.go" not in tight.stdout,
                "expected the first result alone at the smaller budget")
        observe("query-agent-tight", b"I:hit/" in tight.stdout, tight.stdout)

    samples = {verb: [] for verb in LOOKUPS}
    for iteration in range(repetitions + 1):
        for verb, flags in LOOKUPS.items():
            result, elapsed = run(verb, [*head, *flags], measured=iteration > 0)
            data = json.loads(result.stdout)
            verify_lookup(verb, data, commit)
            stats = data["stats"] if verb == "query" else data
            observe(verb, stats["index_cache_hit"], result.stdout)
            if verb == "query":
                report["preselection_backend"] = stats["preselection_backend"]
                require(stats["preselection_backend"] == "index", "query bypassed indexed text")
            if iteration:
                samples[verb].append(elapsed)
    if repetitions:
        report["samples_ns"] = samples
        report["median_seconds"] = {k: median(v) / 1e9 for k, v in samples.items()}
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=BINARY)
    parser.add_argument("--sizes", type=int, nargs="+", help="defaults to 48 or 1000 3000 10000 with --measure")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check-reads", action="store_true", help="requires access timestamps and loose Git objects")
    mode.add_argument("--measure", action="store_true", help="only on an idle machine")
    parser.add_argument("--runs", type=int, default=9, help="measured rounds after one untimed round")
    args = parser.parse_args()
    sizes = args.sizes or ([1000, 3000, 10000] if args.measure else [48])
    if min(sizes) < 2 or args.runs < 1:
        parser.error("use at least two files and a positive run count")
    passed = True
    failed_checks = False
    for size in sizes:
        with tempfile.TemporaryDirectory() as scratch:
            report = check(Path(scratch), args.binary.resolve(), size, args.check_reads,
                           args.runs if args.measure else 0)
            print(json.dumps(report), flush=True)
            failed_checks |= bool(report.get("failures"))
            if args.measure and size == 3000:
                passed &= report["median_seconds"]["query"] < 0.8
    if failed_checks:
        raise SystemExit("cache or source-read checks failed")
    if not passed:
        raise SystemExit("3,000-file median query missed the 0.8 second target")


if __name__ == "__main__":
    main()
