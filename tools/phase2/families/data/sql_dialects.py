"""Record what both engine routes report for SQL dialects.

Build the host and companion first (mise run build). The probes print one
text report. It holds no timings or paths, so two runs can be compared with diff.

python3 -B tools/phase2/families/data/sql_dialects.py probes --bin-dir . > probes.txt

The cohort needs the checkouts that graph-bench clones. It reads the pinned
commits and never changes them. Each output line is one repository and route.

go run ./cmd/graph-bench -manifest bench/repos.sql.json -lock bench/repos.sql.lock.json
python3 -B tools/phase2/families/data/sql_dialects.py repos --bin-dir . > repos.jsonl
python3 -B tools/phase2/families/data/sql_dialects.py table repos.jsonl

Counts cover SQL files only. tracked_files holds every committed file with an
extension below, so it stays the same when a change indexes a new extension or
relabels a file. parsed_files holds those the snapshot gives a language of the
semantic tier, and it can grow. parse_error_rate divides the parsed files with a
parse error by parsed_files. tracked_parse_error_rate divides all files with one
by tracked_files. It can rise when more files are parsed, so compare clean_files
too: the parsed files without any failure.

Relations belong to the file that holds their source. sql_sha256 digests the
ordered SQL records and failures, so equal digests mean equal output for SQL
files. Index wall times come from unobserved runs with an empty Graph cache. The
operating system's file cache is not cleared. Routes alternate which goes first,
so use an even number of runs. process_rss is the largest single process the
kernel reported for those runs. tree_rss adds the resident sizes of the host and
all its descendants at one instant and keeps the highest sample of as many extra
runs. Sampling can miss a peak, and shared pages count once per process, so treat
it as an estimate.
"""
import argparse
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import statistics
import subprocess
import sys
from tempfile import TemporaryDirectory
import time

ROOT = Path(__file__).resolve().parents[4]
PROBES = Path(__file__).resolve().parent / "sql-dialects"
ROUTES = {"production": None, "data": "data"}
EXTENSIONS = {".sql", ".pks", ".pkb", ".pck", ".pkg", ".plb", ".pls", ".plsql", ".prc", ".fnc", ".trg",
              ".tps", ".tpb", ".syn"}


def is_sql(path):
    return PurePosixPath(path).suffix.lower() in EXTENSIONS


def environment(bin_dir, scratch, route):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "ENTIRE_"))}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull, GIT_TERMINAL_PROMPT="0",
               GIT_NO_LAZY_FETCH="1", ENTIRE_GRAPH_ENGINE="rust",
               ENTIRE_GRAPH_RUST_BINARY=str(bin_dir / "standalone-graph"),
               ENTIRE_PLUGIN_DATA_DIR=str(scratch / "plugin-data"))
    if ROUTES[route]:
        env["ENTIRE_GRAPH_NEXT"] = ROUTES[route]
    return env


def check_routing(bin_dir, scratch):
    """Require a companion that reads the selector, or both routes would be one."""
    env = dict(environment(bin_dir, scratch, "data"), ENTIRE_GRAPH_NEXT="__invalid__")
    bad = subprocess.run([bin_dir / "standalone-graph", "--next-families-v1"], env=env,
                         capture_output=True)
    if not bad.returncode or b"unknown ENTIRE_GRAPH_NEXT family" not in bad.stderr:
        raise ValueError("companion did not reject an invalid family selector")


def snapshot(bin_dir, repo, env, out, *flags):
    with out.open("wb") as stream:
        result = subprocess.run([bin_dir / "entire-graph", "snapshot", "--repo", repo, "--format", "ndjson",
                                 "--profile", "full", "--no-cache", *flags], env=env, cwd=repo,
                                stdin=subprocess.DEVNULL, stdout=stream, stderr=subprocess.PIPE)
    if result.returncode:
        raise RuntimeError(f"snapshot of {repo} failed: {result.stderr.decode(errors='replace')}")


