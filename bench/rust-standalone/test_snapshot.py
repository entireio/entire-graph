"""Small end-to-end differential test, suitable for runs without the three large trees."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile


def fixture(root, profile="fast"):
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
        "express.js": (Path(__file__).parent / "profile/route-fixture.js").read_text(),
        "src/app/items/[id]/route.ts": "export function GET() { return 'ok' }\n",
        "tools.ts": "export function handleMCPToolCall() { return true }\n",
        "scripts/main.py": "from scripts.check import check\ndef run():\n    return check()\n",
        "compose.yaml": """services:
  cache:
    image: redis
  web:
    image: example
    depends_on:
      - cache
    environment:
      - ENV_NAME=value
    ports:
      - "8080:80"
""",
        "main.tf": """resource "aws_vpc" "main" {}
resource "aws_subnet" "first" {
  vpc_id = aws_vpc.main.id
}
""",
        "lib.c": "int add(int a, int b) { return a + b; }\n",
        "config.json": '{\n  "enabled": true\n}\n',
        "scripts/check.py": "def check():\n    return True\n",
        "README.md": "# Hello & goodbye\n",
        "broken.js": "function incomplete( {\n",
    }
    if profile == "full":
        sources["flows.ts"] = """export class Payload { value: string; }
export function sink(input: Payload): Payload { return input; }
export function forward(input: Payload): Payload { return sink(input); }
export function request() { return fetch('/ping'); }
"""
        sources["variadic.go"] = """package api
func take(args ...string) {}
func pass(args ...string) { take(args...) }
"""
        sources["scripts/compare.py"] = "def compare(value): return value\n"
        sources["scripts/scopes.py"] = """def wrap(compare, value):
    return compare(value)

def build(cfg):
    def inner(cfg):
        return cfg
    return inner
"""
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
    if profile == "full":
        for name in ("api.go", "cmd.ts"):
            with (root / name).open("a") as source:
                source.write("// changed together\n")
        subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                        "-c", "core.hooksPath=" + os.devnull, "commit", "-qam", "cochange"],
                       cwd=root, env=env, check=True)
    (root / "api.go").write_text("uncommitted source must not appear", encoding="utf-8")


def check(go, rust, profile="fast"):
    with tempfile.TemporaryDirectory() as work:
        root = Path(work) / "project"
        fixture(root, profile)
        git_only = Path(work) / "bin"
        git_only.mkdir()
        (git_only / "git").symlink_to(shutil.which("git"))
        env = dict(os.environ, PATH=str(git_only))
        options = [] if profile == "fast" else ["--profile", profile]
        reference = subprocess.check_output([go, *options, root], env=env)
        result = subprocess.check_output([rust, *options, root], env=env)
        if reference != result:
            offset = next((i for i, (x, y) in enumerate(zip(reference, result)) if x != y),
                          min(len(reference), len(result)))
            raise AssertionError(f"first different byte at {offset}, "
                                 f"Go {reference[offset:offset+160]!r}, "
                                 f"Rust {result[offset:offset+160]!r}")
        if json.loads(result.splitlines()[0])["profile"] != profile:
            raise AssertionError("incorrect snapshot profile")
        summary = json.loads(result.splitlines()[-1])
        if not summary["partial_failures"] or not summary["completeness"]["relations"]["CALLS"]:
            raise AssertionError("fixture must exercise diagnostics and call resolution")
        edges = [row for row in map(json.loads, result.splitlines()) if row.get("record_type") == "relation"]
        for kind, source, target in [
            ("HANDLES_ROUTE", "express.js:function:home", "external:route:/hello"),
            ("HANDLES_TOOL", "handleMCPToolCall", "handleMCPToolCall"),
            ("CALLS", "main.py:function:run", "check.py:function:check"),
            ("RESOURCE_DEPENDS_ON", "compose.service.web", "compose.service.cache"),
            ("CONFIGURES", "compose.service.web", "compose/env/ENV_NAME"),
            ("RESOURCE_DEPENDS_ON", "aws_subnet.first", "aws_vpc.main"),
        ]:
            if not any(row["type"] == kind and row["from_id"].endswith(source)
                       and row["to_id"].endswith(target) for row in edges):
                raise AssertionError(f"missing expected {kind} edge from {source} to {target}")
        if profile == "full":
            kinds = {r["type"] for r in edges}
            for kind in ("PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS", "HTTP_CALLS", "HANDLES_GRPC", "FILE_CHANGES_WITH"):
                if kind not in kinds:
                    raise AssertionError(f"full fixture did not exercise {kind}")
            details = {e.get("detail") for r in edges if r["type"] == "DATA_FLOWS"
                       for e in r.get("evidence", [])}
            if not {"args... -> take()", "input -> sink()", "sink", "cfg -> inner()"}.issubset(details):
                raise AssertionError(f"missing data flow evidence in {details}")
            if any(r["type"] in ("CALLS", "DATA_FLOWS") and
                   any(r[key].endswith("compare.py:function:compare") for key in ("from_id", "to_id"))
                   for r in edges):
                raise AssertionError("a local callback parameter must shadow the workspace function")
        print("Matched", len(result), "bytes", summary["stats"])


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("--profile", choices=("fast", "full"), default="fast")
    cli.add_argument("--go", required=True, type=Path)
    cli.add_argument("--rust", required=True, type=Path)
    args = cli.parse_args()
    check(args.go.resolve(), args.rust.resolve(), args.profile)
