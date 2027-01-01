"""Compare direct task calls and module bindings with elaborated real HDL.

Supply --sources DIR with unmodified source files at DIR/CASE/src/PATH
from the pinned upstream commits below. Only the listed bytes are passed
to the isolated compiler. This never fetches sources or executes VVP.
The comparison counts distinct owner/target bindings across all selected
configurations. All sites are listed, including duplicate and conditional
instances. An unmatched binding returns exit 1 even if configuration-specific.
"""
import argparse
from collections import defaultdict
from dataclasses import dataclass
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

from updates import environment, run


@dataclass(frozen=True)
class Design:
    upstream: str
    revision: str
    language: str
    top: str
    files: dict[str, str]


CASES = {
    "picorv32": Design(
        "YosysHQ/picorv32", "ef203c2b0a3fb793280f5114941416c425c5b461",
        "Verilog", "testbench", {
            "picorv32.v": "0836050971b3c6cdd28ac3b1e5719a67fb645161912bef1e472e63995ceb0622",
            "testbench.v": "eb32235dabffc2e2c4f6bb631066d96048a0bf80dc0cb57186fd1f7e9e572be4",
        }),
    "uart": Design(
        "fgulde/uart-spi-i2c-controller", "c13216ac31341cc8c8c50ad99b6e21ee2a805670",
        "SystemVerilog", "tb_uart_tx", {
            "rtl/uart_tx.sv": "0e04d7c6354c58c47e6337ffed2a3486376d1e87bfd492598a258f355236dce2",
            "tb/tb_uart_tx.sv": "19cd6465cb92fa480c04748b89865cbfdbbb1fd03992982589624a81b57dd526",
        }),
    "projf": Design(
        "projf/projf-explore", "dd212c2e5e0e0d8bdcf93ba077630dbfd49ae708",
        "SystemVerilog", "draw_triangle_fill", {
            "lib/graphics/draw_triangle_fill.sv":
                "09cbf07f3e2acde7d7c179b71e7095420a21267d060f8b6d80b324112ff50f61",
            "lib/graphics/draw_line.sv":
                "a313d0c4f718f32fba4cc26b0a9bdcdf804368084aad09ddae9d20ae6843486d",
            "lib/graphics/draw_line_1d.sv":
                "716f734eedb952c61c253d40bf4803d9e2cec7b4350bee589da48433c8edd326",
        }),
}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def compile_vvp(image, design, sources, options):
    archive = io.BytesIO()
    with tarfile.open(fileobj=archive, mode="w") as bundle:
        for name, data in sources.items():
            member = tarfile.TarInfo(name)
            member.size = len(data)
            bundle.addfile(member, io.BytesIO(data))
    gen = "-g2005" if design.language == "Verilog" else "-g2012"
    if "-gsupported-assertions" in options:
        gen = "-g2012"
    cmd = ["docker", "run", "--rm", "--pull=never", "--network=none", "--cpus=1",
           "--memory=512m", "-i", "--entrypoint=sh", image, "-ec",
           'cd /tmp; tar xf -; iverilog -pfileline=1 -o out.vvp "$@"; cat out.vvp',
           "probe", gen, *options, *sources]
    return subprocess.run(cmd, input=archive.getvalue(), capture_output=True,
                          check=True, timeout=60).stdout