def records(path):
    """Yield every record and insist on the terminal summary."""
    last = None
    with path.open("rb") as stream:
        for line in stream:
            last = json.loads(line)
            yield last
    if not last or last.get("record_type") != "summary":
        raise ValueError(f"incomplete snapshot {path}")


def describe(data, sources):
    """Render one probe snapshot without repository keys or hashes."""
    names, files, symbols, relations, failures = {}, {}, [], [], []
    for row in data:
        kind = row.get("record_type")
        if kind == "file":
            names[row["id"]] = "file " + row["path"]
            files[row["path"]] = row["language"]
        elif kind == "symbol":
            names[row["id"]] = f'{row["file_path"]}:{row["start_line"]}#{row["qualified_name"]}'
            symbols.append((row["file_path"], row["start_line"], row["end_line"], row["kind"],
                            row["qualified_name"]))
        elif kind == "relation":
            relations.append(row)
        elif kind == "summary":
            failures = row["partial_failures"]
    for path in sorted(sources):
        yield f"  file      {path} [{files.get(path, 'NOT INDEXED')}]"
    for path, start, end, kind, name in sorted(symbols):
        yield f"  symbol    {kind} {name} ({path}:{start}-{end})"
    yield from sorted(
        f'  relation  {row["type"]} {names.get(row["from_id"], row["from_id"])} -> '
        f'{names.get(row["to_id"], row["to_id"])} [{row["resolution"]} {row["confidence"]:g}]'
        for row in relations)
    yield from sorted(f'  failure   {row["code"]} {row.get("file_path", "")}: {row.get("detail", "")}'
                      for row in failures)


def probes(options):
    cases = sorted(p for p in PROBES.iterdir() if p.is_dir())
    if options.only:
        unknown = set(options.only) - {p.name for p in cases}
        if unknown:
            raise SystemExit(f"unknown probes: {', '.join(sorted(unknown))}")
        cases = [p for p in cases if p.name in options.only]
    with TemporaryDirectory() as directory:
        scratch = Path(directory)
        check_routing(options.bin_dir, scratch)
        for case in cases:
            # The folder name becomes the repository key. Keep it constant.
            repo = scratch / case.name / "probe"
            shutil.copytree(case, repo)
            sources = [p.relative_to(repo).as_posix() for p in repo.rglob("*") if p.is_file()]
            subprocess.run(["git", "init", "-q", "--template="], cwd=repo, check=True,
                           env=environment(options.bin_dir, scratch, "production"))
            for route in ROUTES:
                env = environment(options.bin_dir, scratch, route)
                first, second = scratch / "first.ndjson", scratch / "second.ndjson"
                for out in (first, second):
                    snapshot(options.bin_dir, repo, env, out, "--worktree")
                if first.read_bytes() != second.read_bytes():
                    raise ValueError(f"unstable output for {case.name} on {route}")
                print(f"{case.name} / {route}")
                print("\n".join(describe(records(first), sources)))
            print(flush=True)


