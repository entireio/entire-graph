"""Isolated native checks for interpreted languages and data formats.

Uses only generated fixtures in offline containers. The Octave case is a proxy
for a subset of MATLAB, and XML is checked at inventory granularity.
"""
import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import subprocess
import xml.etree.ElementTree as ET

from compiled import snapshots


@dataclass(frozen=True)
class Probe:
    filename: str
    reference: str
    source: str


SHELL = """east() {
  printf '%s %s\\n' CALLER CALLEE
}
west() {
  printf '%s %s\\n' CALLER CALLEE
}
pickup() {
  east
}
deliver() {
  west
}
"""

CASES = {
    "MATLAB": Probe("probe.m", "GNU Octave subfunctions", """function result = probe()
  result = [pickup(), deliver()];
end
function x = east()
  stack = dbstack();
  fprintf('%s %s\\n', stack(2).name, stack(1).name);
  x = 13;
end
function x = west()
  stack = dbstack();
  fprintf('%s %s\\n', stack(2).name, stack(1).name);
  x = 17;
end
function x = pickup()
  x = east();
end
function x = deliver()
  x = west();
end
"""),
    "Julia": Probe("probe.jl", "Julia lowered call expressions", """function east()
    return 13
end
function west()
    return 17
end
function pickup()
    return east()
end
function deliver()
    return west()
end
"""),
    "R": Probe("probe.r", "R function bodies", """east <- function() {
  13
}
west <- function() {
  17
}
pickup <- function() {
  east()
}
deliver <- function() {
  west()
}
"""),
    "GDScript": Probe("probe.gd", "Godot 3 script execution", """extends SceneTree
func east():
    return 13

func west():
    return 17

func pickup():
    return east()

func deliver():
    return west()

func _init():
    var values = {}
    for method in get_script().get_script_method_list():
        if method.name != "_init":
            values[method.name] = call(method.name)
    print("RESULT ", JSON.print(values))
    quit()
"""),
    "QML": Probe("Probe.qml", "Qt 5 QML execution", """import QtQml 2.12
QtObject {
    function east() { console.trace(); return 13 }
    function west() { console.trace(); return 17 }
    function pickup() { return east() }
    function deliver() { return west() }
    Component.onCompleted: {
        console.log("RESULT", JSON.stringify([pickup(), deliver()]))
        Qt.callLater(Qt.quit)
    }
}
"""),
    "HCL": Probe("probe.tf", "python-hcl2 parsed traversals", """variable "east" {
  default = "e"
}
variable "west" {
  default = "w"
}
output "pickup" {
  value = var.east
}
output "deliver" {
  value = var.west
}
"""),
    "CUE": Probe("probe.cue", "CUE exported fields", """package probe
east: 13
west: 17
pickup: east
deliver: west
"""),
    "YAML": Probe("probe.yaml", "PyYAML mapping keys", """east:
  code: 13
west:
  code: 17
"""),
    "XML": Probe("probe.xml", "libxml2 distinct element names", """<?xml version="1.0"?>
<east><item/></east>
"""),
    "Markdown": Probe("probe.md", "cmark heading tree", """# east

First direction.

## sunrise

Morning.

## west

Second direction.
"""),
    "SQL": Probe("probe.sql", "SQLite view read authorizer", """CREATE TABLE east (id INTEGER PRIMARY KEY);
CREATE TABLE west (id INTEGER PRIMARY KEY);
CREATE VIEW pickup AS SELECT id FROM east;
CREATE VIEW deliver AS SELECT id FROM west;
"""),
    "Gherkin": Probe("probe.feature", "Gherkin scenario AST", """Feature: Probe
  Scenario: east
    Given the sun is rising
  Scenario: west
    Given the sun is setting
"""),
    "Robot Framework": Probe("probe.robot", "Robot Framework keyword execution", """*** Test Cases ***
Probe
    Pickup
    Deliver

*** Keywords ***
East
    No Operation
West
    No Operation
Pickup
    East
Deliver
    West
"""),
    "Bash": Probe("probe.sh", "Bash function execution", "#!/usr/bin/env bash\n" +
                  SHELL.replace("CALLER", '"${FUNCNAME[1]}"').replace("CALLEE", '"${FUNCNAME[0]}"')),
    "Zsh": Probe("probe.zsh", "Zsh function execution", "#!/usr/bin/env zsh\n" +
                 SHELL.replace("CALLER", '"$funcstack[2]"').replace("CALLEE", '"$funcstack[1]"')),
}