def snapshots(bin_dir, design, sources):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        repo = root / "design"
        env = environment(bin_dir / "standalone-graph", root)
        run(env, "git", "init", "-q", "--object-format=sha1", "--template=", repo)
        for name, data in sources.items():
            (repo / name).parent.mkdir(exist_ok=True, parents=True)
            (repo / name).write_bytes(data)
        run(env, "git", "-C", repo, "add", "-f", ".")
        run(env, "git", "-C", repo, "commit", "-qm", design.revision)
        tree = run(env, "git", "-C", repo, "rev-parse", "HEAD^{tree}").decode().strip()
        raw = {}
        for route in ("old", "repeat", "next"):
            raw[route] = run(dict(env, ENTIRE_GRAPH_NEXT="all" if route == "next" else "off"),
                             bin_dir / "entire-graph", "snapshot", "--repo", repo,
                             "--profile", "full", "--workers", "1", "--format", "ndjson",
                             "--no-cache")
            rows = list(map(json.loads, raw[route].splitlines()))
            if rows[0]["tree"] != tree or rows[-1].get("record_type") != "summary":
                raise ValueError(f"unexpected {route} snapshot metadata")
            if rows[-1].get("partial_failures"):
                raise ValueError(f"incomplete {route} snapshot: {rows[-1]}")
            files = {r["path"]: r["language"] for r in rows if r.get("record_type") == "file"}
            if files != dict.fromkeys(sources, design.language):
                raise ValueError(f"unexpected {route} inventory {files}")
        return tree, raw


# With -pfileline=1 a direct task invocation emits a user task call marker
# followed by %fork TD_<qualified instance name>, <target scope>. Ordinary
# block forks never name a task. Scope declarations include the instance site,
# definition site and parent. Addresses are unique only inside one VVP file.
SCOPE = re.compile(
    r'^(S_\w+) \.scope (\w+), "([^"]+)" "([^"]+)" (\d+) (\d+)'
    r'(?:, (\d+) (\d+) \d+, (S_\w+))?;$')
TASK = {"task", "autotask"}


def location(path, line, name):
    return f"{path}:{line}:{name}"


def elaborated(data, top):
    body, table = data.decode().split(":file_names ", 1)
    files = re.findall(r'^\s*"([^"]+)";', table, re.M)
    if len(files) != int(table.split(";", 1)[0]):
        raise ValueError("unrecognized VVP filename table")
    scopes, labels = {}, {}
    edges = []
    active = site = None

    def owner(key):
        while scopes[key]["kind"] not in TASK | {"module"}:
            key = scopes[key]["parent"]
        return scopes[key]["definition"]

    for line in body.splitlines():
        if line.startswith("S_") and " .scope " in line:
            match = SCOPE.fullmatch(line)
            if not match:
                raise ValueError(f"unrecognized VVP scope: {line}")
            key, kind, instance, name, f, at, df, start, parent = match.groups()
            path = files[int(df or f)]
            if kind in TASK:
                name = owner(parent).rsplit(":", 1)[-1] + "." + name
            definition = location(path, start or at, name)
            label = scopes[parent]["label"] + "." + instance if parent else instance
            scopes[key] = dict(kind=kind, parent=parent, definition=definition, label=label)
            if kind in TASK:
                labels[label] = key
            if kind == "module" and parent:
                edges.append(("CONSTRUCTS", owner(parent), definition,
                              location(files[int(f)], at, instance)))
    # Local loop scopes can be declared after the code that uses them.
    for line in body.splitlines():
        if match := re.match(r'^TD_(\S+) ;$', line):
            active = labels[match[1]]
        elif match := re.match(r'^\s+\.scope (S_\w+);', line):
            active = match[1]
        elif match := re.match(r'^\s+%file_line (\d+) (\d+) "User task call\.";', line):
            if site is not None:
                raise ValueError("ambiguous VVP call marker")
            site = f"{files[int(match[1])]}:{match[2]}"
        elif match := re.match(r'^\s+%fork TD_(\S+), (S_\w+);', line):
            if site is None or active is None or labels[match[1]] != match[2]:
                raise ValueError("unbound VVP call")
            edges.append(("CALLS", owner(active), owner(match[2]), site))
            site = None
    if site or body.count("%fork TD_") != sum(e[0] == "CALLS" for e in edges):
        raise ValueError("incomplete VVP call scan")
    if not any(s["label"] == top and s["kind"] == "module" for s in scopes.values()):
        raise ValueError(f"missing VVP top {top}")
    return edges