def measure(data, tracked):
    """Restrict a whole-repository snapshot to its SQL files."""
    owner, language, codes = {}, {}, Counter()
    symbols, relations, calls = Counter(), Counter(), Counter()
    failed, parse_errors, size, digest = set(), set(), 0, sha256()

    def keep(record):
        digest.update(json.dumps(record, sort_keys=True).encode() + b"\n")

    for row in data:
        kind = row.get("record_type")
        if kind == "file" and is_sql(row["path"]):
            owner[row["id"]] = row["path"]
            keep(row)
            language[row["path"]] = row["language"]
            size += row["bytes"]
        elif kind == "symbol" and is_sql(row["file_path"]):
            owner[row["id"]] = row["file_path"]
            keep(row)
            symbols[row["kind"]] += 1
        elif kind == "relation" and row["from_id"] in owner:
            keep(row)
            relations[row["type"]] += 1
            if row["type"] == "CALLS":
                calls[row["resolution"]] += 1
        elif kind == "summary":
            whole = row["stats"]
            tiers = row["language_tiers"]
            if whole["partial_failures"] != len(row["partial_failures"]):
                raise ValueError("snapshot does not list every partial failure")
            for failure in row["partial_failures"]:
                path = failure.get("file_path", "")
                if not is_sql(path):
                    continue
                keep(failure)
                if (path, failure["code"]) not in failed:
                    failed.add((path, failure["code"]))
                    codes[failure["code"]] += 1
                if failure["code"] == "E_PARSE_ERROR":
                    parse_errors.add(path)
    parsed = {path for path, name in language.items() if tiers[name] == "semantic"}
    failures = {path for path, _ in failed}

    def rate(part, population):
        return round(len(part) / len(population), 4) if population else None

    return dict(
        tracked_files=len(tracked), indexed_files=len(language), parsed_files=len(parsed), indexed_bytes=size,
        files_by_language=dict(sorted(Counter(language.values()).items())),
        failed_files_by_code=dict(sorted(codes.items())), failed_files=len(failures),
        parse_error_files=len(parsed & parse_errors), parse_error_rate=rate(parsed & parse_errors, parsed),
        tracked_parse_error_rate=rate(parse_errors, tracked), clean_files=len(parsed - failures),
        symbols=sum(symbols.values()), symbols_by_kind=dict(sorted(symbols.items())),
        relations=sum(relations.values()), relations_by_type=dict(sorted(relations.items())),
        calls_by_resolution=dict(sorted(calls.items())),
        sql_sha256=digest.hexdigest(),
        whole_repository={k: whole[k] for k in ("files", "symbols", "relations", "partial_failures")},
    )


def tree_rss(pid):
    """Sum resident sizes in KiB of a process and its current descendants."""
    children, sizes = {}, {}
    for line in subprocess.check_output(["ps", "-ax", "-o", "pid=,ppid=,rss="]).splitlines():
        child, parent, rss = map(int, line.split())
        children.setdefault(parent, []).append(child)
        sizes[child] = rss
    total, pending = 0, [pid]
    while pending:
        current = pending.pop()
        total += sizes.get(current, 0)
        pending += children.get(current, [])
    return total


def index(bin_dir, repo, env, cache, log, observe=False):
    command = [bin_dir / "entire-graph", "index", "--repo", repo, "--head", "--profile", "full",
               "--format", "json", "--cache-dir", cache]
    peak = samples = 0
    with log.open("wb") as stream:
        start = time.monotonic()
        process = subprocess.Popen(command, env=env, cwd=repo, stdin=subprocess.DEVNULL, stdout=stream,
                                   stderr=subprocess.STDOUT)
        # wait4 reaps the process and reports its high-water mark.
        finished = status = usage = 0
        while not finished:
            finished, status, usage = os.wait4(process.pid, os.WNOHANG if observe else 0)
            if not finished:
                peak, samples = max(peak, tree_rss(process.pid)), samples + 1
                time.sleep(.05)
        wall = time.monotonic() - start
    process.returncode = os.waitstatus_to_exitcode(status)
    if process.returncode:
        raise RuntimeError(f"index of {repo} failed: {log.read_text(errors='replace')[-2000:]}")
    # wait4 reports bytes on macOS and KiB elsewhere. It includes the
    # descendants the host waited for, as a maximum rather than a sum.
    rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
    return dict(wall_s=wall, process_rss=rss, tree_rss=peak * 1024, samples=samples)


