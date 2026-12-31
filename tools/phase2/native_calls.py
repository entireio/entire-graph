"""Run isolated compiler queries over generated examples. Never mount a checkout."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import tempfile

from oracles.check import check
from updates import environment


# The target name is changed together with the call in the second revision.
PROGRAMS = {
    "Blood": ("blood", "lib.blood", "Blood caller index", """namespace ledger

pub fn east(n: i32) -> i32 { n + 1 }

pub fn pickup(n: i32) -> i32 { east(n) }
""", """export PATH=/opt/blood:$PATH
blood new --lib ledger >/dev/null
mv lib.blood ledger
cd ledger
blood check >&2
blood --json show --callers TARGET"""),
    "PHP": ("tools", "probe.php", "Zend INIT_FCALL", """<?php
function east($n) { return $n+1; }
function pickup($n) { return east($n); }
""", """php -d opcache.enable_cli=1 -d opcache.file_update_protection=0 \
-d opcache.opt_debug_level=0x10000 probe.php 2>&1"""),
    "Dart": ("dart", "probe.dart", "Dart VM StaticCall", """int east(int n) => n + 1;
int pickup(int n) => east(n);
void main() { print(pickup(10)); }
""", """dart --disable-analytics >/dev/null
dart compile kernel probe.dart >&2
dart --disable-dart-dev --print-flow-graph --print-flow-graph-filter=pickup probe.dart 2>&1"""),
    "Zig": ("extras", "probe.zig", "Zig LLVM IR", """fn east(n: i32) i32 { return n + 1; }
export fn pickup(n: i32) i32 { return east(n); }
""", """/opt/toolkit/bin/python -m ziglang build-obj probe.zig -femit-llvm-ir=probe.ll
cat probe.ll"""),
    "DreamMaker": ("dm", "probe.dm", "OpenDream global procedures and missing-proc diagnostic", """/proc/east(n)
    return n + 1
/proc/pickup(n)
    return east(n)
""", """compile() { dotnet /opt/DMCompiler_linux-x64/DMCompiler.dll probe.dm; }
compile >&2
cat probe.json
echo
# Removing the definition must make the same invocation fail to bind.
sed -i '1,2d' probe.dm
if compile >diagnostic 2>&1; then exit 1; fi
cat diagnostic"""),
}


def native(language, image, filename, source, script):
    # All paths, program texts and commands are controlled by this file.
    cmd = ["docker", "run", "--network", "none", "--pull=never", "--rm", "-i",
           image, "sh", "-ec", f"cd /tmp\ncat > {filename}\n{script}"]
    result = subprocess.run(cmd, input=source, text=True, capture_output=True, timeout=120)
    if result.returncode:
        raise ValueError((result.stderr + result.stdout)[-800:])
    data = result.stdout
    if language == "Blood":
        report = json.loads(data)
        pairs = [(row["binding"].split(".")[-1], report["binding"].split(".")[-1])
                 for row in report["callers"] if row["depth"] == 1]
    elif language == "DreamMaker":
        table, error = data.split("\n", 1)
        procs = {p["Name"] for p in json.loads(table)["Procs"] if p.get("Bytecode")}
        target = re.search(r'OD0404 at probe.dm:2:\d+: .*proc named "(\w+)"', error)
        if not target or not {"pickup", target[1]} <= procs:
            raise ValueError("no independently bound procedure")
        pairs = [("pickup", target[1])]
    else:
        caller, pattern = {
            "PHP": (r"(?ms)^pickup:\n(.+?)\n(?:\n|\Z)", r'INIT_FCALL .*string\("(\w+)"\)'),
            "Zig": (r"(?ms)^define [^\n]+@pickup\(.*?\{(.*?)^\}", r"call .*?@probe\.(\w+)\("),
            "Dart": (r"(?s)_::_pickup .*?\n(.*?)\*\*\* END CFG", r"StaticCall:\d+\( (\w+)<"),
        }[language]
        body = re.search(caller, data)
        if not body:
            raise ValueError(f"missing compiled pickup function in {data[:120]}")
        pairs = [("pickup", target) for target in re.findall(pattern, body[1])]
    if len(pairs) != 1:
        raise ValueError(f"unexpected independent caller set {pairs}")
    return pairs


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image-prefix", required=True)
    parser.add_argument("--language", choices=PROGRAMS, action="append")
    args = parser.parse_args()
    binary = args.bin_dir.resolve()
    okay = True
    for language in args.language or PROGRAMS:
        suffix, filename, reference, template, command = PROGRAMS[language]
        image = "dart:stable" if suffix == "dart" else f"{args.image_prefix}:{suffix}"
        row = dict(language=language, reference=reference, checks=[])
        try:
            for case, target in (("original", "east"), ("rename", "west")):
                source = template.replace("east", target)
                expected = native(language, image, filename, source, command.replace("TARGET", target))
                if expected != [("pickup", target)]:
                    raise ValueError(f"compiler did not resolve the intended target {expected}")
                with tempfile.TemporaryDirectory() as tmp:
                    root = Path(tmp).resolve()
                    repo = root / "project"
                    repo.mkdir()
                    (repo / filename).write_text(source)
                    env = environment(binary / "standalone-graph", root)
                    row["checks"].append(check(binary, root, env, language, case, expected))
            row["status"] = "pass" if all(x["next_correct"] for x in row["checks"]) else "difference"
        except (OSError, ValueError, subprocess.SubprocessError) as exc:
            row.update(status="error", error=str(exc))
        print(json.dumps(row), flush=True)
        okay &= row["status"] == "pass"
    return 0 if okay else 1


if __name__ == "__main__":
    raise SystemExit(main())
