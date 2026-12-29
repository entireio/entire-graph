#!/usr/bin/env python3
"""Compare the fixture-corpus records of the working tree against its merge base.

The local form of the CI job in .github/workflows/merge-base-compare.yml: it
finds the merge base of HEAD and the base branch (origin/main by default),
builds that commit and the working tree, replays the fixture corpus through
both builds in every profile, and fails when a symbol or relation the merge
base records is absent from the working tree's output and not listed in
a file of tools/mergebasecompare/intended-removals/. See tools/mergebasecompare/README.md.

Verified local baseline builds and fixture snapshots can be reused across
worktrees. Each working tree has its own Cargo dependency cache.

Runs on Linux and macOS; see tools/mergebasecompare/README.md.
"""
import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shlex
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile


ROOT = Path(__file__).resolve().parents[1]
INTENDED = "tools/mergebasecompare/intended-removals"
# A merge base from before the directory holds one list instead.
INTENDED_SINGLE = "tools/mergebasecompare/intended-removals.txt"


def git(*args, cwd=ROOT):
    return subprocess.check_output(("git",) + args, cwd=cwd, text=True).strip()


def intended(src):
    """The intended removals of a source tree: its directory, or its single list."""
    return src / INTENDED if (src / INTENDED).is_dir() else src / INTENDED_SINGLE


def default_cache():
    base = os.environ.get("XDG_CACHE_HOME") or os.path.join(Path.home(), ".cache")
    return Path(base) / "entire-graph-merge-base-compare"


def digest_stream(handle):
    digest = hashlib.sha256()
    for block in iter(lambda: handle.read(1024 * 1024), b""):
        digest.update(block)
    return digest.hexdigest()


def digest_file(path):
    with path.open("rb") as handle:
        return digest_stream(handle)