# Reference commands receive a single generated source file in an empty
# container workspace. No host repository or compiler output is mounted.
COMMANDS = {
    "MATLAB": """octave-cli -q --eval 'probe();'""",
    "Julia": """julia --startup-file=no -e '
include("probe.jl")
for f in (pickup, deliver), ex in only(code_lowered(f, ())).code
    if ex isa Expr && ex.head === :call
        println(nameof(f), " ", ex.args[1].name)
    end
end'""",
    "R": """Rscript --vanilla -e '
source("probe.r")
for (n in c("pickup","deliver")) {
    expr <- body(get(n))[[2]]
    stopifnot(is.call(expr), is.function(get(as.character(expr[[1]]))))
    cat(n, as.character(expr[[1]]), "\\n")
}'""",
    "Bash": """bash --norc -c 'source ./probe.sh; pickup; deliver'""",
    "Zsh": """zsh -f -c 'source ./probe.zsh; pickup; deliver'""",
    "QML": """QT_QPA_PLATFORM=offscreen QT_QUICK_BACKEND=software \
/usr/lib/qt5/bin/qmlscene Probe.qml 2>&1""",
    "GDScript": "godot3-server --no-window --script probe.gd",
    "HCL": "/opt/toolkit/bin/hcl2tojson probe.tf",
    "CUE": "cue export probe.cue",
    "YAML": """python3 -c 'import json, yaml; print(json.dumps(list(yaml.safe_load(open("probe.yaml")))))'""",
    # Graph inventories each qualified element name once, including children.
    "XML": """n=$(xmllint --xpath 'count(//*)' probe.xml)
for i in $(seq 1 "$n"); do
    xmllint --xpath "name((//*)[$i])" probe.xml
    echo
done""",
    "Markdown": "cmark --to xml probe.md",
    "SQL": """python3 - <<'END'
import sqlite3
db = sqlite3.connect(":memory:")
db.executescript(open("probe.sql").read())
def trace(action, name, column, database, owner):
    if action == sqlite3.SQLITE_READ and owner and name:
        print(owner, name)
    return sqlite3.SQLITE_OK
db.set_authorizer(trace)
for view in ("pickup", "deliver"):
    db.execute("SELECT id FROM " + view)
END""",
    "Gherkin": """ /opt/toolkit/bin/python - <<'END'
import json
from gherkin.parser import Parser
f = Parser().parse(open("probe.feature").read())["feature"]
print(json.dumps([[f["name"], c["scenario"]["name"]] for c in f["children"]]))
END""",
    "Robot Framework": """/opt/toolkit/bin/robot --log NONE --report NONE --console quiet probe.robot
cat output.xml""",
}


def native(image, language, probe, source):
    cmd = ["docker", "run", "-i", "--rm", "--pull=never", "--network=none", "--workdir=/tmp",
           "--entrypoint=sh", image, "-ec", f"cat > {probe.filename}\n{COMMANDS[language]}"]
    out = subprocess.run(cmd, input=source.encode(), capture_output=True, check=True,
                         timeout=90).stdout.decode()
    if language == "XML":
        return {"element": list(dict.fromkeys(out.split()))}
    if language == "YAML":
        return {"section": json.loads(out)}
    if language == "CUE":
        return {"field": list(json.loads(out))}
    if language == "Markdown":
        stack, pairs = [], []
        for h in ET.fromstring(out).findall(".//{*}heading"):
            depth = int(h.attrib["level"])
            name = "".join(n.text for n in h.findall("{*}text"))
            while stack and depth <= stack[-1][0]:
                stack.pop()
            if stack:
                pairs.append((stack[-1][1], name))
            stack.append((depth, name))
        return {"CONTAINS": pairs}
    if language == "Gherkin":
        return {"CONTAINS": [tuple(p) for p in json.loads(out)]}
    if language == "Robot Framework":
        result = ET.fromstring(out)
        return {"CALLS": [(k.attrib["name"], sub.attrib["name"])
                          for k in result.findall(".//kw") if k.attrib["name"] in ("Pickup", "Deliver")
                          for sub in k.findall("kw")]}
    if language == "HCL":
        data = json.loads(out)
        names = {name.strip('"') for block in data["variable"] for name in block}
        pairs = []
        for block in data["output"]:
            for owner, attrs in block.items():
                match = re.fullmatch(r"\$\{var\.(\w+)\}", attrs["value"])
                if match and match[1] in names:
                    pairs.append((owner.strip('"'), match[1]))
        return {"RESOURCE_DEPENDS_ON": pairs}
    if language == "QML":
        frames = re.findall(r"^(\w+) \(file:.*Probe.qml:", out, re.MULTILINE)
        calls = [(b, a) for a, b in zip(frames, frames[1:]) if b in ("pickup", "deliver")]
        if json.loads(out.split("RESULT ", 1)[-1]) != [13, 17]:
            raise ValueError("QML return values did not reach their callers")
        return {"CALLS": calls, "DATA_FLOWS": [(b, a) for a, b in calls]}
    if language == "GDScript":
        # The Debian release build has no stack introspection. Identify a
        # leaf by its distinct return value in these direct forwarding bodies.
        values = json.loads(out.split("RESULT ", 1)[-1])
        callers = {key: values.pop(key) for key in ("pickup", "deliver")}
        targets = {v: k for k, v in values.items()}
        if len(targets) != 2 or sorted(callers.values()) != sorted(targets):
            raise ValueError("ambiguous Godot results")
        return {"CALLS": [(caller, targets[value]) for caller, value in callers.items()]}
    relation = "USES_TYPE" if language == "SQL" else "CALLS"
    return {relation: re.findall(r"^(\w+) (\w+)\s*$", out, re.MULTILINE)}


