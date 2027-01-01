#!/usr/bin/env python3
"""Build, test and stage the native graph companion for the Go host."""
import argparse
import filecmp
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "rust/graph-core/Cargo.toml"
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
    if os.name == "nt":
        env.setdefault("RUSTUP_TOOLCHAIN", "stable-x86_64-pc-windows-gnu")
        env["RUSTFLAGS"] = env.get("RUSTFLAGS", "") + " -C link-arg=-static"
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
        # Some crates omit their upstream license. Match a
        # reviewed local copy by exact crate and version, never by SPDX alone.
        if not files and package["license"] == "MIT":
            license_path = MANIFEST.parent / "licenses" / f"{package['name']}-{package['version']}.LICENSE"
            if license_path.is_file():
                files = [license_path]
        if not files or not package["license"]:
            sys.exit(f"Review missing license information for {label}")
        # Gherkin's localized keywords come from Cucumber's separately
        # licensed gherkin-languages.json (see the crate's README).
        if package["name"] == "gherkin":
            files.append(MANIFEST.parent / "licenses" / f"gherkin-{package['version']}.languages.LICENSE")
        parts.append(label)
        for file in files:
            parts.extend([file.name, file.read_text(encoding="utf-8").strip()])
    return "\n\n".join(parts) + "\n"


def smoke(pair, *, probe_core=True):
    # Exercise sibling discovery from another directory. A missing companion
    # must fail even after a successful default invocation.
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
        # Launch without toolchain DLLs on PATH, as the Go host does.
        # A missing runtime here reports the companion's own exit status
        # instead of an EOF from the host reading an empty pipe.
        if os.name == "nt" and probe_core and (pair / CORE).is_file():
            output(pair / CORE, "--provider-v2", cwd=repo,
                   env={"SYSTEMROOT": os.environ["SYSTEMROOT"]},
                   input=b'{"version":2,"key":"smoke","profile":"syntax-only","workers":1}\nnull\n')
        for profile in ("syntax-only", "fast", "full"):
            cmd = [pair / HOST, "snapshot", "--repo", ".", "--format", "ndjson",
                   "--profile", profile, "--worktree"]
            result = output(*cmd, cwd=repo, env=env)
            rows = [json.loads(row) for row in result.splitlines()]
            if profile == "fast" and probe_core and (pair / CORE).is_file():
                # The standalone writer emits its own header. The host's
                # provider-v2 header alone cannot detect a stale revision.
                direct = output(pair / CORE, ".", cwd=repo, env=env)
                header = json.loads(direct.splitlines()[0])
                if header["identity_revision"] != rows[0]["identity_revision"]:
                    sys.exit("Standalone Rust identity revision differs from host")
            if (rows[-1]["record_type"] != "summary" or rows[-1]["partial_failures"]
                    or not any(r.get("name") == "Start" for r in rows)
                    or not any(r.get("type") == "DEFINES" for r in rows)):
                sys.exit(f"Incomplete Rust smoke fixture ({profile})")
            if profile == "full" and not any(
                    r.get("id") == "external:route:/demo" and r.get("file_path") == "routes.go"
                    and r.get("source_symbol") == "Handler" and r.get("start_line") == 4
                    for r in rows):
                sys.exit("Rust smoke fixture is missing route handler evidence")
        (repo / "demo.go").write_text("package demo\nfunc Start() {}\nfunc Stop() {}\n")
        run("git", "-c", "user.name=Smoke", "-c", "user.email=smoke@example.invalid",
            "commit", "-qam", "edit", cwd=repo, env=env)
        cmd = [pair / HOST, "diff", "--repo", ".", "--json", "--base", "HEAD~1", "--head", "HEAD"]
        result = output(*cmd, cwd=repo, env=env)
        if b"Start" not in result or not json.loads(result):
            sys.exit("Rust diff missed the change")
        missing = dict(env, ENTIRE_GRAPH_RUST_BINARY=str(repo / CORE))
        if subprocess.run(cmd, cwd=repo, env=missing, capture_output=True).returncode == 0:
            sys.exit("Missing Rust companion silently succeeded")


