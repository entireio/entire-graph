"""Compare generated MATLAB files with McLab Tamer's interprocedural call graph.

Provide a locally built McLabCore.jar and a local JDK 17 image with tar. This
uses an independent MATLAB compiler frontend, without a MathWorks runtime.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile

from compiled import snapshots


BRIDGE = """import java.util.List;
import natlab.tame.TamerTool;
import natlab.tame.classes.reference.PrimitiveClassReference;
import natlab.toolkits.filehandling.GenericFile;
import natlab.toolkits.path.FileEnvironment;

class Bindings {
    public static void main(String[] args) {
        var env = new FileEnvironment(GenericFile.create("/tmp/probe.m"));
        var graph = TamerTool.getSimpleCallgraphFromClassReferences(
            env, List.of(PrimitiveClassReference.DOUBLE));
        for (var node : graph.getAnalysis().getNodeList()) {
            var caller = node.getFunction().getName();
            System.out.println("VISIT " + caller);
            for (var site : node.getAllCallsites().values())
                for (var target : site.getCalls().values())
                    System.out.println("CALL " + caller + " " + target.getFunction().getName());
        }
    }
}
"""

DIRECT = """function result = probe(value)
  a = pickup(value);
  b = deliver(value);
  result = a + b;
end
function y = east(x)
  y = x + 1;
end
function y = west(x)
  y = x + 2;
end
function y = pickup(value)
  y = east(value);
end
function y = deliver(value)
  y = west(value);
end
"""


def fixtures():
    root = [("probe", "pickup"), ("probe", "deliver")]
    yield "direct", DIRECT, root + [("pickup", "east"), ("deliver", "west")]
    yield "rename", DIRECT.replace("east", "north"), root + [("pickup", "north"), ("deliver", "west")]
    redirected = DIRECT.replace("east(value)", "west(value)").replace("deliver(value)\n  y = west(value)",
                                                                      "deliver(value)\n  y = east(value)")
    yield "redirect", redirected, root + [("pickup", "west"), ("deliver", "east")]
    # The parameter now shadows the local function. MATLAB uses parentheses
    # for both indexing and invocation, so syntax alone cannot decide this.
    indexed = DIRECT.replace("pickup(value)\n  y = east(value)", "pickup(east)\n  y = east(1)")
    yield "index", indexed, root + [("deliver", "west")]


def analyze(image, jar, source, intended):
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w") as files:
        for name, content in (("McLabCore.jar", jar), ("Bindings.java", BRIDGE.encode()),
                              ("probe.m", source.encode())):
            member = tarfile.TarInfo(name)
            member.size = len(content)
            files.addfile(member, io.BytesIO(content))
    result = subprocess.run(
        ["docker", "run", "--rm", "-i", "--pull=never", "--network=none", "--workdir=/tmp",
         "--entrypoint=sh", image, "-ec", "tar -xf -; java -cp McLabCore.jar Bindings.java"],
        input=archive.getvalue(), capture_output=True, check=True, timeout=90)
    output = result.stdout.decode()
    visited = sorted(re.findall(r"^VISIT (\w+)$", output, re.MULTILINE))
    calls = sorted(re.findall(r"^CALL (\w+) (\w+)$", output, re.MULTILINE))
    # An empty/partial analysis must never count as a successful negative.
    if calls != sorted(intended) or visited != sorted({name for edge in intended for name in edge}):
        raise ValueError(f"unexpected Tamer graph: {output[-1000:]}")
    return calls, visited


def calls(data):
    rows = list(map(json.loads, data.splitlines()))
    if rows[-1].get("record_type") != "summary" or rows[-1].get("partial_failures"):
        raise ValueError(f"incomplete MATLAB snapshot: {rows[-1]}")
    names = {r["id"]: r["name"] for r in rows if r.get("record_type") == "symbol"
             and r["language"] == "MATLAB" and r["kind"] == "function"}
    # Keep duplicates and unknown endpoint IDs. Compare traversal order only
    # between graph runs, since Tamer uses its own call graph ordering.
    return sorted((names.get(r["from_id"], r["from_id"]), names.get(r["to_id"], r["to_id"]))
                  for r in rows if r.get("type") == "CALLS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--jar", type=Path, required=True)
    args = parser.parse_args()
    row = dict(language="MATLAB", reference="McLab Tamer interprocedural callsites, double input",
               vendor_runtime=False, checks=[])
    try:
        jar = args.jar.read_bytes()
        row["jar_sha256"] = hashlib.sha256(jar).hexdigest()
        for case, source, intended in fixtures():
            expected, visited = analyze(args.image, jar, source, intended)
            tree, rows = snapshots(args.bin_dir.resolve(), "probe.m", source, case)
            old, new = calls(rows["old"]), calls(rows["next"])
            row["checks"].append(dict(
                case=case, tree=tree, kind="CALLS", visited=visited, expected=expected,
                old=old, next=new, old_correct=old == expected, next_correct=new == expected,
                sha256={k: hashlib.sha256(v).hexdigest() for k, v in rows.items()},
                old_stable=rows["old"] == rows["repeat"], ordered_match=rows["old"] == rows["next"],
            ))
        clean = all(c["old_stable"] and c["ordered_match"] and c["old_correct"]
                    and c["next_correct"] for c in row["checks"])
        row["status"] = "pass" if clean else "difference"
    except (OSError, subprocess.SubprocessError, ValueError) as exc:
        row.update(status="error", error=str(exc))
        if isinstance(exc, subprocess.CalledProcessError):
            row["stderr"] = (exc.stderr or b"")[-1200:].decode(errors="replace")
    print(json.dumps(row))
    return 0 if row["status"] == "pass" else 1


if __name__ == "__main__":
    raise SystemExit(main())
