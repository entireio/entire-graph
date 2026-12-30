"""Exercise a release family companion on mixed, private local Git trees.

Requires a Metal device. Pass --reference to compare with a pre-frontend binary.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile


FILES = {
    "one.c": "/* source */\nstruct A { int count; };\nint read(void) {return 2;}\n",
    "base.h": "#ifndef BASE_H\n#define BASE_H\n#define FIRST 0x1b\n#define SECOND FIRST\n#endif\n",
    "other.cpp": "int compute(int i) { return i; }\n",
    "bad.c": "int foo(int missing {\n",
    "api/types.go": "package api\ntype Test struct {\n Name string\n}\nconst Answer = 3\n",
    "api/use.go": "package api\nfunc label(a Test) string { return a.Name }\n",
    "api/bad.go": "package api\nfunc )invalid {\n",
    "two.ts": "export const answer = 42;\n",
    "three.js": "import './two';\nexport const counter = 5;\n",
    "test.ts": "export { answer } from './two';\n",
    "bad.ts": "export const foo: = false;\n",
    "control.rs": "pub fn status() -> i32 { 0 }\n",
}


def create(root, large):
    def git(*args):
        subprocess.run(["git", "-C", root, "-c", "user.name=Test",
                        "-c", "user.email=local@example.invalid", "-c", "commit.gpgSign=false",
                        "-c", "core.hooksPath=/dev/null", *args], check=True)

    root.mkdir()
    git("init", "-q")
    for name, source in FILES.items():
        path = root / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(source)
    if large:
        # Exceed the auto threshold and cross both in-flight arena boundaries.
        for i in range(96):
            (root / f"key_{i}.h").write_text("/* header */\n" * 4011 + f"#define KEY_{i} {i}\n")
    git("add", ".")
    git("commit", "-q", "-m", "Mixed input")


def run(binary, root, profile, mode, expect_gpu):
    env = dict(os.environ, ENTIRE_GRAPH_NEXT="all", ENTIRE_GRAPH_GPU=mode,
               ENTIRE_GRAPH_GPU_TRACE="1")
    env.pop("ENTIRE_GRAPH_NO_GPU_PARSER", None)
    result = subprocess.run([binary, "--profile", profile, root], env=env,
                            capture_output=True, check=True, timeout=90)
    trace = result.stderr.decode()
    accepted = sum(map(int, re.findall(r" accepted=(\d+)", trace)))
    if expect_gpu != (accepted > 0) or "failed=true" in trace:
        raise RuntimeError(f"unexpected decision for {root.name} {profile} {mode}\n{trace}")
    if expect_gpu and root.name == "large" and accepted < 96:
        raise RuntimeError(f"missing declarations after buffer reuse\n{trace}")
    if not json.loads(result.stdout.splitlines()[-1])["stats"]["partial_failures"]:
        raise RuntimeError("malformed input lost its diagnostic")
    return result.stdout, accepted


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as folder:
        for large in [False, True]:
            root = Path(folder) / ("large" if large else "small")
            create(root, large)
            for profile in ["fast", "full"]:
                cpu, _ = run(args.binary, root, profile, "cpu", False)
                if args.reference and run(args.reference, root, profile, "cpu", False)[0] != cpu:
                    raise RuntimeError(f"CPU reference changed on {root.name} {profile}")
                for mode in ["metal", "auto"]:
                    data, accepted = run(args.binary, root, profile, mode, large or mode == "metal")
                    if data != cpu:
                        raise RuntimeError(f"snapshot differs for {root.name} {profile} {mode}")
                    print(root.name, profile, mode, "native files", accepted, "matched")


if __name__ == "__main__":
    main()
