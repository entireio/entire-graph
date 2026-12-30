"""Compare ordered records at the host boundaries with a temporary Go overlay."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import tempfile

from languages import cases
from provider import compare_provider
from updates import environment, run


ROOT = Path(__file__).resolve().parents[2]

# Anchor to a single literal per observation. A moved or removed stage must
# fail the build rather than silently yield an empty trace.
POINTS = [
    ("reduceFile := func(result providerFileResult) error {", "file-input",
     "result.file, result.symbols, result.warnings, result.failures"),
    ("diagnostics, err = core.relations(ctx, func(r RelationRecord) error {", "decoded", "r"),
    ("emitRelation := func(r RelationRecord, symbolsByID map[string]*SymbolRecord, filesByID map[string]*FileRecord) {",
     "endpoints", "r"),
    ("dedupKey := relationDedupKey(r)", "profile", "r"),
    ("seenRelation[dedupKey] = struct{}{}", "dedup", "r"),
    ("mergeExternalRecord(externalsByID, externalRecordFor(r, id, symbolsByID, filesByID, boundaryIndex))",
     "external", "externalsByID[id]"),
    ("fileWarnings = mergeRustWarnings(fileWarnings, diagnostics.Warnings)", "warnings", "fileWarnings"),
    ("failures = mergePartialFailures(failures, relationFailures)", "failures", "failures"),
    ("summary.Stats.CompletenessLevel = summary.Completeness.Health.Status", "summary", "summary"),
]


def instrument(work):
    original = ROOT / "internal/sem/provider.go"
    source = original.read_text()
    start = source.index("func streamSnapshotWithWorkerCount(")
    end = source.index("\n}", start)
    body = source[start:end]
    # The overlay is private to this executable. Never change the checked-out
    # Go source or send traces to the public snapshot stream.
    entry = body.index("{\n") + 2
    body = body[:entry] + """
    out, openErr := os.OpenFile(os.Getenv("GRAPH_STAGE_TRACE"), os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
    if openErr != nil {return openErr}
    defer out.Close()
    stageWriter := json.NewEncoder(out)
    traceStage := func(stage string, values ...any) {
        if err := stageWriter.Encode([]any{stage,values}); err != nil { panic(err) }
    }
""" + body[entry:]
    for anchor, label, args in POINTS:
        if body.count(anchor) != 1:
            raise ValueError(f"expected exactly one {label} stage")
        body = body.replace(anchor, anchor + f'\ntraceStage("{label}", {args})')
    replacement = work / "provider.go"
    replacement.write_text(source[:start] + body + source[end:])
    overlay = work / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {str(original): str(replacement)}}))
    host = work / "entire-graph"
    subprocess.run(["go", "build", "-overlay", overlay, "-o", host, "./cmd/entire-graph"],
                   cwd=ROOT, env=dict(os.environ, GOPROXY="off", GOTOOLCHAIN="local"), check=True)
    return host


def exercise(task):
    host, binaries, (family, language, name, original, *_), profile = task
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        core = binaries / "standalone-graph"
        env = environment(core, root)
        repo = root / "project"
        run(env, "git", "init", "-q", "--template=", "--object-format=sha1", repo)
        (repo / name).write_bytes(original)
        run(env, "git", "-C", repo, "add", "-f", ".")
        run(env, "git", "-C", repo, "commit", "-qm", "initial")
        cmd = ["snapshot", "--repo", repo, "--format", "ndjson", "--no-cache",
               "--profile", profile, "--workers", "2"]
        results = {}
        for key, route in (("old","off"), ("repeat","off"), ("next",family)):
            trace = root / key
            public = run(dict(env, GRAPH_STAGE_TRACE=str(trace), ENTIRE_GRAPH_NEXT=route),
                         host, *cmd)
            events = trace.read_bytes().splitlines()
            if not events or json.loads(events[-1])[0] != "summary":
                raise ValueError("missing terminal observation")
            groups = {label: [] for _,label,_ in POINTS}
            for line in events:
                groups[json.loads(line)[0]].append(line)
            groups.update(ordered=events, public=public.splitlines(keepends=True))
            results[key] = {k: (len(v), sha256(b"\n".join(v)).hexdigest()) for k,v in groups.items()}
        raw = compare_provider(binaries/"entire-graph", core, repo, root, family, env) if profile == "full" else None
        stable = results["old"] == results["repeat"] and (raw is None or raw["stable"])
        changed = [k for k,v in results["old"].items() if results["next"][k] != v]
        return dict(language=language, family=family, profile=profile, stable=stable,
                    matched=stable and not changed and (not raw or raw["agree"]),
                    changed=changed, phases=results, provider=raw)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--language", action="append")
    parser.add_argument("--profile", choices=["full","fast","syntax-only"], default="full")
    parser.add_argument("--jobs", type=int, default=4)
    args = parser.parse_args()
    selected = [item for item in cases() if not args.language or item[1] in args.language]
    if not selected or args.language and set(args.language) - {item[1] for item in selected}:
        parser.error("unknown language")
    with tempfile.TemporaryDirectory() as tmp, ThreadPoolExecutor(args.jobs) as pool:
        host = instrument(Path(tmp).resolve())
        success = True
        for record in pool.map(exercise, ((host,args.bin_dir.resolve(),item,args.profile) for item in selected)):
            print(json.dumps(record),flush=True)
            success &= record["matched"]
        return int(not success)


if __name__ == "__main__":
    raise SystemExit(main())
