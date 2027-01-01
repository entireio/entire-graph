"""Project direct target locations from saved compiler and public snapshot records."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import sys

from samples import FILES

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from rattle import calls as rattle_calls


def clang(files, folder):
    for index, file in enumerate(files):
        ir = (folder / f"reference-{index}.out").read_text()
        lines = dict(re.findall(r'^!(\d+) = distinct !DISubprogram\(.*? line: (\d+),', ir, re.M))
        funcs = re.findall(r'^define [^\n]*?@([^\n(]+)\([^\n]*?!dbg !(\d+) \{(.*?)^\}', ir, re.M | re.S)
        decl = {name: f"{file}:{lines[debug]}" for name, debug, _ in funcs}
        for name, _, body in funcs:
            for target in re.findall(r'call [^\n]*?@([^\n(]+)\(', body):
                if target in decl:
                    yield decl[name], decl[target]


def native(lang, folder):
    files = FILES[lang]
    file = next(iter(files))
    raw = (folder / "reference-0.out").read_text()
    def lookup(name, path=None):
        candidates = [f"{src}:{n}" for src, text in files.items() if not path or path == src
                      for n, line in enumerate(text.splitlines(), 1)
                      if re.search(r"\b(?:fn|function|int)\s+" + re.escape(name) + r"\s*\(", line, re.I)]
        if len(candidates) != 1:
            raise ValueError((name, candidates))
        return candidates[0]
    if lang in {"C", "C++", "Objective-C", "Objective-C++"}:
        yield from clang(files, folder)
    elif lang == "Swift":
        for caller, target in re.findall(r'location=Ledger.swift:(\d+):.*?decl="[^"]*\.charge@Ledger.swift:(\d+):', raw):
            yield f"{file}:{caller}", f"{file}:{target}"
    elif lang == "Scala":
        methods = re.findall(r"^  public int (\w+)\([^\n]*\n    descriptor: (\S+)(.*?)    LineNumberTable:\s+line (\d+):", raw, re.M|re.S)
        defs = {(n,d):f"{file}:{line}" for n,d,_,line in methods}
        for name, desc, body, _ in methods:
            for target, signature in re.findall(r"// Method (\w+):(\S+)", body):
                yield defs[name,desc], defs[target,signature]
    elif lang == "Rattle":
        for src, dst in rattle_calls(raw):
            yield lookup(src), lookup(dst)
    elif lang == "Blood":
        for result in map(json.loads, raw.splitlines()):
            for caller in result["callers"]:
                if caller["depth"] == 1:
                    yield f"{file}:{caller['line']}", lookup(result["binding"].split(".")[-1])
    elif lang == "Dart":
        body = re.search(r"(?s)_::_quote .*?\n(.*?)\*\*\* END CFG", raw)[1]
        for target in re.findall(r"StaticCall:\d+\( (\w+)<", body):
            yield lookup("quote"), lookup(target)
    elif lang == "Zig":
        for src, body in re.findall(r"(?ms)^define [^\n]+@(quote|refund)\(.*?\{(.*?)^\}", raw):
            for mod, name in re.findall(r"call .*?@(\w+)\.(\w+)\(", body):
                yield lookup(src), lookup(name, mod + ".zig")
    elif lang == "Solidity":
        methods = next(n for n in json.loads(raw)["nodes"] if n["nodeType"] == "ContractDefinition")["nodes"]
        lines = {n["id"]: 1+files[file][:int(n["src"].split(":")[0])].count("\n") for n in methods}
        for method in methods:
            exp = method["body"]["statements"][0]["expression"]
            if exp["nodeType"] == "FunctionCall":
                yield f"{file}:{lines[method['id']]}", f"{file}:{lines[exp['expression']['referencedDeclaration']]}"
    elif lang == "Apex":
        doc = json.loads(raw)
        for site in doc["sites"]:
            caller = site["owner"]
            target, = [d for d in doc["methods"] if [d["path"]] == site["files"] and
                       d["name"] == site["call"].split("(")[0]]
            yield f"{caller['path']}:{caller['line']}", f"{target['path']}:{target['line']}"
    elif lang == "Pascal":
        for name, body in re.findall(r"(?ms)^[0-9a-f]+ <P\$LEDGER_\$\$_(\w+)\$[^\n]*\n(.*?)^$", raw):
            for target in re.findall(r"R_\w+\s+P\$LEDGER_\$\$_(\w+)\$", body):
                yield lookup(name), lookup(target)
    elif lang == "QML":
        if "qml: RESULT 24" not in raw:
            raise ValueError("unexpected QML response")
        for trace in raw.split("onCompleted (")[:-1]:
            frames = re.findall(r"^(\w+) \(file:.*Ledger.qml:(\d+)\)", trace, re.M)
            for (_, dst), (_, src) in zip(frames, frames[1:]):
                yield f"{file}:{src}", f"{file}:{dst}"
    else:
        raise ValueError(lang)


def compare(lang, compiled, graph):
    if any(json.loads((d / "sources.json").read_text()) != FILES[lang] for d in [compiled,graph]):
        raise ValueError("fixture bytes changed")
    expected = sorted(set(native(lang, compiled)))
    count = 3 if lang in {"Blood","Pascal","QML"} else 2
    if len(expected) != count:
        raise ValueError(f"incomplete reference {expected}")
    callers = {a for a,_ in expected}
    row = dict(language=lang, expected=expected, sha256={})
    for route in ["old","repeat","next"]:
        raw = (graph / (route+".ndjson")).read_bytes()
        row["sha256"][route] = hashlib.sha256(raw).hexdigest()
        rows = [json.loads(line) for line in raw.splitlines()]
        summary = rows[-1]
        if summary.get("record_type") != "summary" or summary.get("partial_failures") or lang not in summary["languages"]:
            raise ValueError(f"incomplete snapshot {summary}")
        symbols = {s["id"]:f"{s['file_path']}:{s['start_line']}" for s in rows
                   if s.get("record_type") == "symbol" and s["language"] == lang}
        counts = Counter(symbols.values())
        if any(counts[loc]!=1 for loc in callers):
            raise ValueError("caller locations are absent or ambiguous")
        actual = sorted((symbols[r["from_id"]],symbols.get(r["to_id"],r["to_id"])) for r in rows
                        if r.get("type") == "CALLS" and symbols.get(r["from_id"]) in callers)
        row[route] = actual
        row[route+"_correct"] = actual == expected
    row["ordered_match"] = row["sha256"]["old"] == row["sha256"]["next"]
    row["stable_old"] = row["sha256"]["old"] == row["sha256"]["repeat"]
    row["status"] = "pass" if row["stable_old"] and row["next_correct"] else "difference"
    return row


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--language", choices=FILES, action="append")
    args = parser.parse_args()
    bad = False
    for lang in args.language or FILES:
        try:
            report = compare(lang, (args.reference or args.out)/lang, args.out/lang)
        except (ValueError, OSError, KeyError, IndexError, TypeError) as exc:
            report = dict(language=lang,status="error",error=str(exc))
        print(json.dumps(report),flush=True)
        bad |= report["status"] != "pass"
    raise SystemExit(int(bad))
