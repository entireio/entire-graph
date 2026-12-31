"""Measure ordered caller-target pairs using independent offline language tools."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from fixtures import fixtures, idioms, WORKFLOW

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from hdl import elaborated
from updates import environment, run


def native(image, fixture, dest):
    if fixture.image == "local":
        cmd = [fixture.command, "-"]
    else:
        label = fixture.image if ":" in fixture.image else image + ":" + fixture.image
        script = f"set -e\ncd /tmp\ncat > {fixture.path}\n" + fixture.command
        cmd = ["docker", "run", "--pull", "never", "--rm", "-i", "--network", "none",
               "--cpus=1", "--entrypoint", "sh", label, "-c", script]
    proc = subprocess.run(cmd, input=fixture.source.encode(), capture_output=True, timeout=60)
    dest.write_bytes(proc.stdout)
    dest.with_suffix(".stderr").write_bytes(proc.stderr)
    proc.check_returncode()
    return proc.stdout


def dreammaker(image, fixture, dest):
    # The compiler accepts the full source. Removing a single global declaration
    # must yield an unbound-procedure diagnostic at each actual call to it.
    matches = list(re.finditer(r"^/proc/(\w+)", fixture.source, re.M))
    owners = {}
    for at, line in enumerate(fixture.source.splitlines(), 1):
        if line.startswith("/proc/"):
            name = line[6:-2]
        owners[at] = name
    commands = [fixture.command]
    for i, match in enumerate(matches):
        if match[1] in ("checkout", "cancelled"):
            continue
        begin = fixture.source[:match.start()].count("\n") + 1
        end = fixture.source[:matches[i + 1].start()].count("\n")
        commands.extend([f"sed '{begin},{end}s/.*//' original > probe.dm",
                         f"if {fixture.command}; then exit 1; fi"])
    commands.insert(0, "cp probe.dm original")
    output = native(image, fixture._replace(command="\n".join(commands)), dest)
    return {(owners[int(line)], target) for line, target in
            re.findall(r'OD0404 at probe.dm:(\d+):\d+: .*proc named "(\w+)"', output.decode())}


def reference(image, language, fixture, dest):
    if language == "DreamMaker":
        pairs = dreammaker(image, fixture, dest)
    else:
        output = native(image, fixture, dest)
        if language == "Gherkin":
            observed = {tuple(json.loads(row)) for row in output.splitlines()}
            if len(observed) != 4:
                raise ValueError(f"incomplete Gherkin observation {observed}")
            return observed
        if language in ("Verilog", "SystemVerilog"):
            pairs = {(a.split(":")[-1], b.split(":")[-1])
                     for _, a, b, _ in elaborated(output, "checkout")}
        elif language == "ClojureScript":
            pairs = set()
            for name, code in re.findall(r"workflow\.probe\.(\w+) = \(function .*?\n(.*?)\n\}\);",
                                         output.decode(), re.S):
                for child in re.findall(r"workflow\.probe\.(\w+)\.call", code):
                    pairs.add((name, child))
        else:
            stack, pairs = [], set()
            for event, name in re.findall(r"@@([+-])([a-z]+)", output.decode()):
                if event == "+":
                    if stack:
                        pairs.add((stack[-1], name))
                    stack.append(name)
                elif not stack or stack.pop() != name:
                    raise ValueError("unbalanced exit " + name)
            if stack:
                raise ValueError("unterminated trace")
    # Fail if instrumentation, fixtures or compiler formats drift.
    if pairs != {(a, b) for a in WORKFLOW for b in WORKFLOW[a]}:
        raise ValueError(f"incomplete native observation {pairs}")
    return pairs


def compare(language, raw, truth):
    rows = [json.loads(line) for line in raw.splitlines()]
    files = [row["language"] for row in rows if row.get("record_type") == "file"]
    if files != [language]:
        raise ValueError(f"file classification {files}")
    symbols = [row for row in rows if row.get("record_type") == "symbol"]
    missing_symbols = []
    if language == "Gherkin":
        pairs = {(s["kind"], s["name"], s["start_line"]) for s in symbols
                 if s["kind"] in {"feature", "scenario"}}
    else:
        names = {s["id"]: s["name"].lower() for s in symbols if s["name"].lower() in WORKFLOW}
        missing_symbols = sorted(WORKFLOW.keys() - set(names.values()))
        relation = "CONSTRUCTS" if language in ("Verilog", "SystemVerilog") else "CALLS"
        pairs = {(names[row["from_id"]], names[row["to_id"]]) for row in rows
                 if row.get("type") == relation and row["from_id"] in names and row["to_id"] in names}
    return dict(tp=len(pairs & truth), fp=sorted(pairs - truth), fn=sorted(truth - pairs),
                missing_symbols=missing_symbols, failures=rows[0]["partial_failures"],
                digest=hashlib.sha256(raw).hexdigest())


def check(args, language, fixture):
    dest = args.out / language.replace(" ", "_")
    dest.mkdir(parents=True, exist_ok=True)
    (dest / fixture.path).write_text(fixture.source)
    truth = reference(args.image, language, fixture, dest / "native.out")
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        repo = root / "probe"
        repo.mkdir()
        env = environment(args.bin_dir / "standalone-graph", root)
        git = ["git", "-C", repo]
        run(env, *git, "init", "-q", "--template=", "--object-format=sha1")
        (repo / fixture.path).write_text(fixture.source)
        run(env, *git, "add", "-f", ".")
        run(env, *git, "commit", "-qm", "offline fixture")
        cmd = [args.bin_dir / "entire-graph", "snapshot", "--repo", repo, "--format", "ndjson",
               "--workers", "1", "--profile", "full", "--no-cache"]
        result = dict(language=language, reference=sorted(truth))
        for mode in ("off", "repeat", "all"):
            raw = run(dict(env, ENTIRE_GRAPH_NEXT="all" if mode == "all" else "off"), *cmd)
            (dest / (mode + ".ndjson")).write_bytes(raw)
            result[mode] = compare(language, raw, truth)
        if result["off"] != result["repeat"]:
            raise ValueError("unstable off")
        (dest / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image", required=True, help="Prefix of preinstalled qualification images")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--language", action="append", choices=dict(fixtures()))
    parser.add_argument("--idioms", action="store_true")
    args = parser.parse_args()
    args.bin_dir = args.bin_dir.resolve()
    failed = False
    for language, fixture in (idioms() if args.idioms else fixtures()):
        if args.language and language not in args.language:
            continue
        try:
            result = check(args, language, fixture)
            print(json.dumps(result), flush=True)
            group = result["all"]
            failed |= any(group[k] for k in ("fp", "fn", "missing_symbols", "failures"))
        except (ValueError, subprocess.SubprocessError) as error:
            print(language, error, getattr(error, "stderr", b""), file=sys.stderr, flush=True)
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
