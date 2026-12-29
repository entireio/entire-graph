"""Compare format-specific structure and bindings against local reference tools."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
import subprocess
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from compiled import snapshots
from data_oracles import CASES, native, project
from oracles.native import references


def fixtures():
    yield "Protocol Buffers", "oneof", """syntax = "proto3";
message Stock { int64 id = 1; }
message Order { int64 id = 1; }
message Basket {
  oneof row {
    Stock stock = 1;
    Order order = 2;
  }
}
"""
    yield "SQL", "nested-select", """CREATE TABLE Stock (id INTEGER PRIMARY KEY);
CREATE TABLE Orders (id INTEGER PRIMARY KEY);
CREATE VIEW pickup AS SELECT id FROM Stock WHERE id IN (SELECT id FROM Orders);
CREATE VIEW deliver AS SELECT id FROM "Orders";
"""
    yield "Markdown", "containers", """# Catalog

> ## Stock
>
> ### Basket

    # literal

## Orders
"""
    yield "YAML", "flow-map", """{Stock: [a, b], Order: {id: 11}, "key: 2": 3}
"""
    yield "CUE", "embedded-field", """package catalog
Stock: id: 7
Order: id: Stock.id
"""
    yield "XML", "qualified", """<p:catalog xmlns:p="urn:probe"><p:row/><row/></p:catalog>"""
    yield "HCL", "inline-output", """variable "Stock" { default = 1 }
variable "Order" { default = 2 }
output "picked" { value = var.Order }
output "other" { value = var.Stock }
"""
    for left, right in (("Stock", "Order"), ("Order", "Stock")):
        yield "Protocol Buffers", "repeated-" + left, f'''syntax = "proto3";
message Stock {{ string sku = 1; }}
message Order {{ int64 id = 1; }}
message Basket {{ repeated {left} rows = 1; }}
message Receipt {{ optional {right} row = 1; }}
'''
        yield "SQL", "join-" + left, f'''CREATE TABLE Stock (id INTEGER PRIMARY KEY);
CREATE TABLE Orders (id INTEGER PRIMARY KEY);
CREATE VIEW pickup AS SELECT s.id FROM Stock AS s JOIN Orders AS o ON s.id = o.id;
CREATE VIEW deliver AS SELECT id FROM {"Stock" if left == "Stock" else "Orders"} WHERE id > 0;
'''
        yield "HCL", "output-" + left, f'''variable "Stock" {{
  default = "1"
}}
variable "Order" {{
  default = "2"
}}
# A comment containing var.Decoy
output "picked" {{
  value = var.{left}
}}
output "other" {{
  value = var.{right}
}}
'''
        yield "CUE", "fields-" + left, f'''package catalog
#Row: {{id: int}}
_private: 7
{left}: #Row & {{id: _private}}
{right}: {{id: {left}.id}}
'''
        yield "YAML", "anchor-" + left, f'''defaults: &settings
  retry: 3
"{left}":
  <<: *settings
  label: |
    sample: hidden
{right}:
  retry: 4
'''
        yield "Markdown", "headings-" + left, f'''Catalog
=======

{left}
-----

```markdown
# Ignored
```

### Item

## {right}
'''
        yield "XML", "document-" + left, f'''<?xml version="1.0"?>
<!-- <example/> -->
<{left} xmlns="urn:catalog">
  <{right} id="42"/><Price/><Price/>
  <![CDATA[<fake/>]]>
</{left}>
'''


def xml_elements(image, source):
    # Include descendants and count each qualified name once, as Graph does.
    command = """cat > doc.xml
n=$(xmllint --xpath 'count(//*)' doc.xml)
for i in $(seq 1 "$n"); do
    xmllint --xpath "name((//*)[$i])" doc.xml
    echo
