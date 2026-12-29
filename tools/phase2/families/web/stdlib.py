"""Measure Go package calls against go/types on installed, original standard-library files."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile
from check import HERE, digest, snapshots, environment, run

PACKAGES = [
    "strings",
    "container/list",
    "bytes",
    "path",
    "unicode/utf8",
    "encoding/hex",
    "encoding/csv",
    "bufio",
    "strconv",
]


def inspect(args, pkg, tool, env):
    folder = args.out / pkg.replace("/", "-")
    folder.mkdir(parents=True, exist_ok=True)
    raw = run(env, tool, pkg)
    ref = json.loads(raw)
    (folder / "compiler.json").write_bytes(raw)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        project = Path(tmp) / "project"
        project.mkdir()
        for file in ref["files"]:
            shutil.copyfile(Path(ref["dir"]) / file, project / file)
        streams = snapshots(args, project, env, folder)
        for stream in streams.values():
            for r in map(json.loads, stream.splitlines()):
                if r.get("record_type") == "file":
                    assert r["blob"] == digest((project / r["path"]).read_bytes())
    decls = set(ref["decls"])
    assert len(decls) == len(ref["decls"])
    actual = {(a, b) for a, b, site in ref["calls"] if a in decls and b in decls}
    result = dict(
        package=pkg,
        files=len(ref["files"]),
        defs=len(decls),
        sites=len(ref["calls"]),
        excluded_sites=sum(b not in decls for a, b, site in ref["calls"]),
        reference=len(actual),
        sha256={k: digest(v) for k, v in streams.items()},
        stable=streams["off"] == streams["repeat"],
        ordered_match=streams["off"] == streams["all"],
    )
    for mode in ("off", "all"):
        rows = list(map(json.loads, streams[mode].splitlines()))
        keys = {
            r["id"]: f"{r['file_path']}:{r['start_line']}:{r['name']}"
            for r in rows
            if r.get("record_type") == "symbol" and r["kind"] in ("method", "function")
        }
        assert len(keys) == len(set(keys.values()))
        pairs = {
            (keys[e["from_id"]], keys[e["to_id"]])
            for e in rows
            if e.get("type") == "CALLS"
            and keys.get(e["from_id"]) in decls
            and keys.get(e["to_id"]) in decls
        }
        result[mode] = dict(
            matched_defs=len(decls.intersection(keys.values())),
            hits=len(pairs & actual),
            extras=len(pairs - actual),
            misses=len(actual - pairs),
            graph=len(pairs),
        )
        detail = dict(
            misses=sorted(actual - pairs),
            extras=sorted(pairs - actual),
            hits=sorted(pairs & actual),
            unmapped_declarations=sorted(decls.difference(keys.values())),
        )
        (folder / (mode + "-pairs.json")).write_text(
            json.dumps(detail, indent=2) + "\n"
        )
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    args.out = args.out.resolve()
    args.out.mkdir(exist_ok=True, parents=True)
    args.bin_dir = args.bin_dir.resolve()
    with tempfile.TemporaryDirectory(dir=args.out) as tmp:
        env = environment(args.bin_dir / "standalone-graph", Path(tmp))
        env.update(CGO_ENABLED="0", GONOSUMDB="*", GOSUMDB="off")
        tool = Path(tmp) / "inspect"
        (args.out / "version.txt").write_bytes(run(env, "go", "version"))
        run(env, "go", "build", "-o", tool, HERE / "std.go")
        for package in PACKAGES:
            print(json.dumps(inspect(args, package, tool, env)), flush=True)


if __name__ == "__main__":
    main()
