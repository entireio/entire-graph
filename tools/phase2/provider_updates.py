"""Check the provider's ordered output when every registered language is restored."""
import argparse
import json
from pathlib import Path
import tempfile

from languages import cases
from provider import _difference, install_relay
from updates import environment, run


def decoded(core, env, request, expected):
    # Preserve the exact input frames. Only disable output compaction and
    # publication of private checkpoints and facts on this observation run.
    header, body = request.read_bytes().split(b"\n", 1)
    settings = json.loads(header)
    for key in ("checkpoint_files", "capture_facts", "compact_relations"):
        settings.pop(key, None)
    data = json.dumps(settings).encode() + b"\n" + body
    output = run(env, core, "--provider-v2", data=data)
    rows = list(map(json.loads, output.splitlines()))
    if rows[0] != expected or rows[-1].get("record_type") != "done":
        raise ValueError(f"expected header {expected} and complete output, got {rows[0]}")
    return rows[1:]


def compare(bin_dir, profile, root):
    repo = root / "pilot"
    core = bin_dir / "standalone-graph"
    host = bin_dir / "entire-graph"
    relay, request = install_relay(root, core)
    env = dict(environment(relay, root), ENTIRE_GRAPH_NEXT="all")
    run(env, "git", "init", "-q", "--template=", repo)
    matrix = list(cases())
    for i, (_, _, name, original, _, _) in enumerate(matrix):
        path = repo / str(i) / name
        path.parent.mkdir()
        path.write_bytes(original)

    # Change a separate file so the update must restore even the Go fixture.
    common = ["--repo", repo, "--profile", profile, "--workers", "2"]
    for name in ("First", "Second"):
        (repo / "extra.go").write_text(f"package extra\nfunc {name}() {{}}\n")
        run(env, "git", "-C", repo, "add", "-f", ".")
        run(env, "git", "-C", repo, "commit", "-qm", name)
        info = json.loads(run(env, host, "index", "--head", "--format", "json",
                              "--cache-dir", root / "cache", *common))
        if name == "First":
            request.unlink()
    count = len(matrix)
    if (info["index_cache_hit"] or info["files_reused"] != count or
            [m["path"] for m in info["files_not_reused"]] != ["extra.go"]):
        raise ValueError("incomplete reuse of registered inputs")
    warm = decoded(core, env, request, [2, count + 1, count])
    request.unlink()
    run(env, host, "snapshot", "--no-cache", "--format", "ndjson", *common)
    cold = decoded(core, env, request, [2, count + 1])
    if diff := _difference(cold, warm):
        raise ValueError(f"{profile} provider divergence {diff}")
    return dict(profile=profile, restored=count, ordered_rows=len(warm))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    args = parser.parse_args()
    for profile in ("full", "fast", "syntax-only"):
        with tempfile.TemporaryDirectory() as tmp:
            result = compare(args.bin_dir.resolve(), profile, Path(tmp).resolve())
            print(json.dumps(result), flush=True)