def repos(options):
    manifest = json.loads(options.manifest.read_text())["languages"]
    lock = json.loads(options.lock.read_text())
    selected = [(dialect, name) for dialect, names in sorted(manifest.items()) for name in names
                if not options.only or name in options.only]
    if options.only and len(selected) != len(set(options.only)):
        raise SystemExit("unknown repository in --only")
    missing = 0
    with TemporaryDirectory() as directory:
        scratch = Path(directory)
        check_routing(options.bin_dir, scratch)
        for dialect, name in selected:
            repo = options.cache / dialect / name.replace("/", "__")
            if not repo.is_dir():
                print(f"{name}: no checkout in {repo}", file=sys.stderr)
                missing += 1
                continue
            env = environment(options.bin_dir, scratch, "production")

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=repo, env=env).decode(errors="surrogateescape")

            commit = git("rev-parse", "HEAD").strip()
            if commit != lock[name]:
                raise ValueError(f"{name} is at {commit}, expected {lock[name]}")
            tracked = [p for p in git("ls-tree", "-r", "-z", "--name-only", "HEAD").split("\0") if is_sql(p)]
            runs = {route: [] for route in ROUTES}
            for n in range(2 * options.runs):
                # Alternate the order. Observe memory only after all timed runs.
                for route in list(ROUTES)[::-1 if n % 2 else 1]:
                    cache = scratch / "cache"
                    runs[route].append(index(options.bin_dir, repo, environment(options.bin_dir, scratch, route),
                                             cache, scratch / "index.log", observe=n >= options.runs))
                    shutil.rmtree(cache)
            for route in ROUTES:
                out = scratch / "snapshot.ndjson"
                snapshot(options.bin_dir, repo, environment(options.bin_dir, scratch, route), out)
                timed, observed = runs[route][:options.runs], runs[route][options.runs:]
                print(json.dumps(dict(
                    dialect=dialect, repository=name, commit=commit, route=route, **measure(records(out), tracked),
                    index_wall_s=[round(r["wall_s"], 3) for r in timed],
                    process_rss=max(r["process_rss"] for r in timed),
                    tree_rss=[r["tree_rss"] for r in observed], tree_samples=[r["samples"] for r in observed])), flush=True)
                out.unlink()
    return 1 if missing else 0


def table(options):
    """Render the cohort as Markdown, one row per repository and route."""
    print("| Repository | Route | Indexed/tracked | Parse errors, parsed files | Parse errors, tracked files | Clean "
          "| Symbols | Relations | CALLS | Index s | Process MiB | Tree MiB |")
    print("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for line in options.results.read_text().splitlines():
        row = json.loads(line)
        rates = ["n/a" if row[key] is None else f"{row[key]:.1%}"
                 for key in ("parse_error_rate", "tracked_parse_error_rate")]
        print(f'| {row["repository"]} | {row["route"]} | {row["indexed_files"]}/{row["tracked_files"]} '
              f'| {row["parse_error_files"]}/{row["parsed_files"]} ({rates[0]}) | {rates[1]} | {row["clean_files"]} '
              f'| {row["symbols"]} | {row["relations"]} | {row["relations_by_type"].get("CALLS", 0)} '
              f'| {statistics.median(row["index_wall_s"]):.2f} | {row["process_rss"] / 2**20:.0f} '
              f'| {max(row["tree_rss"]) / 2**20:.0f} |')


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(dest="command", required=True)
    for name in ("probes", "repos"):
        command = commands.add_parser(name)
        command.add_argument("--bin-dir", type=lambda s: Path(s).resolve(), required=True)
        command.add_argument("--only", nargs="+")
    command.add_argument("--manifest", type=Path, default=ROOT / "bench/repos.sql.json")
    command.add_argument("--lock", type=Path, default=ROOT / "bench/repos.sql.lock.json")
    command.add_argument("--cache", type=lambda s: Path(s).resolve(), default=ROOT / "bench/.cache")
    command.add_argument("--runs", type=int, default=4, choices=range(1, 21), metavar="1..20")
    commands.add_parser("table").add_argument("results", type=Path)
    options = parser.parse_args()
    return {"probes": probes, "repos": repos, "table": table}[options.command](options)


if __name__ == "__main__":
    sys.exit(main())
