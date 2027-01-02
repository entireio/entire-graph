"""Build a pinned fixture runner, then record its exact ordered comparisons."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import socket
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]


def corpus():
    for base in ("cases", "corpus"):
        paths = sorted((ROOT / "internal/corpus/testdata" / base).glob("*.fixture"))
        if not paths:
            raise ValueError(f"empty corpus directory {base}")
        for path in paths:
            yield {"id": f"{base}/{path.stem}", "source": str(path.relative_to(ROOT))}
    for base, prefix in (("fixtures", "sem"), ("langmatrix", "langmatrix")):
        paths = sorted((ROOT / "internal/sem/testdata" / base).iterdir())
        for path in paths:
            if path.is_dir():
                yield {
                    "id": f"{prefix}/{path.name}",
                    "source": str(path.relative_to(ROOT)),
                }


def probes():
    script = ROOT / "tools/phase1/fixtures.py"
    for line in subprocess.check_output([sys.executable, script]).splitlines():
        case = json.loads(line)
        case["id"] = f"probe/{case['family']}/{case['id']}"
        yield case


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--worker", type=Path, help="use the replay executable built for this run")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=6)
    parser.add_argument("--input", choices=("all", "corpus", "probes"), default="all")
    parser.add_argument("--only", nargs="+", help="select exact fixture IDs")
    parser.add_argument("--shard", default="1/1")
    parser.add_argument("--reference", required=True, type=Path,
                        help="directory with the independently built reference pair")
    args = parser.parse_args()
    out = args.output.resolve()
    core = args.core.resolve(strict=True)
    worker = args.worker.resolve(strict=True) if args.worker else out / "replay"
    reference = args.reference.resolve(strict=True)
    os.chdir(ROOT)
    inputs = []
    if args.input != "probes":
        inputs.extend(corpus())
    if args.input != "corpus":
        inputs.extend(probes())
    if args.only:
        inputs = [x for x in inputs if x["id"] in args.only]
        if {x["id"] for x in inputs} != set(args.only):
            raise ValueError("unknown fixture ID")
    index, count = map(int, args.shard.split("/"))
    if not 1 <= index <= count or args.jobs < 1:
        raise ValueError("bad shard or jobs")
    inputs = inputs[index - 1 :: count]
    if not inputs or len({x["id"] for x in inputs}) != len(inputs):
        raise ValueError("empty or duplicate fixture selection")
    historical = [reference / "replay", reference / "standalone-graph"]
    if any(not exe.is_file() for exe in historical):
        raise ValueError("missing reference")
    out.mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("ENTIRE_", "GIT_"))}
    env.update(
        ENTIRE_GRAPH_RUST_BINARY=str(core),
        GIT_NO_LAZY_FETCH="1",
        GIT_ATTR_NOSYSTEM="1",
        GOMAXPROCS="2",
    )
    for role in ("AUTHOR", "COMMITTER"):
        env[f"GIT_{role}_NAME"] = "fixture"
        env[f"GIT_{role}_EMAIL"] = "fixture@example.invalid"
        env[f"GIT_{role}_DATE"] = "2026-12-29T00:00:00Z"
    if not args.worker:
        subprocess.run(["go", "build", "-o", worker, "./tools/phase1"], check=True)
    with core.open("rb") as f:
        sha = hashlib.file_digest(f, "sha256").hexdigest()
    manifest = {"core": sha, "inputs": [x["id"] for x in inputs]}
    (out / "inputs.json").write_text(json.dumps(manifest, indent=2))
    print(f"{len(inputs)} fixtures, {args.jobs} workers, companion {sha}", flush=True)

    def execute(i):
        rows = inputs[i :: args.jobs]
        payload = b"".join(json.dumps(x).encode() + b"\n" for x in rows)
        with (
            (out / f"{i}.jsonl").open("wb") as output,
            (out / f"{i}.log").open("wb") as log,
        ):
            # Keep process creation here. Each worker owns one independent
            # reference process and one private bidirectional stream.
            client, server = socket.socketpair()
            reference_env = dict(env, ENTIRE_GRAPH_RUST_BINARY=str(historical[1]))
            with client, server, subprocess.Popen(
                [historical[0], "--reference"], env=reference_env,
                stdin=server, stdout=server, stderr=log,
            ) as child:
                server.close()
                try:
                    subprocess.run(
                        [worker, "--reference-fd", str(client.fileno())],
                        pass_fds=(client.fileno(),), env=env, input=payload,
                        stdout=output, stderr=log, check=True,
                    )
                finally:
                    client.close()
                if child.wait():
                    raise subprocess.CalledProcessError(child.returncode, child.args)

    with ThreadPoolExecutor(args.jobs) as pool:
        list(pool.map(execute, range(min(args.jobs, len(inputs)))))
    (out / "complete").touch()


if __name__ == "__main__":
    main()