done"""
    output = subprocess.run(
        ["docker", "run", "--rm", "-i", "--network=none", "--pull=never", "--workdir=/tmp",
         "--entrypoint=sh", image, "-ec", command],
        input=source, text=True, capture_output=True, check=True, timeout=60,
    ).stdout
    return {"element": sorted(set(output.split()))}


def visible_paths(value, prefix=""):
    for label, child in value.items():
        path = prefix + label
        yield path
        if isinstance(child, dict):
            yield from visible_paths(child, path + ".")


def cue_fields(image, source):
    exported = subprocess.run(
        ["docker", "run", "--rm", "-i", "--network=none", "--pull=never",
         "--entrypoint=sh", image, "-ec", "cd /tmp; cat > probe.cue; cue export probe.cue"],
        input=source, text=True, capture_output=True, check=True, timeout=60,
    ).stdout
    return {"field": list(visible_paths(json.loads(exported)))}


def scoped_projection(data, language, relation, expected, filename):
    tier, actual = project(data, language, relation, expected, filename)
    if language in {"CUE", "Markdown"}:
        symbols = [r for r in map(json.loads, data.splitlines()) if r.get("record_type") == "symbol"]
        if language == "CUE":
            # Definitions and hidden fields are absent from the exported value.
            actual = [s["qualified_name"] for s in symbols if s["kind"] == "field"
                      and not s["qualified_name"].startswith(("#", "_"))]
        else:
            # A code fence is also contained, but is outside the heading tree.
            headings = {s["name"] for s in symbols if s["kind"] == "section"}
            actual = [(a, b) for a, b in actual if a in headings and b in headings]
    return tier, actual


def compare(args, task):
    language, case, source = task
    result = {"language": language, "case": case, "source": source}
    if language == "Protocol Buffers":
        filename = "catalog.proto"
        with TemporaryDirectory() as directory:
            path = Path(directory) / filename
            path.write_text(source)
            decisions = {"USES_TYPE": list(references(language, path, os.environ.copy()))}
    else:
        spec = CASES[language]
        filename = spec.filename
        image = args.cue_image if language == "CUE" else args.image
        if language == "XML":
            decisions = xml_elements(image, source)
        elif language == "CUE":
            decisions = cue_fields(image, source)
        else:
            decisions = native(image, language, spec, source)
    if language == "SQL" and case == "nested-select":
        # The SQLite reference accepts quoted mixed-case table names.
        # Preserve standard SQL semantics for files with no dialect signal.
        filename = "catalog.sqlite.sql"
    result["filename"] = filename
    tree, data = snapshots(args.bin_dir, filename, source, case)
    if data["old"] != data["repeat"]:
        raise ValueError(f"unstable baseline for {case}")
    result.update(tree=tree, ordered_match=data["old"] == data["next"],
                  sha256={k: sha256(v).hexdigest() for k, v in data.items()})
    checks = []
    for relation, expected in decisions.items():
        # SQLite reports several reads of a table for multiple referenced columns.
        # A graph dependency is a pair, independent of the number of column reads.
        if language == "SQL":
            expected = list(dict.fromkeys(expected))
        if len(expected) != {"XML": 3, "CUE": 4, "SQL": 3, "Markdown": 3, "YAML": 3}.get(language, 2):
            raise ValueError(f"unexpected independent result for {case}: {expected}")
        check = {"relation": relation, "reference": sorted(expected)}
        for route in ("old", "next"):
            tier, actual = scoped_projection(data[route], language, relation, expected, filename)
            result["tier"] = tier
            check[route] = sorted(actual)
            check[route + "_correct"] = check[route] == check["reference"]
        checks.append(check)
    result["checks"] = checks
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--cue-image", required=True)
    parser.add_argument("--language", action="append", choices=sorted({x[0] for x in fixtures()}))
    parser.add_argument("--jobs", type=int, default=3)
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve()
    cases = [x for x in fixtures() if not args.language or x[0] in args.language]
    good = True
    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        for result in pool.map(lambda task: compare(args, task), cases):
            print(json.dumps(result), flush=True)
            good &= all(c["next_correct"] for c in result["checks"])
    return 0 if good else 1


if __name__ == "__main__":
    raise SystemExit(main())
