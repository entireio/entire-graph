#!/usr/bin/env python3
"""Keep the Rust engine from gaining new unwrap or expect calls.

Usage: unwrap-allowlist.py check|update [--src DIR] [--list FILE]

The engine parses files from repositories it does not control, so a panic
there aborts a whole run. Existing `.unwrap()` and `.expect(` calls outside
tests are listed in rust/graph-core/unwrap-allowlist.txt as a count per file.
`check` fails when a file has more calls than its entry (a new call) or fewer
(a removed call the list still holds), so the list only shrinks. `update`
rewrites the list from the tree; run it after removing calls.

Comments, string and character literals, `#[cfg(test)]` and `#[test]` items,
and files declared as `#[cfg(test)] mod name;` are not counted. Standard
library only, so it runs wherever the engine builds.
"""
import argparse
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
SRC = ROOT / "rust/graph-core/src"
LIST = ROOT / "rust/graph-core/unwrap-allowlist.txt"
CALL = re.compile(r"\.\s*(?:unwrap\s*\(\s*\)|expect\s*\()")
TEST_ATTR = re.compile(r"#\s*\[\s*(?:test\s*\]|cfg\s*\(\s*(?:all\s*\(\s*)?test\b)")
TEST_MOD = re.compile(r"^\s*(?:#\s*\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;")
PATH_ATTR = re.compile(r'#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]')


def code_only(text):
    """The text with comments and literals blanked, keeping offsets."""
    out = list(text)
    i, n = 0, len(text)

    def blank(a, b):
        for k in range(a, b):
            if out[k] != "\n":
                out[k] = " "

    while i < n:
        c = text[i]
        if text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif text.startswith("/*", i):
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif (m := re.compile(r'b?r(#*)"').match(text, i)) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            end = '"' + m.group(1)
            j = text.find(end, m.end())
            j = n if j < 0 else j + len(end)
            blank(i, j)
            i = j
        elif c == '"' or (c == "b" and text.startswith('b"', i) and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_"))):
            j = i + (2 if c == "b" else 1)
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            blank(i, min(j + 1, n))
            i = j + 1
        elif c == "'":
            # A character literal, not a lifetime or label.
            if text.startswith("\\", i + 1):
                j = text.find("'", i + 2)
                j = n if j < 0 else j + 1
                blank(i, j)
                i = j
            elif i + 2 < n and text[i + 2] == "'":
                blank(i, i + 3)
                i += 3
            else:
                i += 1
        else:
            i += 1
    return "".join(out)


def skip_item(code, i):
    """Index just past the item that starts at i (a braced body or `;`)."""
    depth = 0
    while i < len(code):
        c = code[i]
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return i + 1
        elif c == ";" and depth == 0:
            return i + 1
        i += 1
    return i


def scan(text):
    """(calls outside tests, names of modules declared as test-only files)."""
    code = code_only(text)
    test_mods = []
    count, i = 0, 0
    for attr in TEST_ATTR.finditer(code):
        if attr.start() < i:
            continue
        count += len(CALL.findall(code, i, attr.start()))
        after = code.find("]", attr.end() - 1) + 1
        end = skip_item(code, after)
        item = code[after:end]
        if m := TEST_MOD.match(item):
            path = PATH_ATTR.search(text, after, end)
            test_mods.append(path.group(1) if path else m.group(1))
        i = end
    count += len(CALL.findall(code, i))
    return count, test_mods


def module_file(owner, name, src):
    """The file a `mod name;` in owner refers to."""
    if name.endswith(".rs"):
        return (owner.parent / name).resolve()
    base = owner.parent if owner.name in ("lib.rs", "main.rs", "mod.rs") else owner.with_suffix("")
    for candidate in (base / f"{name}.rs", base / name / "mod.rs"):
        if candidate.exists():
            return candidate.resolve()
    return None


def counts(src):
    """Calls outside tests per file, relative to src."""
    scanned = {p.resolve(): scan(p.read_text(encoding="utf-8")) for p in sorted(src.rglob("*.rs"))}
    # Files declared as test-only modules, and every module below them.
    pending = [t for path, (_, mods) in scanned.items() for name in mods
               if (t := module_file(path, name, src))]
    tests = set()
    while pending:
        path = pending.pop()
        if path in tests:
            continue
        tests.add(path)
        text = path.read_text(encoding="utf-8")
        for m in re.finditer(r"(?m)^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+([A-Za-z_]\w*)\s*;", code_only(text)):
            if child := module_file(path, m.group(1), src):
                pending.append(child)
    root = src.resolve()
    return {path.relative_to(root).as_posix(): count
            for path, (count, _) in scanned.items() if count and path not in tests}


def read_list(path):
    entries = {}
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        count, _, name = line.partition(" ")
        if not count.isdigit() or not name:
            sys.exit(f"{path}:{number}: expected '<count> <file>'")
        entries[name] = int(count)
    return entries


def write_list(path, found):
    lines = [
        "# unwrap and expect calls outside tests in rust/graph-core/src, per file.",
        "# Generated by scripts/unwrap-allowlist.py update; the list only shrinks.",
        "# `check` prints the total; it is not stored here, so changes to different",
        "# files never both rewrite the same line.",
    ]
    lines += [f"{count} {name}" for name, count in sorted(found.items())]
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("action", choices=["check", "update"])
    parser.add_argument("--src", type=Path, default=SRC)
    parser.add_argument("--list", type=Path, default=LIST)
    args = parser.parse_args()
    found = counts(args.src)
    if args.action == "update":
        write_list(args.list, found)
        print(f"{sum(found.values())} calls in {len(found)} files")
        return
    listed = read_list(args.list)
    problems = []
    for name in sorted(set(found) | set(listed)):
        have, allowed = found.get(name, 0), listed.get(name, 0)
        if have > allowed:
            problems.append(f"{name}: {have} unwrap/expect calls, {allowed} allowed; "
                            "handle the missing case instead of adding a call")
        elif have < allowed:
            problems.append(f"{name}: {have} unwrap/expect calls, the list allows {allowed}; "
                            "run `python3 scripts/unwrap-allowlist.py update` so the list shrinks")
    if problems:
        sys.exit("\n".join(problems))
    print(f"unwrap allow-list holds: {sum(found.values())} calls in {len(found)} files")


if __name__ == "__main__":
    main()
