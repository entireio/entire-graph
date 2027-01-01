"""Compare same-module Python calls with CPython bytecode, without importing tested files."""

import argparse
import ast
import collections
import dis
import json
from pathlib import Path
import sys
import sysconfig
import tempfile
import types

from check import digest, environment, snapshots

MODULES = [
    "calendar",
    "configparser",
    "copy",
    "csv",
    "difflib",
    "fnmatch",
    "fractions",
    "inspect",
    "linecache",
    "mimetypes",
    "pprint",
    "shlex",
    "shutil",
    "statistics",
    "textwrap",
    "traceback",
    "urllib/parse",
    "uuid",
]


def span(node):
    return node.lineno, node.end_lineno, node.col_offset, node.end_col_offset


def reference(path, data):
    tree = ast.parse(data, path)
    # Decline even potential rebindings. A local store only narrows the
    # measured population, and never creates another reference edge.
    bindings = collections.Counter()
    for n in ast.walk(tree):
        if isinstance(n, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            bindings[n.name] += 1
        if isinstance(n, ast.Name) and isinstance(n.ctx, (ast.Store, ast.Del)):
            bindings[n.id] += 1
        if isinstance(n, ast.alias):
            bindings[n.asname or n.name.split(".")[0]] += 1
        if isinstance(n, ast.Global):
            bindings.update(n.names)
    if bindings["*"]:
        raise ValueError(f"wildcard import in {path}")
    code = compile(data, path, "exec", dont_inherit=True)
    functions = {
        (o.co_name, o.co_firstlineno): o
        for o in code.co_consts
        if isinstance(o, types.CodeType)
    }
    bodies = {
        n.name: n
        for n in tree.body
        if isinstance(n, ast.FunctionDef)
        and not n.decorator_list
        and bindings[n.name] == 1
        and (n.name, n.lineno) in functions
    }
    keys = {name: f"{path}:{n.lineno}:{name}" for name, n in bodies.items()}
    sites = []
    for caller, node in bodies.items():
        # A nested function has a separate code object. Require *both*
        # instructions at the exact AST spans in this caller's bytecode.
        ops = list(dis.get_instructions(functions[caller, node.lineno]))
        globals_read = {
            (op.argval, tuple(op.positions)) for op in ops if op.opname == "LOAD_GLOBAL"
        }
        calls = {
            tuple(op.positions)
            for op in ops
            if op.opname in {"CALL", "CALL_KW", "CALL_FUNCTION_EX"}
        }
        for call in ast.walk(node):
            if not isinstance(call, ast.Call) or not isinstance(call.func, ast.Name):
                continue
            target = call.func.id
            if (
                target in bodies
                and (target, span(call.func)) in globals_read
                and span(call) in calls
            ):
                sites.append([keys[caller], keys[target], span(call)])
    return list(keys.values()), sites


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin-dir", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    args.out = args.out.resolve()
    args.bin_dir = args.bin_dir.resolve()
    args.out.mkdir(exist_ok=True, parents=True)
    root = Path(sysconfig.get_path("stdlib"))
    decls = set()
    ref = {"compiler": sys.version, "modules": {}}
    pairs = set()
    with tempfile.TemporaryDirectory(dir=args.out) as tmp:
        project = Path(tmp) / "project"
        for stem in MODULES:
            path = stem + ".py"
            data = (root / path).read_bytes()
            names, sites = reference(path, data)
            decls.update(names)
            pairs.update((a, b) for a, b, _ in sites)
            ref["modules"][path] = dict(
                sha256=digest(data), declarations=names, calls=sites
            )
            (project / path).parent.mkdir(exist_ok=True, parents=True)
            (project / path).write_bytes(data)
        if not pairs:
            raise ValueError("no matching CPython positions or instructions")
        (args.out / "compiler.json").write_text(json.dumps(ref, indent=2) + "\n")
        streams = snapshots(
            args,
            project,
            environment(args.bin_dir / "standalone-graph", Path(tmp)),
            args.out,
        )
    result = dict(
        files=len(MODULES),
        defs=len(decls),
        reference=len(pairs),
        stable=streams["off"] == streams["repeat"],
        ordered_match=streams["off"] == streams["all"],
        sha256={mode: digest(raw) for mode, raw in streams.items()},
    )
    for mode in ["off", "all"]:
        rows = list(map(json.loads, streams[mode].splitlines()))
        paths = {r["path"]: r["blob"] for r in rows if r.get("record_type") == "file"}
        assert paths == {f: m["sha256"] for f, m in ref["modules"].items()}
        keys = {
            r["id"]: f"{r['file_path']}:{r['start_line']}:{r['name']}"
            for r in rows
            if r.get("record_type") == "symbol" and r["kind"] == "function"
        }
        shared = decls.intersection(keys.values())
        predicted = set()
        for row in rows:
            if row.get("type") != "CALLS":
                continue
            src, dst = keys.get(row["from_id"]), keys.get(row["to_id"])
            if (
                src in shared
                and dst in shared
                and src.split(":")[0] == dst.split(":")[0]
            ):
                predicted.add((src, dst))
        details = dict(
            hits=sorted(pairs & predicted),
            extras=sorted(predicted - pairs),
            misses=sorted(pairs - predicted),
            missing_declarations=sorted(decls - shared),
        )
        (args.out / (mode + "-pairs.json")).write_text(
            json.dumps(details, indent=2) + "\n"
        )
        result[mode] = {k: len(v) for k, v in details.items()}
    print(json.dumps(result))


if __name__ == "__main__":
    main()
