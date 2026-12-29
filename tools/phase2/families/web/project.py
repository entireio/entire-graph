"""Compare scoped source declarations and call pairs against a compiler, offline."""

import argparse
import collections
import json
import os
from pathlib import Path
import subprocess
import tempfile

from check import HERE, digest, environment, snapshots

VUE = (
    "packages/shared/src",
    "packages/reactivity/src",
    "packages/global.d.ts",
    "tsconfig.json",
)
GSON = ("gson/src/main/java", "gson/src/main/java-templates")


def sources(repo, commit, project, folders, suffix):
    def git(*args, data=None):
        return subprocess.run(
            ["git", "-C", repo, *args],
            input=data,
            check=True,
            capture_output=True,
            env=dict(os.environ, GIT_NO_LAZY_FETCH="1"),
        ).stdout

    revision = (
        git("rev-parse", "--verify", "--end-of-options", commit + "^{commit}")
        .decode()
        .strip()
    )
    names = {}
    for record in git("ls-tree", "-rz", revision, "--", *folders).split(b"\0"):
        if not record:
            continue
        fields, path = record.split(b"\t", 1)
        mode, kind, oid = fields.split()
        if kind != b"blob" or not mode.startswith(b"100") or not path.endswith(suffix):
            continue
        dest = (project / path.decode()).resolve()
        if not dest.is_relative_to(project):
            raise ValueError(path)
        names[dest] = oid
    blobs = git(
        "cat-file", "--batch", data=b"".join(oid + b"\n" for oid in names.values())
    )
    pos = 0
    manifest = {}
    for dest, oid in names.items():
        end = blobs.index(b"\n", pos)
        actual, kind, size = blobs[pos:end].split()
        assert (actual, kind) == (oid, b"blob")
        data = blobs[end + 1 : end + 1 + int(size)]
        pos = end + 2 + int(size)
        dest.parent.mkdir(exist_ok=True, parents=True)
        dest.write_bytes(data)
        manifest[str(dest.relative_to(project))] = digest(data)
    assert manifest
    return revision, manifest


def native(project, image, entry, script):
    return subprocess.run(
        [
            "docker",
            "run",
            "--rm",
            "--pull=never",
            "--network",
            "none",
            "--cpus=2",
            "--mount",
            f"type=bind,source={project},target=/input,readonly",
            "--mount",
            f"type=bind,source={HERE / script},target=/tmp/{script},readonly",
            "--entrypoint",
            entry,
            image,
            f"/tmp/{script}",
            "/input",
        ],
        check=True,
        timeout=180,
        stdout=subprocess.PIPE,
    ).stdout


def compare(rows, decls, reference):
    candidates = collections.defaultdict(list)
    for key, (start, end, *_) in decls.items():
        path, offset, name = key.rsplit(":", 2)
        candidates[path, name].append((key, start, end))
    mappings = {}
    for r in rows:
        if r.get("record_type") != "symbol" or r["kind"] not in {"function", "method"}:
            continue
        choices = [
            key
            for key, a, b in candidates[r["file_path"], r["name"]]
            if a <= r["start_line"] <= b
        ]
        if len(choices) == 1:
            mappings[r["id"]] = choices[0]
    counts = collections.Counter(mappings.values())
    mappings = {k: v for k, v in mappings.items() if counts[v] == 1}
    scope = set(mappings.values())
    actual = {
        (mappings[e["from_id"]], mappings[e["to_id"]])
        for e in rows
        if e.get("type") == "CALLS"
        and e["from_id"] in mappings
        and e["to_id"] in mappings
    }
    known = {(a, b) for a, b in reference if a in scope and b in scope}
    return dict(
        hits=sorted(actual & reference),
        extras=sorted(actual - reference),
        misses=sorted(reference - actual),
        missing_declarations=sorted(set(decls) - scope),
        unmapped_pairs=sorted(reference - known),
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--repo", type=Path, required=True)
    p.add_argument("--commit", required=True)
    p.add_argument("--bin-dir", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--vue", action="store_true")
    p.add_argument("--image", help="local tool image prefix (required with --vue)")
    args = p.parse_args()
    if args.vue and not args.image:
        p.error("pass --image with --vue")
    args.bin_dir = args.bin_dir.resolve()
    args.out = args.out.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.out) as tmp:
        project = Path(tmp) / "project"
        if args.vue:
            rev, manifest = sources(
                args.repo, args.commit, project, VUE, (b".ts", b"tsconfig.json")
            )
            raw = native(project, args.image + ":reference", "node", "source_calls.js")
        else:
            rev, manifest = sources(args.repo, args.commit, project, GSON, b".java")
            raw = native(project, "gradle:8.14.3-jdk17", "java", "SourceCalls.java")
        (args.out / "compiler.tsv").write_bytes(raw)
        (args.out / "files.json").write_text(json.dumps(manifest, indent=2) + "\n")
        env = environment(args.bin_dir / "standalone-graph", Path(tmp))
        streams = snapshots(args, project, env, args.out)
    decls = {}
    pairs = set()
    counts = collections.Counter()
    for row in raw.decode().splitlines():
        kind, *fields = row.split("\t")
        counts[kind] += 1
        if kind == "decl":
            key, start, end, *info = fields
            assert key not in decls
            decls[key] = (int(start), int(end), *info)
        elif kind == "site":
            pairs.add(tuple(fields[:2]))
    assert pairs
    result = dict(
        commit=rev,
        files=len(manifest),
        defs=len(decls),
        compiler_rows=counts,
        reference=len(pairs),
        self_calls=sum(a == b for a, b in pairs),
        stable=streams["off"] == streams["repeat"],
        ordered_match=streams["off"] == streams["all"],
        sha256={k: digest(v) for k, v in streams.items()},
    )
    for mode in ("off", "all"):
        rows = list(map(json.loads, streams[mode].splitlines()))
        paths = {r["path"]: r["blob"] for r in rows if r.get("record_type") == "file"}
        assert paths == manifest, sorted(set(paths) ^ set(manifest))
        detail = compare(rows, decls, pairs)
        (args.out / (mode + "-pairs.json")).write_text(
            json.dumps(detail, indent=2) + "\n"
        )
        result[mode] = {k: len(v) for k, v in detail.items()}
    print(json.dumps(result))


if __name__ == "__main__":
    main()