def verify_release(pair):
    # Verify both distribution paths. The index installer extracts only HOST
    # and on Unix puts a link to it in a separate bin directory.
    if not (pair / CORE).is_file():
        sys.exit(f"Archive is missing {CORE}")
    smoke(pair)
    # Check shared suffixes, CRLF and native paths on each archive target.
    env = dict(os.environ, ENTIRE_GRAPH_ENGINE="rust", ENTIRE_GRAPH_RUST_BINARY=str(pair / CORE))
    run("go", "test", "-count=1", "-run",
        "^TestScript(LanguageEngines|SharedExtensions|NativePaths)$",
        "./internal/sem", cwd=ROOT, env=env)
    with tempfile.TemporaryDirectory() as tmp:
        installed = Path(tmp) / "pkg"
        installed.mkdir()
        shutil.copy2(pair / HOST, installed / HOST)
        launcher = installed
        if os.name != "nt":
            launcher = Path(tmp) / "bin"
            launcher.mkdir()
            (launcher / HOST).symlink_to(installed / HOST)
        smoke(launcher, probe_core=False)
        copies = list(installed.glob("standalone-graph-*"))
        if len(copies) != 1 or not filecmp.cmp(pair / CORE, copies[0], shallow=False):
            sys.exit("Installed companion does not match the archive")
        # Simulate upgrading just the host over a stale full installation.
        copies[0].unlink()
        (installed / CORE).write_bytes(b"stale")
        (installed / CORE).chmod(0o755)
        smoke(launcher, probe_core=False)
        if not filecmp.cmp(pair / CORE, copies[0], shallow=False):
            sys.exit("Stale sibling displaced the bundled release")


HOST_TESTS = (
    "inventory::platform::tests::constraints",
    "inventory::standalone_git_disables_transport_and_lazy_fetch",
)


def host_tests(dest, flags):
    # The companion action caches this directory on exact build inputs. Only
    # standalone-graph* is uploaded to consumers. Run the tests even on a hit.
    binary = dest / ("host-tests" + SUFFIX)
    if not binary.is_file():
        messages = output("cargo", "test", *flags, "--bin", "standalone-graph",
                          "--no-run", "--message-format=json-render-diagnostics", env=cargo_environment())
        artifacts = (json.loads(line) for line in messages.splitlines())
        executable, = (row["executable"] for row in artifacts
                       if row["reason"] == "compiler-artifact" and row.get("executable")
                       and row["profile"]["test"] and row["target"]["name"] == "standalone-graph")
        dest.mkdir(parents=True, exist_ok=True)
        shutil.copy2(executable, binary)
    # libtest accepts stale filters and ignored tests with exit status zero.
    try:
        result = output(binary, "--exact", *HOST_TESTS, "--format=pretty", "--color=never",
                        "--test-threads=1", text=True)
    except subprocess.CalledProcessError as error:
        print(error.output or "", end="")
        raise
    print(result, end="")
    for name in HOST_TESTS:
        if result.splitlines().count(f"test {name} ... ok") != 1:
            sys.exit(f"Native Rust test did not pass exactly once: {name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["build", "test", "host-tests", "stage", "smoke", "verify-release"])
    parser.add_argument("directory", nargs="?", type=Path, default=ROOT)
    args = parser.parse_args()
    dest = args.directory.resolve()
    if args.action == "verify-release":
        verify_release(dest)
        return
    if args.action == "smoke":
        smoke(dest)
        return
    os.chdir(ROOT)
    flags = ["--release", "--locked", "--manifest-path", MANIFEST]
    if args.action == "host-tests":
        host_tests(dest, flags)
        return
    env = cargo_environment()
    if args.action == "test":
        run("cargo", "fmt", "--manifest-path", MANIFEST, "--", "--check", env=env)
        run("cargo", "test", *flags, env=env)
        return
    run("cargo", "build", *flags, env=env)
    config = json.loads(output("cargo", "metadata", "--format-version", "1",
                               "--locked", "--manifest-path", MANIFEST, env=env))
    dest.mkdir(parents=True, exist_ok=True)
    # Never truncate the executable while a test or a local plugin is using it.
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        staged = Path(tmp) / CORE
        shutil.copy2(Path(config["target_directory"]) / "release" / CORE, staged)
        staged.replace(dest / CORE)
    if args.action == "stage":
        virtual = ROOT / "internal/sem"
        digest = dest / "standalone-graph.sha256"
        packed = dest / "standalone-graph.bin.zst"
        with packed.open("wb") as target:
            run("go", "run", "./scripts/pack-companion.go", dest / CORE, digest, stdout=target)
        overlay = {"Replace": {
            str(virtual / packed.name): str(packed),
            str(virtual / "standalone-graph.sha256"): str(digest),
        }}
        (dest / "overlay.json").write_text(json.dumps(overlay), encoding="utf-8")
        (dest / "NOTICES-RUST").write_text(notices(config["packages"]), encoding="utf-8")


if __name__ == "__main__":
    main()
