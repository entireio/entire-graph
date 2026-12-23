#!/usr/bin/env python3
"""Build a native preview pair without changing the installed plugin or releases."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "rust/graph-core/Cargo.toml"
OUT = ROOT / "dist/rust-preview"
SUFFIX = ".exe" if os.name == "nt" else ""
HOST = "entire-graph" + SUFFIX
CORE = "standalone-graph" + SUFFIX


def run(*args, **kwargs):
    subprocess.run(args, check=True, **kwargs)


def output(*args, **kwargs):
    return subprocess.check_output(args, **kwargs)


def cargo_environment():
    env = os.environ.copy()
    module = json.loads(output("go", "mod", "download", "-json", "github.com/smacker/go-tree-sitter"))
    env["TREE_SITTER_DIR"] = module["Dir"]
    return env


def notices(packages):
    # The grammar sources are attributed in NOTICES. Include the full license
    # files of *all* resolved crates, including build tools and Unicode data.
    parts = ["Rust companion dependencies (Cargo.lock)"]
    for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
        manifest = Path(package["manifest_path"])
        if manifest.resolve() == MANIFEST:
            continue
        label = f"{package['name']} {package['version']} ({package['license']})"
        files = sorted(p for p in manifest.parent.iterdir()
                       if p.is_file() and p.name.lower().startswith(("license", "copying", "notice")))
        if not files or not package["license"]:
            sys.exit(f"Review missing license information for {label}")
        parts.append(label)
        for file in files:
            parts.extend([file.name, file.read_text(encoding="utf-8").strip()])
    return "\n\n".join(parts) + "\n"


def smoke(pair):
    # Exercise sibling discovery from another directory. A missing companion
    # must fail even after Go has served the same request.
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp)
        env = os.environ.copy()
        env.pop("ENTIRE_GRAPH_ENGINE", None)
        env.pop("ENTIRE_GRAPH_RUST_BINARY", None)
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull,
                   ENTIRE_GRAPH_SEARCH_STORE="0")
        run("git", "init", "-q", cwd=repo, env=env)
        (repo / "demo.go").write_text("package demo\nfunc Start() { Stop() }\nfunc Stop() {}\n")
        # A full stream must still locate the handler after emitting its symbol.
        (repo / "routes.go").write_text(
            'package demo\nimport "net/http"\n'
            'func Register() { http.HandleFunc("/demo", Handler) }\n'
            'func Handler(w http.ResponseWriter, r *http.Request) {}\n')
        run("git", "add", "demo.go", "routes.go", cwd=repo, env=env)
        run("git", "-c", "user.name=Smoke", "-c", "user.email=smoke@example.invalid",
            "commit", "-qm", "example", cwd=repo, env=env)
        go = dict(env, ENTIRE_GRAPH_ENGINE="go")
        rust = dict(env, ENTIRE_GRAPH_ENGINE="rust")
        # Launch without toolchain DLLs on PATH, as the Go host does.
        # A missing runtime here reports the companion's own exit status
        # instead of an EOF from the host reading an empty pipe.
        if os.name == "nt":
            output(pair / CORE, "--provider-v2", cwd=repo,
                   env={"SYSTEMROOT": os.environ["SYSTEMROOT"]},
                   input=b'{"version":2,"key":"smoke","profile":"syntax-only","workers":1}\nnull\n')
        for profile in ("syntax-only", "fast", "full"):
            cmd = [pair / HOST, "snapshot", "--repo", ".", "--format", "ndjson",
                   "--profile", profile, "--worktree"]
            reference = output(*cmd, cwd=repo, env=go)
            rows = [json.loads(row) for row in reference.splitlines()]
            if (rows[-1]["record_type"] != "summary" or rows[-1]["partial_failures"]
                    or not any(r.get("name") == "Start" for r in rows)
                    or not any(r.get("type") == "DEFINES" for r in rows)):
                sys.exit(f"Incomplete Go smoke fixture ({profile})")
            if profile == "full" and not any(
                    r.get("id") == "external:route:/demo" and r.get("file_path") == "routes.go"
                    and r.get("source_symbol") == "Handler" and r.get("start_line") == 4
                    for r in rows):
                sys.exit("Go smoke fixture is missing route handler evidence")
            if output(*cmd, cwd=repo, env=rust) != reference:
                sys.exit(f"Rust snapshot differs from Go ({profile})")
        (repo / "demo.go").write_text("package demo\nfunc Start() {}\nfunc Stop() {}\n")
        run("git", "-c", "user.name=Smoke", "-c", "user.email=smoke@example.invalid",
            "commit", "-qam", "edit", cwd=repo, env=env)
        cmd = [pair / HOST, "diff", "--repo", ".", "--json", "--base", "HEAD~1", "--head", "HEAD"]
        reference = output(*cmd, cwd=repo, env=go)
        if b"Start" not in reference or output(*cmd, cwd=repo, env=rust) != reference:
            sys.exit("Rust diff differs from Go or missed the change")
        missing = dict(rust, ENTIRE_GRAPH_RUST_BINARY=str(repo / CORE))
        if subprocess.run(cmd, cwd=repo, env=missing, capture_output=True).returncode == 0:
            sys.exit("Missing Rust companion silently succeeded")
        if output(*cmd, cwd=repo, env=env) != reference:
            sys.exit("Go rollback failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["build", "test", "package"])
    args = parser.parse_args()
    os.chdir(ROOT)
    env = cargo_environment()
    lock = ["--manifest-path", MANIFEST, "--locked"]
    run("cargo", "build", "--release", *lock, env=env)
    config = json.loads(output("cargo", "metadata", "--format-version", "1", *lock, env=env))
    if args.action == "test":
        run("cargo", "test", "--release", "--features", "parity", *lock, env=env)
    OUT.mkdir(parents=True, exist_ok=True)
    pair = OUT / "bin"
    pair.mkdir(exist_ok=True)
    shutil.copy2(Path(config["target_directory"]) / "release" / CORE, pair / CORE)
    if os.name == "nt":
        env["CGO_LDFLAGS"] = output("go", "env", "CGO_LDFLAGS").decode().strip() + " -static"
    run("go", "build", "-o", pair / HOST, "./cmd/entire-graph", env=env)
    smoke(pair)
    print(f"Preview smoke passed: {pair}", flush=True)
    env.update(ENTIRE_GRAPH_ENGINE="rust", ENTIRE_GRAPH_RUST_BINARY=str(pair / CORE),
               GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
    if args.action == "test":
        run("go", "test", "-count=1", "-timeout", "90m", "./...", env=env)
    if args.action == "package":
        # Exercise native grammars and both transports on every archive target.
        run("go", "test", "-count=1", "-run", "^TestRust(Provider|ChangeParser)Parity$",
            "./internal/sem", env=env)
        package(pair, config["packages"])


def package(pair, packages):
    # Package only the enumerated files. Never pick up old builds or
    # developer files that happen to be present in dist/.
    system, arch = output("go", "env", "GOHOSTOS", "GOHOSTARCH").decode().splitlines()
    name = f"entire-graph_rust-preview_{system}_{arch}"
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        for path in [pair / HOST, pair / CORE, ROOT / "README.md", ROOT / "LICENSE",
                     ROOT / "NOTICES", ROOT / "entire-plugin.yml", ROOT / "docs/rust-preview.md"]:
            shutil.copy2(path, stage)
        (stage / "NOTICES-RUST").write_text(notices(packages), encoding="utf-8")
        archive = Path(shutil.make_archive(str(OUT / name), "zip" if SUFFIX else "gztar", stage))
    digest = hashlib.sha256()
    with archive.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    (OUT / "checksums.txt").write_text(f"{digest.hexdigest()}  {archive.name}\n")
    with tempfile.TemporaryDirectory() as tmp:
        shutil.unpack_archive(archive, tmp)
        for doc in ("LICENSE", "NOTICES", "NOTICES-RUST", "entire-plugin.yml"):
            if not (Path(tmp) / doc).stat().st_size:
                sys.exit(f"Empty preview document {doc}")
        smoke(Path(tmp))
    print(archive)


if __name__ == "__main__":
    main()
