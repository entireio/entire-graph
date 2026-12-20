"""Run an ordered list of builds on one committed tree. Fail on any byte difference."""

import argparse
import json
from pathlib import Path
import runpy
import tempfile

bench = runpy.run_path(str(Path(__file__).resolve().parents[2] / "rust-production/compare.py"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repo", type=Path)
    parser.add_argument("reference", type=Path)
    parser.add_argument("sequence", nargs="+", help="label=/path/to/binary")
    args = parser.parse_args()
    reference = bench["inspect"](args.reference)
    with tempfile.TemporaryDirectory(dir=args.reference.parent) as tmp:
        output = Path(tmp) / "trial"
        for spec in args.sequence:
            name, exe = spec.split("=", 1)
            binary = Path(exe).resolve()
            run = bench["run"](binary, args.repo, output)
            bench["verify"](args.reference, output, name)
            print(json.dumps(dict(engine=name, sha256=bench["digest"](binary),
                                  reference=reference["sha256"], **run)), flush=True)


if __name__ == "__main__":
    main()
