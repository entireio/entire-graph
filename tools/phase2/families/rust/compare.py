"""Measure source-level Rust declaration pairs in saved HIR, THIR and Graph dumps."""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
from pathlib import Path
import re


OWNER = re.compile(r"^DefId\(0:(\d+) ~ (.+?)\)", re.MULTILINE)
SPAN = re.compile(r"^ {16}span: (.+?):(\d+):\d+: (\d+):\d+ \(#(\d+)\)", re.MULTILINE)
CALL = re.compile(r"kind: Call \{\s+ty: FnDef\(\s+DefId\(0:(\d+) ~ ([^)]+)\)")


def owners(path):
    data = path.read_text()
    entries = list(OWNER.finditer(data))
    if not entries:
        raise ValueError(f"no local rustc owners in {path}")
    for i, entry in enumerate(entries):
        end = entries[i + 1].start() if i + 1 < len(entries) else len(data)
        yield int(entry[1]), entry[2], data[entry.end():end]


def declarations(hir):
    functions, traits = {}, set()
    for key, path, body in owners(hir):
        if "of_trait: Some(" in body and path.split("::")[-1].startswith("{impl"):
            traits.add(path)
        if not re.search(r"^ {16}kind: Fn[ (]", body, re.MULTILINE):
            continue
        span = SPAN.search(body)
        if not span or span[4] != "0":
            continue
        kind = "free"
        if "        node: TraitItem(" in body:
            kind = "trait"
        elif "        node: ImplItem(" in body:
            kind = "inherent"
        functions[key] = dict(path=path, file=span[1], start=int(span[2]), end=int(span[3]), kind=kind)
    if not functions:
        raise ValueError("no handwritten function declarations found")
    for f in functions.values():
        if f["path"].rsplit("::", 1)[0] in traits:
            f["kind"] = "trait_impl"
    return functions


def typed_calls(thir, functions):
    names, calls = {}, []
    for key, name, body in owners(thir):
        if key in functions and functions[key]["path"] != name:
            raise ValueError("HIR and THIR owner identities differ")
        names[key] = name
        calls.extend((key, int(dest), label) for dest, label in CALL.findall(body))
    ids = {name: key for key, name in names.items()}
    pairs, skipped = Counter(), Counter()
    for src, dst, label in calls:
        if dst not in functions:
            skipped["no_handwritten_target"] += 1
            continue
        if functions[dst]["path"] != label:
            raise ValueError("different HIR and THIR targets")
        while src not in functions and "::{closure" in names[src]:
            parent = ids.get(names[src].rsplit("::", 1)[0])
            if parent is None:
                break
            src = parent
        if src not in functions:
            skipped["no_handwritten_caller"] += 1
        elif src == dst:
            skipped["recursive"] += 1
        else:
            pairs[src, dst] += 1
    if not pairs:
        raise ValueError("no scored direct function calls in compiler output")
    return pairs, skipped


def snapshot(path):
    files, symbols, calls = {}, defaultdict(list), set()
    summary = None
    with path.open() as stream:
        for line in stream:
            r = json.loads(line)
            kind = r.get("record_type")
            if kind == "file" and r["language"] == "Rust":
                files[r["path"]] = r["blob"]
            elif kind == "symbol" and r["language"] == "Rust" and r["kind"] in {"function", "method"}:
                key = (r["file_path"], r["start_line"], r["end_line"], r["name"].removeprefix("r#"))
                symbols[key].append(r["id"])
            elif kind == "relation" and r["type"] == "CALLS":
                calls.add((r["from_id"], r["to_id"]))
            elif kind == "summary":
                summary = r
    if not summary or summary.get("partial_failures") or not files:
        raise ValueError(f"incomplete Rust snapshot in {path}")
    return files, symbols, calls


def measure(symbols, calls, functions, expected):
    matches, missed = {}, []
    for key, f in functions.items():
        name = re.sub(r"#\d+$", "", f["path"].split("::")[-1]).removeprefix("r#")
        ids = symbols[f["file"], f["start"], f["end"], name]
        if len(ids) != 1:
            missed.append(key)
        elif ids[0] in matches:
            raise ValueError(f"multiple rustc declarations map to {ids[0]}")
        else:
            matches[ids[0]] = key
    actual = {(matches[a], matches[b]) for a, b in calls if a in matches and b in matches and a != b}
    if not matches:
        raise ValueError("no aligned function declarations")
    results = dict(mapped=len(matches), missing_declarations=missed,
                   unaligned_targets=sum(a in matches and b not in matches for a, b in calls))
    for bucket, kinds in (("static", {"free", "inherent"}), ("all", None)):
        def selected(edges):
            return {(a, b) for a, b in edges if not kinds or functions[b]["kind"] in kinds}

        want, got = selected(expected), selected(actual)
        results[bucket] = dict(expected=len(want), predicted=len(got), matched=len(want & got),
                               missing=sorted(want - got), extra=sorted(got - want))
    return results


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    for flag in ("hir", "thir", "old", "repeat", "next", "source"):
        cli.add_argument("--" + flag, type=Path, required=True)
    args = cli.parse_args()
    if args.old.read_bytes() != args.repeat.read_bytes():
        raise ValueError("unstable reference snapshots")
    functions = declarations(args.hir)
    expected, skipped = typed_calls(args.thir, functions)
    results = dict(functions=functions, excluded_occurrences=skipped)
    inputs = None
    for key in ("old", "next"):
        files, symbols, calls = snapshot(getattr(args, key))
        if inputs is None:
            inputs = files
            source = args.source.resolve()
            for path, digest in files.items():
                f = (source / path).resolve()
                if not f.is_relative_to(source) or hashlib.sha256(f.read_bytes()).hexdigest() != digest:
                    raise ValueError(f"graph and source differ for {path}")
            if any(f["file"] not in files for f in functions.values()):
                raise ValueError("compiler and graph source sets are not aligned")
        elif inputs != files:
            raise ValueError("graph inputs differ")
        results[key] = measure(symbols, calls, functions, expected)
    print(json.dumps(results, sort_keys=True))


if __name__ == "__main__":
    main()

