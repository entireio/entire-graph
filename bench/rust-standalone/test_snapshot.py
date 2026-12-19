"""Small end-to-end differential test, suitable for runs without the three large trees."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def fixture(root):
    sources = {
        "api.go": """package api
import "net/http"
func Ping(w http.ResponseWriter, r *http.Request) { reply() }
func reply() {}
func Register() { http.HandleFunc("/ping", Ping) }
""",
        "api.proto": """syntax = "proto3";
message Ping { string text = 1; }
service API { rpc Send(Ping) returns (Ping) {} }
""",
        "cmd.ts": """export function run(): string { return '<&>' }
export function main() { return run() }
""",
        "lib.c": "int add(int a, int b) { return a + b; }\n",
        "config.json": '{\n  "enabled": true\n}\n',
        "scripts/check.py": "def check():\n    return True\n",
        "README.md": "# Hello & goodbye\n",
        "broken.js": "function incomplete( {\n",
    }
    for name, contents in sources.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
    for args in (["init", "-q"], ["add", "."],
                 ["-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                  "-c", "core.hooksPath=" + os.devnull, "commit", "-qm", "snapshot fixture"]):
        subprocess.run(["git", *args], cwd=root, env=env, check=True)
    (root / "api.go").write_text("uncommitted source must not appear", encoding="utf-8")


def check(go, rust):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work) / "project"
        fixture(root)
        git_only = Path(work) / "bin"
        git_only.mkdir()
        (git_only / "git").symlink_to(shutil.which("git"))
        env = dict(os.environ, PATH=str(git_only))
        reference = subprocess.check_output([go, root], env=env)
        result = subprocess.check_output([rust, root], env=env)
        if reference != result:
            offset = next((i for i, (x, y) in enumerate(zip(reference, result)) if x != y),
                          min(len(reference), len(result)))
            raise AssertionError(f"first different byte at {offset}, "
                                 f"Go {reference[offset:offset+160]!r}, "
                                 f"Rust {result[offset:offset+160]!r}")
        summary = json.loads(result.splitlines()[-1])
        if not summary["partial_failures"] or not summary["completeness"]["relations"]["CALLS"]:
            raise AssertionError("fixture must exercise diagnostics and call resolution")
        print("Matched", len(result), "bytes", summary["stats"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--go", required=True, type=Path)
    cli.add_argument("--rust", required=True, type=Path)
    args = cli.parse_args()
    check(args.go.resolve(), args.rust.resolve())