def projected(data):
    rows = list(map(json.loads, data.splitlines()))
    symbols = {r["id"]: location(r["file_path"], r["start_line"], r["qualified_name"])
               for r in rows if r.get("record_type") == "symbol"}
    return [(r["type"], symbols.get(r["from_id"], r["from_id"]),
             symbols.get(r["to_id"], r["to_id"]), f'{e["file_path"]}:{e["start_line"]}')
            for r in rows if r.get("type") in {"CALLS", "CONSTRUCTS"} for e in r["evidence"]]


def compare(expected, actual):
    # Graph emits a relation once per owner and target. Preserve every
    # elaborated site separately, including repeated generated instances.
    def group(edges):
        result = defaultdict(list)
        for kind, caller, target, site in edges:
            result[kind, caller, target].append(site)
        return result

    reference, graph = group(expected), group(actual)
    return [dict(relation=k[0], caller=k[1], target=k[2],
                 icarus=reference.get(k, []), graph=graph.get(k, []))
            for k in sorted(reference.keys() | graph.keys())]


def inspect(args, case):
    design = CASES[case]
    sources = {name: (args.sources / case / "src" / name).read_bytes() for name in design.files}
    if {k: digest(v) for k, v in sources.items()} != design.files:
        raise ValueError(f"input bytes differ from {design.revision}")
    variants = [["-s", design.top]]
    if case == "picorv32":
        # The default testbench selects the slow multiplier and AXI wrapper.
        # Elaborate the fast path and Wishbone wrapper independently too.
        variants += [["-s", "picorv32", "-Ppicorv32.ENABLE_FAST_MUL=1"],
                     ["-s", "picorv32_wb"]]
        # Same sources and top. Icarus 11 needs the supported subset of
        # SystemVerilog assertions for the FORMAL branch. Vary only FORMAL.
        assertions = ["-s", design.top, "-gsupported-assertions"]
        variants += [assertions, [*assertions, "-DFORMAL"]]
    compiler = []
    for options in variants:
        raw = compile_vvp(args.image, design, sources, options)
        compiler.append((options, elaborated(raw, options[1])))
    tree, data = snapshots(args.bin_dir.resolve(), design, sources)
    result = dict(case=case, language=design.language, upstream=design.upstream,
                  revision=design.revision, tree=tree,
                  sha256={k: digest(v) for k, v in data.items()},
                  ordered_match=data["old"] == data["repeat"] == data["next"])
    checks = []
    for route in (["next"] if result["ordered_match"] else ["old", "repeat", "next"]):
        graph = projected(data[route])
        all_expected = set()
        for options, expected in compiler:
            all_expected.update(e[:3] for e in expected)
            checks.append(dict(route=route, options=options, bindings=compare(expected, graph)))
        if not all_expected:
            raise ValueError("no reference bindings")
        observed = {edge[:3] for edge in graph}
        result[route] = dict(matched=len(observed & all_expected),
                             compiler_only=sorted(all_expected - observed),
                             graph_only=sorted(observed - all_expected))
    result["checks"] = checks
    clean = (result["ordered_match"] and not result["next"]["compiler_only"]
             and not result["next"]["graph_only"])
    result["status"] = "pass" if clean else "difference"
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--sources", type=Path, required=True)
    parser.add_argument("--case", choices=CASES, action="append")
    args = parser.parse_args()
    okay = True
    for case in args.case or CASES:
        try:
            row = inspect(args, case)
        except (ValueError, KeyError, OSError, subprocess.SubprocessError) as exc:
            row = dict(case=case, status="error", error=str(exc))
            if isinstance(exc, subprocess.CalledProcessError):
                row["stderr"] = (exc.stderr or b"").decode(errors="replace")[-1000:]
        print(json.dumps(row), flush=True)
        okay &= row["status"] == "pass"
    return 0 if okay else 1


if __name__ == "__main__":
    raise SystemExit(main())
