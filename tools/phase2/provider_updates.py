"""Check the provider's ordered output when every registered language is restored."""
import argparse
from io import BytesIO
import json
from pathlib import Path
import tempfile

from languages import cases
from mixed import PROBE_PATH, go_probe, verify, verify_resolution
from provider import _difference, install_relay
from updates import environment, index_and_replay, run


def fragments(body):
    """Inspect the actual size-delimited request before replaying it unchanged."""
    stream = BytesIO(body)
    paths = []
    while (src := json.loads(stream.readline())) is not None:
        stream.seek(src["size"], 1)
        for _ in range(src.get("cached", 0)):
            stream.readline()
        if size := src.get("resolution_size"):
            data = json.loads(stream.read(size))
            if not isinstance(data, dict) or not data or stream.read(1) != b"\n":
                raise ValueError(f"invalid resolution fragment for {src['path']}")
            paths.append(src["path"])
    if stream.read(1):
        raise ValueError("trailing provider request data")
    return paths


def decoded(core, env, request, expected, hits=()):
    # Preserve the exact input frames. Only disable output compaction and
    # publication of private checkpoints and facts on this observation run.
    header, body = request.read_bytes().split(b"\n", 1)
    settings = json.loads(header)
    supplied = fragments(body)
    if sorted(supplied) != sorted(hits) or bool(settings.get("capture_resolution")) != bool(hits):
        raise ValueError(f"expected resolution inputs {sorted(hits)}, got {sorted(supplied)}")
    for key in ("checkpoint_files", "capture_facts", "compact_relations"):
        settings.pop(key, None)
    data = json.dumps(settings).encode() + b"\n" + body
    output = run(env, core, "--provider-v2", data=data)
    rows = list(map(json.loads, output.splitlines()))
    if rows[0] != expected or rows[-1].get("record_type") != "done":
        raise ValueError(f"expected header {expected} and complete output, got {rows[0]}")
    rows = rows[1:]
    stats = rows[-1].pop("resolution_stats", None)
    if hits:
        # Only validated hits omit the replacement (including null) frame.
        replaced = [r["path"] for r in rows if r.get("record_type") == "resolution"]
        if (replaced != [PROBE_PATH] or not stats or stats["files_resolved"] != 1
                or stats["resolution_fallback"]):
            raise ValueError(f"expected only {PROBE_PATH} resolved, got {replaced}, {stats}")
        rows = [r for r in rows if r.get("record_type") != "resolution"]
    elif stats is not None or any(r.get("record_type") == "resolution" for r in rows):
        raise ValueError("unexpected resolution frames")
    return rows


def compare(bin_dir, profile, root):
    repo = root / "pilot"
    core = bin_dir / "standalone-graph"
    host = bin_dir / "entire-graph"
    relay, request = install_relay(root, core)
    env = dict(environment(relay, root), ENTIRE_GRAPH_NEXT="all")
    run(env, "git", "init", "-q", "--template=", repo)

    def git(*args):
        return run(env, "git", "-C", repo, *args).decode().strip()

    readers = {}
    for i, (_, language, name, original, _, _) in enumerate(cases()):
        path = f"{i}/{name}"
        readers[path] = language
        (repo / path).parent.mkdir()
        (repo / path).write_bytes(original)

    # Change a separate file so the update must restore even the Go fixture.
    count = len(readers)
    common = ["--repo", repo, "--profile", profile, "--workers", "2"]
    (repo / PROBE_PATH).parent.mkdir()
    for value in (1, 2):
        (repo / PROBE_PATH).write_bytes(go_probe(value))
        git("add", "-f", ".")
        git("commit", "-qm", f"probe {value}")
        commit, tree = git("log", "-1", "--format=%H %T").split()
        stats, replay = index_and_replay(env, host, common, root / "cache", commit, tree)
        if value == 1:
            request.unlink()
    hits = readers if profile == "full" else {}
    if hits:
        verify_resolution(stats, count)
    elif stats["index_cache_hit"] or stats["files_reused"] != count or PROBE_PATH not in stats["misses"]:
        raise ValueError(f"incomplete reuse of registered inputs: {stats}")
    warm = decoded(core, env, request, [2, count + 1, count], hits)
    request.unlink()
    fresh = run(env, host, "snapshot", "--no-cache", "--format", "ndjson", *common)
    public_rows = verify("body", {**readers, PROBE_PATH: "Go"}, replay, fresh)
    cold = decoded(core, env, request, [2, count + 1])
    if diff := _difference(cold, warm):
        raise ValueError(f"{profile} provider divergence {diff}")
    return dict(profile=profile, restored=count, ordered_rows=len(warm), public_rows=public_rows,
                files_resolved=stats["files_resolved"], resolution_hits=len(hits),
                reused_languages=sorted(hits.values()))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    args = parser.parse_args()
    for profile in ("full", "fast", "syntax-only"):
        with tempfile.TemporaryDirectory() as tmp:
            result = compare(args.bin_dir.resolve(), profile, Path(tmp).resolve())
            print(json.dumps(result), flush=True)
