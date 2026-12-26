"""Run the isolated RFD 0006 caller annotation study from the repository root."""

import argparse
import itertools
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile


def study(tmp, cycles):
    # A test overlay keeps this opt-in experiment out of the product and test suite.
    overlay = tmp / "overlay.json"
    overlay.write_text(json.dumps({"Replace": {
        "internal/cli/agent_sites_test.go": "bench/scip/testdata/agent_sites_test.go",
    }}))
    binary = tmp / "study"
    subprocess.run(["go", "test", "-c", "-overlay", overlay, "-o", binary,
                    "./internal/cli"], check=True)
    rust = Path(os.getenv("ENTIRE_GRAPH_RUST_BINARY", "./standalone-graph")).resolve(strict=True)
    env = dict(os.environ, ENTIRE_GRAPH_RUST_BINARY=str(rust), GOMAXPROCS="4")
    samples = []
    for _ in range(cycles):
        for order in itertools.permutations(["current", "on-demand", "persisted"]):
            result = subprocess.run([binary, "-test.run", "^TestAgentSitesStudy$", "-test.v"],
                                    env=dict(env, STUDY_ORDER=" ".join(order)),
                                    stdout=subprocess.PIPE, text=True)
            if result.returncode:
                raise SystemExit(result.stdout)
            row = {}
            for line in result.stdout.splitlines():
                if line.startswith(("ns.", "lines.", "sites.", "reads.", "bytes.")):
                    key, value = line.split()
                    row[key] = int(value)
            if len(row) != 36 or (samples and row.keys() != samples[0].keys()):
                raise SystemExit(f"Missing trial information\n{result.stdout}")
            samples.append(row)
    return samples


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cycles", type=int, default=4, help="six fresh processes per cycle")
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error("cycles must be positive")
    with tempfile.TemporaryDirectory() as directory:
        rows = study(Path(directory), args.cycles)
    print(f"{len(rows)} processes. Time in ms (median, nearest-rank p95).")
    for key in sorted(rows[0]):
        values = sorted(row[key] for row in rows)
        if key.startswith("ns."):
            p95 = values[math.ceil(len(values) * .95) - 1]
            print(f"{key[3:]:32} {statistics.median(values)/1e6:.3f} {p95/1e6:.3f}")
        elif values[0] == values[-1]:
            print(f"{key:32} {values[0]}")
        else:
            raise SystemExit(f"Inconsistent {key} across trials: {values}")


if __name__ == "__main__":
    main()
