"""Check isolated semantic references against two fresh old snapshots and one routed snapshot."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

if __package__:
    from .fixtures import CASES
    from .native import references
else:
    from fixtures import CASES
    from native import references

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from updates import environment, run


def digest(data):
    return hashlib.sha256(data).hexdigest()


def projected(data, language, callers, relation, symbol_key=None):
    rows = list(map(json.loads, data.splitlines()))
    if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
        raise ValueError(f"incomplete {language} snapshot: {rows[-1]}")
    if symbol_key is None:
        def symbol_key(row):
            return row["name"] if row["language"] == language else None
    symbols = {r["id"]: name for r in rows if r.get("record_type") == "symbol"
               and (name := symbol_key(r)) is not None}
    if relation == "DEFINES":
        symbols.update({r["id"]: r["path"] for r in rows if r.get("record_type") == "file"})
    if any(list(symbols.values()).count(caller) != 1 for caller in callers):
        raise ValueError(f"missing or ambiguous {language} callers: {symbols}")
    # Keep duplicates and unresolved targets. Compare only this named relation,
    # while the separate raw digest gate covers every byte of every record.
    return [(symbols[r["from_id"]], symbols.get(r["to_id"], r["to_id"])) for r in rows
            if r.get("record_type") == "relation" and r["type"] == relation
            and symbols.get(r["from_id"]) in callers]


def check(bin_dir, root, env, language, case, expected, relation="CALLS", symbol_key=None):
    repo = root / "project"
    run(env, "git", "-C", repo, "init", "-q", "--template=", "--object-format=sha1")
    run(env, "git", "-C", repo, "add", "-f", ".")
    run(env, "git", "-C", repo, "commit", "-qm", case)
    tree = run(env, "git", "-C", repo, "rev-parse", "HEAD^{tree}").decode().strip()
    cmd = (bin_dir / "entire-graph", "snapshot", "--repo", repo, "--format", "ndjson",
           "--workers", "2", "--profile", "full", "--no-cache")
    rows = {}
    for route in ("old", "repeat", "next"):
        rows[route] = run(dict(env, ENTIRE_GRAPH_NEXT="all" if route == "next" else "off"), *cmd)
        header = json.loads(rows[route].split(b"\n", 1)[0])
        if header.get("tree") != tree:
            raise ValueError("snapshot used another tree")
        if route == "repeat" and rows["old"] != rows["repeat"]:
            raise ValueError(f"unstable old output for {language} {case}")
    callers = {owner for owner, _ in expected}
    old, new = (projected(rows[k], language, callers, relation, symbol_key) for k in ("old", "next"))
    # Compiler traversal order is independent of stream order.
    return dict(case=case, tree=tree, relation=relation, expected=expected, old=old,
                next=new, sha256={k: digest(v) for k, v in rows.items()},
                ordered_match=rows["next"] == rows["old"],
                old_correct=sorted(old) == sorted(expected), next_correct=sorted(new) == sorted(expected))


def macro_case(bin_dir, root, env, macro):
    src = root / "project/src"
    src.mkdir(parents=True)
    (src / "lib.rs").write_text("""pub struct Cup {}
impl Cup { pub fn make() -> Cup { Cup {} } pub fn sip(&self) {} }
pub mod client;
pub mod extra;
""")
    if macro == "discard":
        # A real call outside the argument keeps the negative check from
        # passing on a missing caller or an empty body.
        client = """use crate::Cup;
pub fn test_it() {
    macro_rules! dbg { ($arg:expr) => { () } }
    dbg!(Cup::make().sip());
    Cup::make();
}
"""
    else:
        client = """use crate::Cup;
pub fn test_it() { dbg!(Cup::make().sip()); }
"""
    (src / "client.rs").write_text(client)
    (src / "extra.rs").write_text("pub fn spare() { macro_rules! " + macro + " { () => {} } }\n")
    proc = subprocess.run(["rustc", "--edition=2021", "--crate-type=lib", "--emit=mir",
                           "-o", "-", "src/lib.rs"], cwd=src.parent, env=env,
                          capture_output=True, text=True, check=True)
    body = re.search(r"^fn test_it\(\).*?^}", proc.stdout, re.MULTILINE | re.DOTALL)
    if not body:
        raise ValueError("rustc did not emit MIR for test_it")
    calls = re.findall(r"^\s*_\d+ = Cup::(\w+)\(.*?\) ->", body[0], re.MULTILINE)
    if not calls:
        raise ValueError("no Cup methods found in test_it MIR")
    result = check(bin_dir, root, env, "Rust", "local macro " + macro,
                   [("test_it", target) for target in calls])
    result["mir"] = [line.strip() for line in body[0].splitlines() if " = Cup::" in line]
    result["diagnostics"] = proc.stderr.splitlines()
    return result


def inspect(bin_dir, language, result):
    name, _, source = CASES[language]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        env = environment(bin_dir / "standalone-graph", root)
        for key in ("NODE_OPTIONS", "NODE_PATH", "RUBYOPT", "PERL5OPT", "LUA_INIT", "RUSTC_WRAPPER"):
            env.pop(key, None)
        env.update(CARGO_NET_OFFLINE="true", RUSTUP_NO_UPDATE_CHECK="1", GOSUMDB="off")
        file = root / "project" / name
        file.parent.mkdir()
        file.write_text(source)
        expected = list(references(language, file, env))
        if (len(expected) != 2 or len({a for a, _ in expected}) != 2
                or len({b for _, b in expected}) != 2):
            raise ValueError(f"expected two distinct compiler references, got {expected}")
        relation = "USES_TYPE" if language == "Protocol Buffers" else "CALLS"
        result.append(check(bin_dir, root, env, language, "direct", expected, relation))
        if language == "Rust":
            for macro in ("xyz", "dbg", "discard"):
                result.append(macro_case(bin_dir, root / macro, env, macro))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--language", action="append", choices=CASES)
    args = parser.parse_args()
    ok = True
    for language in dict.fromkeys(args.language or CASES):
        row = dict(language=language, reference=CASES[language][1], checks=[])
        try:
            inspect(args.bin_dir.resolve(), language, row["checks"])
            clean = all(c["ordered_match"] and c["old_correct"] and c["next_correct"]
                        for c in row["checks"])
            row["status"] = "pass" if clean else "difference"
        except (OSError, subprocess.SubprocessError, ValueError) as exc:
            row.update(status="unavailable" if isinstance(exc, FileNotFoundError) else "error",
                       error=str(exc))
            if isinstance(exc, subprocess.CalledProcessError):
                row["stderr"] = (exc.stderr or b"")[-1500:].decode(errors="replace") if isinstance(
                    exc.stderr, bytes) else exc.stderr
        print(json.dumps(row), flush=True)
        ok &= row["status"] == "pass"
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