def project(data, language, relation, expected, filename=None):
    rows = list(map(json.loads, data.splitlines()))
    if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
        raise ValueError(f"incomplete {language} snapshot: {rows[-1]}")
    tier = rows[-1]["language_tiers"][language]
    if not any(r.get("record_type") == "file" and r["language"] == language
               and r["path"] == (filename or CASES[language].filename) for r in rows):
        raise ValueError("missing inventory entry")
    symbols = {r["id"]: r["name"] for r in rows
               if r.get("record_type") == "symbol" and r["language"] == language}
    if relation.islower():
        result = [r["name"] for r in rows if r.get("record_type") == "symbol"
                  and r["language"] == language and r["kind"] == relation]
    else:
        index = 1 if relation == "DATA_FLOWS" else 0
        callers = {pair[index] for pair in expected}
        result = []
        for r in rows:
            if r.get("record_type") != "relation" or r["type"] != relation:
                continue
            pair = tuple(symbols.get(r[key], r[key]) for key in ("from_id", "to_id"))
            if pair[index] in callers:
                result.append(pair)
    return tier, result


def probe_cases(bin_dir, language, image, row):
    probe = CASES[language]
    renamed = probe.source.replace("east", "north").replace("East", "North")
    original = {}
    for case, source in (("original", probe.source), ("rename", renamed)):
        native_results = native(image, language, probe, source)
        tree, data = snapshots(bin_dir, probe.filename, source, case)
        for relation, expected in native_results.items():
            count = {"XML": 2, "CUE": 4}.get(language, 2)
            if len(set(expected)) != count or len(expected) != count:
                raise ValueError(f"unexpected native {relation} result: {expected}")
            if case == "original":
                original[relation] = expected
            elif sorted(original[relation]) == sorted(expected):
                raise ValueError(f"native rename had no effect on {relation}")
            tier, old = project(data["old"], language, relation, expected)
            new_tier, new = project(data["next"], language, relation, expected)
            if tier != new_tier:
                raise ValueError("route changed language tier")
            row["tier"] = tier
            row["checks"].append(dict(
                case=case, tree=tree, relation=relation if relation.isupper() else "symbol",
                kind=relation if relation.islower() else None, expected=expected, old=old, next=new,
                sha256={k: hashlib.sha256(v).hexdigest() for k, v in data.items()},
                old_stable=data["old"] == data["repeat"], ordered_match=data["old"] == data["next"],
                old_correct=sorted(old) == sorted(expected), next_correct=sorted(new) == sorted(expected),
            ))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path.cwd())
    parser.add_argument("--image", required=True, help="local Docker image with Debian tools")
    parser.add_argument("--cue-image", help="defaults to the :cue tag of --image")
    parser.add_argument("--julia-image", default="julia:1.11-alpine")
    parser.add_argument("--language", action="append", choices=CASES)
    args = parser.parse_args()
    images = {"CUE": args.cue_image or args.image.rsplit(":", 1)[0] + ":cue",
              "Julia": args.julia_image}
    ok = True
    for language in dict.fromkeys(args.language or CASES):
        row = dict(language=language, reference=CASES[language].reference, checks=[],
                   proxy=language == "MATLAB")
        try:
            probe_cases(args.bin_dir.resolve(), language, images.get(language, args.image), row)
            clean = all(c["old_stable"] and c["ordered_match"] and c["old_correct"]
                        and c["next_correct"] for c in row["checks"])
            row["status"] = "pass" if clean else "difference"
            if clean and row["proxy"]:
                row["status"] = "partial"
        except (OSError, subprocess.SubprocessError, ValueError, ET.ParseError, KeyError) as exc:
            unavailable = isinstance(exc, FileNotFoundError)
            if isinstance(exc, subprocess.CalledProcessError):
                unavailable = exc.returncode in (125, 127)
                row["stderr"] = (exc.stderr or b"")[-1200:].decode(errors="replace")
                row["stdout"] = (exc.stdout or b"")[-800:].decode(errors="replace")
            row.update(status="unavailable" if unavailable else "error", error=str(exc))
        print(json.dumps(row), flush=True)
        ok &= row["status"] in ("pass", "partial")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
