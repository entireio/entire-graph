"""Replay the three committed edits through the stable-ID session protocol."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
from time import perf_counter_ns

from stable import HERE, Session


NEW = {
    "angular": "gh/angular/angular:TypeScript:packages/core/src/application/application_ref.ts:function:graphVersionLabel",
    "kubernetes": "local/kubernetes:Go:pkg/kubelet/kubelet.go:function:graphKubeletLabel",
    "linux": "gh/torvalds/linux:C:kernel/fork.c:function:graph_task_label",
}


def check(root, name, mode, binary):
    # Translate the trusted numeric fixture independently of the server's ID lookup.
    rows = (HERE / "edits" / (name + ".delta")).read_text().splitlines()
    with ExitStack() as stack:
        graph = Session(stack, root, 1, binary)
        assert graph.backend == mode and graph.n + 1 == int(rows[0])
        changes = []
        for row in rows[1:]:
            a, b, bit, amount = map(int, row.split())
            target = NEW[name] if b == graph.n else graph.ident(b)
            changes.append(dict(from_id=graph.ident(a), to_id=target,
                                type=graph.types[bit.bit_length()-1], delta=amount))
        assert graph.lookup(NEW[name]) is None
        assert changes[0]["type"] == "DEFINES" and changes[1]["type"] == "IMPORTS"
    # Include JSON, exact-key mapping and the local pipe round trips in timings.
    with subprocess.Popen([sys.executable, "-B", HERE / "stable.py", root, "--reserve", "1"],
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        assert json.loads(proc.stdout.readline()) == dict(backend=mode, generation=0)

        def request(**fields):
            proc.stdin.write(json.dumps(fields) + "\n")
            proc.stdin.flush()
            return json.loads(proc.stdout.readline())

        def incoming(edge, gen):
            return request(op="neighbors", id=edge["to_id"], generation=gen,
                           direction="in", type=edge["type"])

        invalid = [dict(changes[0], to_id="unknown", type="unused", delta=-1)]
        assert "error" in request(op="apply", generation=0, changes=invalid)
        assert "error" in incoming(invalid[0], 0)
        assert "error" in request(op="apply", generation=1, changes=changes)
        base = incoming(changes[1], 0)["neighbors"]
        latencies = []
        for i in range(21):
            start = perf_counter_ns()
            assert request(op="apply", generation=2*i, changes=changes) == dict(generation=2*i+1)
            answer = incoming(changes[0], 2*i+1)
            latencies.append((perf_counter_ns() - start) / 1e6)
            assert answer == dict(generation=2*i+1, neighbors=[
                dict(id=changes[0]["from_id"], type="DEFINES")])
            items = incoming(changes[1], 2*i+1)["neighbors"]
            items.remove(dict(id=changes[1]["from_id"], type="IMPORTS"))
            assert items == base
            undo = [dict(c, delta=-c["delta"]) for c in changes]
            assert request(op="apply", generation=2*i+1, changes=undo) == dict(generation=2*i+2)
            assert incoming(changes[0], 2*i+2)["neighbors"] == []
            assert incoming(changes[1], 2*i+2)["neighbors"] == base
        proc.stdin.close()
        assert proc.wait() == 0
        print(json.dumps(dict(repo=name, mode=mode, first_ms=latencies[0],
                              warm_p50_ms=statistics.median(latencies[1:]))), flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("snapshots", type=Path, nargs=3, metavar="DIRECTORY")
    args = parser.parse_args()
    binary = str(args.binary.resolve())
    os.environ["GRAPH_SESSION"] = binary
    for repo, folder in zip(NEW, args.snapshots):
        for backend in ("cpu", "metal"):
            os.environ["ENTIRE_GRAPH_GPU"] = backend
            check(folder, repo, backend, binary)