def fingerprint(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def native_files(src, env):
    """cgo misses native headers and sources outside a package directory."""
    roots = [src / "internal/sem/grammars", src / "internal/sem/zsh",
             src / "internal/physicalcpu", src / "rust/graph-core/worker_memory.c"]
    module = json.loads(subprocess.check_output(
        ["go", "mod", "download", "-json", "github.com/smacker/go-tree-sitter"], cwd=src, env=env))
    roots.append(Path(module["Dir"]))
    files = {}
    for i, root in enumerate(roots):
        for path in ([root] if root.is_file() else root.rglob("*")):
            if path.is_file():
                files[f"{i}/{path.relative_to(root)}"] = digest_file(path)
    return fingerprint(files)


# cc-rs reads scalar tools in priority order and combines flags from every
# applicable level. Include even masked settings instead of guessing Cargo's
# host, target or build kind. Raw and normalized target suffixes both count.
# Match the longer CC_MASM_ASM family before the CC_ prefix.
NATIVE_TOOLS = ("CC_MASM_ASM", "CC", "CXX", "AR", "RANLIB", "NVCC", "LD")
NATIVE_OPTIONS = ("CFLAGS", "CPPFLAGS", "CXXFLAGS", "ARFLAGS", "RANLIBFLAGS",
                  "CXXSTDLIB", "CXXSTDLIB_STATIC", "LDFLAGS")
NATIVE_CONTROLS = {
    "CC_SHELL_ESCAPED_FLAGS", "CC_KNOWN_WRAPPER_CUSTOM", "CC_FORCE_DISABLE",
    "CC_PREFER_CLANG_CL_OVER_MSVC", "CC_REPRODUCIBLE_CODEVIEW", "CC_ENABLE_DEBUG_OUTPUT",
    "CRATE_CC_NO_DEFAULTS", "CPATH", "COMPILER_PATH", "GCC_EXEC_PREFIX",
    "LD_LIBRARY_PATH", "LD_PRELOAD", "C_INCLUDE_PATH", "CPLUS_INCLUDE_PATH",
    "OBJC_INCLUDE_PATH", "OBJCPLUS_INCLUDE_PATH",
    "CCC_OVERRIDE_OPTIONS", "CLANG_NO_DEFAULT_CONFIG", "LIBRARY_PATH", "SOURCE_DATE_EPOCH",
    "SDKROOT", "DEVELOPER_DIR", "TOOLCHAINS", "MACOSX_DEPLOYMENT_TARGET",
    "IPHONEOS_DEPLOYMENT_TARGET", "TVOS_DEPLOYMENT_TARGET", "WATCHOS_DEPLOYMENT_TARGET",
    "XROS_DEPLOYMENT_TARGET", "RC_DEBUG_OPTIONS", "RC_DEBUG_PREFIX_MAP", "ZIG_LIB_DIR",
    "ZIG_LIBC", "WASI_SDK_PATH", "WASI_SYSROOT", "WASM_MUSL_SYSROOT",
}


def native_kind(name):
    """Classify overrides without treating loader and driver controls as commands."""
    if name in NATIVE_CONTROLS or name == "CROSS_COMPILE":
        return "setting"
    if name.startswith("CARGO_TARGET_") and name.endswith("_LINKER"):
        return "tool"
    for var in NATIVE_TOOLS + NATIVE_OPTIONS:
        if name in (var, "HOST_" + var, "TARGET_" + var):
            return "tool" if var in NATIVE_TOOLS else "setting"
        if name.startswith(var + "_"):
            # cc accepts both raw triples and their underscore spelling.
            # Keep other prefixed settings in the key without probing PATH.
            suffix = name[len(var) + 1:]
            if var in NATIVE_TOOLS and re.fullmatch(r"[a-z0-9.]+(?:[-_][a-z0-9.]+)+", suffix):
                return "tool"
            return "setting"
    return None


def native_inputs(env, *, report_bypass=False):
    """Return native overrides and tool identities, or None for untrackable commands."""
    def bypass(reason):
        if report_bypass:
            print(f"baseline cache bypass: {reason}", file=sys.stderr)
        return None

    if "CROSS_COMPILE" in env:
        return bypass("CROSS_COMPILE is set")
    settings = {}
    tools = {}
    for name, value in env.items():
        kind = native_kind(name)
        if kind is None:
            continue
        settings[name] = value
        if kind != "tool":
            continue
        # A command line can contain wrappers and additional executables.
        # Relative paths can resolve differently in each build directory.
        if any(c.isspace() for c in value):
            return bypass(f"{name!r} contains whitespace")
        path = shutil.which(value, path=env.get("PATH"))
        if not path or not os.path.isabs(path) or not Path(path).is_file():
            return bypass(f"{name!r} did not resolve to an absolute executable")
        try:
            tools[name] = (path, digest_file(Path(path)))
        except OSError:
            return bypass(f"cannot read executable for {name!r}")
    return settings, tools


def build_inputs(src, env, *, report_bypass=False):
    """Return the build key, cgo environment and candidate dependency key."""
    def output(*args):
        return subprocess.check_output(args, cwd=src, env=env, text=True).strip()

    go = json.loads(output("go", "env", "-json", "GOOS", "GOARCH", "GOHOSTOS", "GOHOSTARCH",
                           "GOAMD64", "GOARM64", "GOVERSION", "GOROOT", "GOFLAGS", "GOEXPERIMENT",
                           "CGO_ENABLED", "CGO_CFLAGS", "CGO_CPPFLAGS", "CGO_CXXFLAGS", "CGO_LDFLAGS",
                           "CC", "CXX", "AR"))
    tools = {}
    for command in ["go", "cargo", "rustc", "git", "cc", "c++", "ar", "ld", sys.executable,
                    go["CC"], go["CXX"], go["AR"], env.get("RUSTC"), env.get("RUSTC_WRAPPER"),
                    env.get("RUSTC_WORKSPACE_WRAPPER")]:
        if command:
            path = shutil.which(shlex.split(command)[0])
            if path:
                tools[path] = digest_file(Path(path))
    native = native_inputs(env, report_bypass=report_bypass)
    settings = {k: v for k, v in env.items() if k == "PKG_CONFIG_PATH" or k.startswith((
        "RUST", "CARGO_PROFILE_", "CARGO_BUILD_", "CARGO_TARGET_", "CARGO_ENCODED_",
        "CARGO_INCREMENTAL", "CGO_", "GO", "ENTIRE_GRAPH_")) and k not in {
            "CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR",
            "GOCACHE", "ENTIRE_GRAPH_RUST_BINARY"}}
    configs = []
    for directory in [Path(env.get("CARGO_HOME", Path.home() / ".cargo")),
                      *(parent / ".cargo" for parent in (src, *src.parents))]:
        for name in ("config", "config.toml"):
            path = directory / name
            if path.is_file():
                configs.append((str(path.relative_to(src) if path.is_relative_to(src) else path), digest_file(path)))
    # Local native sources affect the package but need not invalidate
    # third-party objects built by the same toolchain.
    toolchain = fingerprint([go, native, settings, tools, configs,
                             output(env.get("RUSTC") or "rustc", "-vV"), output("cargo", "-V"),
                             output(*shlex.split(go["CC"]), "--version"), platform.platform()])
    key = fingerprint([toolchain, native_files(src, env)])
    if native is None:
        # Bypass even cgo's own cache when the compiler cannot be identified.
        key = toolchain = None
    # Preserve a configured GOENV default when adding the native dependency stamp.
    flags = (go["CGO_CPPFLAGS"] + " -DENTIRE_GRAPH_NATIVE_" + (key or os.urandom(32).hex())).strip()
    return key, dict(env, CGO_CPPFLAGS=flags), toolchain


def build_env(sccache):
    # Compare each source tree using its own module graph.
    env = dict(os.environ, GOWORK="off")
    if sccache and "RUSTC_WRAPPER" not in env:
        wrapper = shutil.which("sccache")
        if wrapper:
            env["RUSTC_WRAPPER"] = wrapper
        else:
            print("sccache not found, using Cargo directly", file=sys.stderr)
    return env


def cargo_env(directory, env):
    target = str(directory / "target")
    return dict(env, CARGO_TARGET_DIR=target, CARGO_BUILD_TARGET_DIR=target,
                CARGO_BUILD_BUILD_DIR=str(directory / "build"))


def package_inputs(src):
    """Include local build.rs inputs as well as the Rust sources, regardless of mtime."""
    crate = src / "rust/graph-core"
    files = [
        crate / "Cargo.toml", crate / "Cargo.lock", crate / "build.rs",
        crate / "worker_memory.c", src / "internal/physicalcpu/physicalcpu.c",
    ]
    for tree in (crate / "src", src / "internal/identity/revisions"):
        files.extend(tree.rglob("*"))
    digest = hashlib.sha256()
    for path in sorted(files):
        if path.is_file():
            digest.update(os.fsencode(path.relative_to(src)) + b"\0")
            digest.update(bytes.fromhex(digest_file(path)))
    return digest.digest()


@contextmanager
def cargo_build(src, dest, cache, *, toolchain, env=None):
    """Give baselines fresh directories and each checkout a private, locked cache."""
    if env is None:
        env = os.environ
    if cache is None or toolchain is None:
        with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
            yield cargo_env(Path(tmp), env)
        return

    import fcntl

    key = hashlib.sha256(os.fsencode(src)).hexdigest()
    cargo = cache / "worktrees" / key
    cargo.mkdir(parents=True, exist_ok=True)
    with (cargo / "lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        env = cargo_env(cargo, env)
        identity = bytes.fromhex(toolchain)
        flags = hashlib.sha256(os.fsencode(env.get("CGO_CPPFLAGS", ""))).digest()
        inputs = identity + package_inputs(src) + flags
        stamp = cargo / "inputs"
        previous = stamp.read_bytes() if stamp.is_file() else b""
        stamp.unlink(missing_ok=True)
        if previous != inputs and ((cargo / "target").exists() or (cargo / "build").exists()):
            # Cargo tracks compiler paths, not replacements at the same path.
            # Keep dependencies only for a complete, matching toolchain stamp.
            clean = ["cargo", "clean", "--release", "--locked"]
            if len(previous) == len(inputs) and previous.startswith(identity):
                clean.extend(["--package", "standalone-graph"])
            subprocess.run([*clean, "--manifest-path", "rust/graph-core/Cargo.toml"],
                           check=True, cwd=src, env=env)
        # Hold the lock until graph-core.py has copied the binary out. On
        # failure, leave no stamp that could validate a partial build.
        yield env
        stamp.write_bytes(inputs)


def build(src, dest, *, env, cache=None, toolchain=None):
    """Build entire-graph and standalone-graph from src into dest."""
    dest.mkdir(parents=True, exist_ok=True)
    with cargo_build(src, dest, cache, toolchain=toolchain, env=env) as cargo:
        subprocess.run([sys.executable, str(src / "scripts/graph-core.py"), "build", str(dest)],
                       check=True, env=cargo, cwd=src)
    subprocess.run(["go", "build", "-buildvcs=false", "-o", str(dest / "entire-graph"), "./cmd/entire-graph"],
                   check=True, cwd=src, env=env)


def extract(commit, dest):
    """Write the tree of commit into dest, without a repository."""
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["git", "--no-replace-objects", "archive", "--format=tar", commit], check=True, cwd=ROOT, stdout=archive)
        archive.seek(0)
        digest = digest_stream(archive)
        archive.seek(0)
        with tarfile.open(fileobj=archive) as tar:
            tar.extractall(dest, filter="tar")
        return digest


BINARIES = ("entire-graph", "standalone-graph")


def private_cache(root):
    """Only execute artifacts from a local directory owned by this user."""
    root.mkdir(mode=0o700, parents=True, exist_ok=True)
    for directory in (root, root / "v4"):
        directory.mkdir(mode=0o700, exist_ok=True)
        info = directory.lstat()
        if (not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid()
                or info.st_mode & (0o022 if directory == root else 0o077)):
            sys.exit(f"unsafe comparison cache {directory}: choose a private --cache-dir or --no-cache")
    return root / "v4"


def binary_manifest(directory, key):
    if directory.is_symlink():
        raise ValueError("linked build entry")
    hashes = {}
    for name in BINARIES:
        path = directory / name
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or not info.st_size or not info.st_mode & stat.S_IXUSR:
            raise ValueError(f"incomplete binary: {path}")
        hashes[name] = digest_file(path)
    return fingerprint([key, hashes])


def merge_base_build(cache, key, src, dest, env):
    """Serialize producers, then verify a private copy before any execution."""
    import fcntl

    entry = cache / key
    with (cache / (key + ".lock")).open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            marker = entry / "manifest"
            if entry.is_symlink() or not stat.S_ISREG(marker.lstat().st_mode):
                raise ValueError("invalid manifest")
            expected = marker.read_bytes()
            dest.mkdir()
            for name in BINARIES:
                if not stat.S_ISREG((entry / name).lstat().st_mode):
                    raise ValueError("invalid cached binary")
                shutil.copy(entry / name, dest / name)
            if binary_manifest(dest, key).encode() == expected:
                print(f"baseline build hit {key}", file=sys.stderr)
                return
        except (OSError, ValueError):
            pass

        print(f"baseline build miss {key}", file=sys.stderr)
        if dest.exists():
            shutil.rmtree(dest)
        build(src, dest, env=env)
        with tempfile.TemporaryDirectory(dir=cache) as tmp:
            staged = Path(tmp) / "pair"
            shutil.copytree(dest, staged)
            for name in BINARIES:
                (staged / name).chmod(0o500)
            manifest = binary_manifest(dest, key)
            if binary_manifest(staged, key) != manifest:
                raise ValueError("baseline changed while staging")
            (staged / "manifest").write_text(manifest)
            if entry.exists() or entry.is_symlink():
                entry.rename(Path(tmp) / "invalid")
            staged.rename(entry)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base-ref", default="origin/main", help="branch to take the merge base with (default origin/main)")
    parser.add_argument("--no-fetch", action="store_true", help="do not fetch the base branch first")
    parser.add_argument("--cache-dir", type=Path, default=Path(os.environ.get("ENTIRE_GRAPH_COMPARE_CACHE", default_cache())),
                        help="where merge-base builds are kept")
    parser.add_argument("--no-cache", action="store_true", help="use private fresh comparison builds and snapshots")
    parser.add_argument("--sccache", action="store_true", help="use sccache for Cargo if installed")
    parser.add_argument("--jobs", type=int, default=os.cpu_count() or 1, help="fixtures compared at once")
    parser.add_argument("--summary", type=Path, help="also write the Markdown summary to this file")
    args = parser.parse_args()
    if os.name == "nt":
        parser.exit(2, "mergebasecompare: the step that writes each corpus fixture to disk cannot create "
                       "some of its file names on Windows; run the comparison on Linux or macOS (CI runs it on Linux)\n")

    remote, _, branch = args.base_ref.partition("/")
    if not args.no_fetch and branch and remote in git("remote").split():
        subprocess.run(["git", "fetch", "--quiet", remote, branch], check=True, cwd=ROOT)
    base = git("merge-base", args.base_ref, "HEAD")
    print(f"merge base of {args.base_ref} and HEAD: {base}", file=sys.stderr)

    cache = None if args.no_cache else private_cache(args.cache_dir.absolute())
    with tempfile.TemporaryDirectory(prefix="compare-", dir=cache) as tmp:
        head = Path(tmp)
        based = head / "base"
        src = based / "src"
        archive = extract(base, src)
        env = build_env(args.sccache)
        inputs, baseline, _ = build_inputs(src, env, report_bypass=cache is not None)
        key = fingerprint([base, archive, inputs, digest_file(Path(__file__))])
        reuse_baseline = cache is not None and inputs is not None
        if not reuse_baseline:
            build(src, based / "bin", env=baseline)
        else:
            merge_base_build(cache, key, src, based / "bin", baseline)
        _, candidate, toolchain = build_inputs(ROOT, env)
        build(ROOT, head / "bin", cache=cache, toolchain=toolchain, env=candidate)
        tool = head / "mergebasecompare"
        # The collector controls materialization and snapshot invocation. Keep
        # its digest independent of checkout paths and unrelated VCS metadata.
        subprocess.run(["go", "build", "-trimpath", "-buildvcs=false", "-o", str(tool),
                        "./tools/mergebasecompare"], check=True, cwd=ROOT)
        dirty = " with uncommitted changes" if git("status", "--porcelain") else ""
        command = [
            str(tool), "run",
            "--base-graph", str(based / "bin" / "entire-graph"),
            "--base-core", str(based / "bin" / "standalone-graph"),
            "--head-graph", str(head / "bin" / "entire-graph"),
            "--head-core", str(head / "bin" / "standalone-graph"),
            "--base-src", str(based / "src"), "--head-src", str(ROOT),
            "--base-label", base[:12], "--head-label", git("rev-parse", "--short=12", "HEAD") + dirty,
            "--intended-base", str(intended(based / "src")), "--intended-head", str(ROOT / INTENDED),
            "--jobs", str(args.jobs),
        ]
        if reuse_baseline:
            command += ["--base-cache", str(cache / "snapshots" / f"{key}-{digest_file(tool)}")]
        if args.summary:
            args.summary.unlink(missing_ok=True)
            command += ["--summary", str(args.summary.resolve())]
        # Keep committed fixture IDs stable between local replays, including
        # uncached checks. The collector still keys the actual Git commit.
        replay = dict(os.environ, GIT_AUTHOR_DATE="2000-01-01T00:00:00Z",
                      GIT_COMMITTER_DATE="2000-01-01T00:00:00Z")
        return subprocess.run(command, env=replay).returncode


if __name__ == "__main__":
    sys.exit(main())
