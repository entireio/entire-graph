"""Offline regressions for the local merge-base comparison driver."""
from concurrent.futures import ThreadPoolExecutor
import importlib.util
from io import StringIO
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().with_name("merge-base-compare.py")
spec = importlib.util.spec_from_file_location("compare", SCRIPT)
compare = importlib.util.module_from_spec(spec)
spec.loader.exec_module(compare)


def fixture_env():
    # Exact hit counts require the fixture to own all native overrides.
    return {k: v for k, v in os.environ.items()
            if not k.startswith("GIT_") and compare.native_kind(k) is None}


class LocalBuilds(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.cache = self.root / "cache"

    def native_inputs(self, env):
        # Keep compiler probes deterministic without invoking a real build.
        go = '{"CC":"cc","CXX":"c++","AR":"ar","CGO_CPPFLAGS":"-DPRIVATE=1"}'
        with patch.object(compare.subprocess, "check_output", side_effect=[go, "rustc", "cargo", "cc"]), \
                patch.dict(os.environ, {"PATH": ""}), \
                patch.object(compare, "native_files", return_value="sources"), \
                patch.object(compare.platform, "platform", return_value="platform"):
            return compare.build_inputs(self.root, dict(env, CARGO_HOME=str(self.root)))

    def test_host_cflags_change_build_key(self):
        slow, env, slow_tools = self.native_inputs({"HOST_CFLAGS": "-O0"})
        fast, other, fast_tools = self.native_inputs({"HOST_CFLAGS": "-O3"})
        self.assertNotEqual(slow, fast)
        self.assertNotEqual(slow_tools, fast_tools)
        self.assertNotEqual(env["CGO_CPPFLAGS"], other["CGO_CPPFLAGS"])
        self.assertEqual(self.native_inputs({"HOST_CFLAGS": "-O0"})[0], slow)

    def test_native_override_variants(self):
        compiler = self.root / "compiler"
        compiler.write_text("first")
        compiler.chmod(0o700)
        env = {"PATH": str(self.root)}
        plain = compare.native_inputs(env)
        tools = ("CC", "CXX", "AR", "RANLIB", "NVCC", "CC_MASM_ASM", "LD")
        options = ("CFLAGS", "CPPFLAGS", "CXXFLAGS", "ARFLAGS", "RANLIBFLAGS",
                   "CXXSTDLIB", "CXXSTDLIB_STATIC", "LDFLAGS")
        for name in tools + options:
            for form in (name, "HOST_" + name, "TARGET_" + name, name + "_thumbv8m.main-none-eabi",
                         name + "_thumbv8m_main_none_eabi"):
                with self.subTest(setting=form):
                    override = {**env, form: "compiler" if name in tools else "-DVALUE"}
                    first = compare.native_inputs(override)
                    self.assertIsNotNone(first)
                    self.assertNotEqual(first, plain)
                    self.assertEqual(first, compare.native_inputs(override))
                    if name in tools:
                        compiler.write_text("second")
                        self.assertNotEqual(first, compare.native_inputs(override))
                        compiler.write_text("first")
                    else:
                        self.assertNotEqual(first, compare.native_inputs({**env, form: ""}))
        for name in ("CRATE_CC_NO_DEFAULTS", "CC_SHELL_ESCAPED_FLAGS", "CC_FORCE_DISABLE",
                     "CC_KNOWN_WRAPPER_CUSTOM", "CCC_OVERRIDE_OPTIONS", "COMPILER_PATH"):
            with self.subTest(setting=name):
                self.assertNotEqual(compare.native_inputs({name: "1"}), plain)
        self.assertIsNone(compare.native_inputs({"CROSS_COMPILE": "prefix-"}))
        self.assertNotEqual(compare.native_inputs({**env, "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER": "compiler"}),
                            plain)
        for command in ("missing", "wrapper compiler", "./compiler"):
            self.assertIsNone(compare.native_inputs({**env, "HOST_CC": command}))

    def test_prefixed_settings_are_not_tools(self):
        for name in ("LD_BIND_NOW", "LD_DEBUG", "LD_RUN_PATH", "NVCC_PREPEND_FLAGS",
                     "NVCC_APPEND_FLAGS", "CC_EXTRA", "AR_OPTIONS"):
            with self.subTest(name=name), patch.object(shutil, "which", return_value=None) as lookup:
                first = compare.native_inputs({name: "one"})
                self.assertIsNotNone(first)
                self.assertEqual(first, compare.native_inputs({name: "one"}))
                self.assertNotEqual(first, compare.native_inputs({name: "two"}))
                lookup.assert_not_called()

    def test_fixture_env_ignores_native_overrides(self):
        inherited = {"CC": "wrapper cc", "CROSS_COMPILE": "prefix-", "HOST_CFLAGS": "-O3",
                     "TARGET_CXX": "wrapper c++", "AR_aarch64-apple-darwin": "custom",
                     "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER": "wrapper ld", "LD_DEBUG": "libs"}
        with patch.dict(os.environ, dict(inherited, PATH="tools"), clear=True):
            self.assertEqual(fixture_env(), {"PATH": "tools"})

    def test_bypass_identifies_setting_without_value(self):
        for name, value in (("CROSS_COMPILE", "private-prefix-"), ("HOST_CC", "private-wrapper cc"),
                            ("CC_x86_64_unknown_linux_gnu", "private-missing")):
            with self.subTest(name=name), patch.object(sys, "stderr", new_callable=StringIO) as err:
                env = {"PATH": str(self.root), name: value}
                self.assertIsNone(compare.native_inputs(env))
                self.assertEqual(err.getvalue(), "")
                self.assertIsNone(compare.native_inputs(env, report_bypass=True))
                self.assertIn(name, err.getvalue())
                self.assertNotIn(value, err.getvalue())

    def test_windows_refuses_before_fetch_or_build(self):
        # Keep pathlib on the host platform while simulating a driver without fcntl.
        with patch.object(compare, "os", wraps=os) as system, patch.dict(sys.modules, fcntl=None), \
                patch.object(sys, "argv", [str(SCRIPT)]), patch.object(sys, "stderr", new_callable=StringIO) as err, \
                patch.object(subprocess, "run", side_effect=AssertionError("unexpected subprocess")):
            system.name = "nt"
            with self.assertRaises(SystemExit) as exit_status:
                compare.main()
        self.assertEqual(exit_status.exception.code, 2)
        self.assertEqual(err.getvalue(),
                         "mergebasecompare: the step that writes each corpus fixture to disk cannot create "
                         "some of its file names on Windows; run the comparison on Linux or macOS (CI runs it on Linux)\n")

    @unittest.skipIf(os.name == "nt", "the local comparison requires Linux or macOS")
    def test_older_working_tree_with_cold_and_warm_cache(self):
        # Use the real driver, Git archive and Cargo. A path assertion alone
        # would miss Cargo reusing intermediates under another configured path.
        repo = self.root / "repo"
        crate = repo / "rust/graph-core"
        (crate / "src").mkdir(parents=True)
        (repo / "scripts").mkdir()
        for script in (SCRIPT, SCRIPT.with_name("graph-core.py")):
            shutil.copy2(script, repo / "scripts")
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "standalone-graph"\nversion = "0.1.0"\nedition = "2021"\n'
            '[dependencies]\ngrammar = { path = "grammar" }\n')
        grammar = crate / "grammar"
        (grammar / "src").mkdir(parents=True)
        (grammar / "Cargo.toml").write_text('[package]\nname = "grammar"\nversion = "0.1.0"\nedition = "2021"\n')
        (grammar / "src/lib.rs").write_text("pub fn parse() {}\n")
        revision = repo / "internal/identity/revisions/core"
        worker = crate / "worker_memory.c"
        cpu = repo / "internal/physicalcpu/physicalcpu.c"
        for path in (revision, worker, cpu):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("")
        # Expose the watched inputs in the executable without fetching the cc crate.
        (crate / "build.rs").write_text("""
fn main() {
    let mut suffix = String::new();
    for path in ["../../internal/identity/revisions/core", "worker_memory.c",
                 "../../internal/physicalcpu/physicalcpu.c"] {
        println!("cargo:rerun-if-changed={path}");
        suffix.push_str(&std::fs::read_to_string(path).unwrap());
    }
    println!("cargo:rustc-env=SUFFIX={suffix}");
}
""")
        source = crate / "src/main.rs"

        # Only the Go host and corpus runner are doubles. Report what the
        # selected companions actually execute, including the equal-input case.
        go = self.root / "go"
        go.write_text("""#!/bin/sh
set -eu
if [ "$1" = env ]; then
    echo '{"CC":"cc","CXX":"c++","AR":"ar","CGO_CPPFLAGS":""}'
    exit 0
fi
if [ "$1" = mod ]; then printf '{"Dir":"%s"}' "$NATIVE"; exit 0; fi
while [ "$1" != -o ]; do shift; done
case "$2" in
    */entire-graph) echo "$CGO_CPPFLAGS" > "$2"; chmod +x "$2"; echo "$CGO_CPPFLAGS" >> "$HOSTS" ;;
    */mergebasecompare) cp "$RUNNER" "$2" ;;
    *) exit 1 ;;
esac
""")
        runner = self.root / "runner"
        runner.write_text("""#!/bin/sh
set -eu
cache=disabled
while [ "$#" -gt 0 ]; do
    if [ "$1" = --base-cache ]; then cache=$2; fi
    case "$1" in
        --base-core) base=$2 ;;
        --head-core) head=$2 ;;
    esac
    shift
done
echo "$cache" >> "$SNAPSHOTS"
"$base"
"$head"
""")
        go.chmod(0o755)
        runner.chmod(0o755)
        env = fixture_env()
        native = self.root / "external"
        native.mkdir()
        header = native / "api.h"
        header.write_text("original")
        hosts = self.root / "hosts"
        snapshots = self.root / "snapshots"
        env.update(NATIVE=str(native), HOSTS=str(hosts), SNAPSHOTS=str(snapshots))
        env.update(CARGO_HOME=str(self.root / "cargo"), CARGO_NET_OFFLINE="true",
                   PATH=str(self.root) + os.pathsep + os.environ["PATH"], RUNNER=str(runner),
                   GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_SYSTEM=os.devnull)
        for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
            env.pop(key, None)

        def run(*args):
            return subprocess.check_output(args, cwd=repo, text=True, env=env).splitlines()

        def write(value):
            source.write_text(f'fn main() {{ grammar::parse(); println!(concat!("{value}", env!("SUFFIX"))); }}\n')

        def commit_source(value):
            write(value)
            run("git", "add", "scripts", crate / "Cargo.toml", crate / "Cargo.lock",
                crate / "build.rs", grammar, source, revision, worker, cpu)
            run("git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid",
                "commit", "-qm", value)

        run("git", "init", "-q")
        write("ordinary")
        run("cargo", "generate-lockfile", "--offline", "--manifest-path", crate / "Cargo.toml")
        run("cargo", "build", "--quiet", "--locked", "--release", "--manifest-path", crate / "Cargo.toml")
        normal = crate / "target/release/standalone-graph"
        before = normal.read_bytes(), normal.stat().st_mtime_ns
        commit_source("base")
        commit, = run("git", "rev-parse", "HEAD")
        commit_source("head")
        legacy = self.cache / "v3" / commit
        legacy.mkdir(parents=True)
        (legacy / ".built").touch()
        # Count real compilations, independent of Cargo's log format.
        wrapper = self.root / "rustc-wrapper"
        wrapper.write_text("""#!/bin/sh
case " $* " in
    *" --emit"*) echo "$CARGO_MANIFEST_DIR" >> "$COMPILES" ;;
esac
exec "$@"
""")
        wrapper.chmod(0o755)
        compiles = self.root / "compiles"
        env.update(RUSTC_WRAPPER=str(wrapper), COMPILES=str(compiles))
        overrides = self.root / "overrides"
        env.update(CARGO_TARGET_DIR=str(overrides / "target"),
                   CARGO_BUILD_TARGET_DIR=str(overrides / "other-target"),
                   CARGO_BUILD_BUILD_DIR=str(overrides / "build"))
        command = (sys.executable, "-I", "scripts/merge-base-compare.py",
                   "--no-fetch", "--base-ref", commit, "--cache-dir", self.cache)
        for value in ("head", "changed", "base"):
            write(value)
            os.utime(source, (946684800, 946684800))
            self.assertEqual(run(*command), ["base", value])
            self.assertEqual((normal.read_bytes(), normal.stat().st_mtime_ns), before)
            self.assertFalse(overrides.exists())
            self.assertTrue((legacy / ".built").is_file())
        # A warm run without edits reuses the build script and executable.
        warm = compiles.read_bytes()
        self.assertEqual(run(*command), ["base", "base"])
        self.assertEqual(compiles.read_bytes(), warm)
        expected = "base"
        for path, suffix in ((revision, "-edited"), (worker, "-worker"), (cpu, "-cpu")):
            with self.subTest(input=path.name):
                path.write_text(suffix)
                os.utime(path, (946684800, 946684800))
                expected += suffix
                self.assertEqual(run(*command), ["base", expected])
        self.assertEqual((normal.read_bytes(), normal.stat().st_mtime_ns), before)
        self.assertFalse(overrides.exists())
        self.assertCountEqual([p.name for p in self.cache.iterdir()], ["v3", "v4"])
        # Only one cold dependency build per side, despite backdated edits.
        builds = compiles.read_text().splitlines()
        self.assertEqual(builds.count(str(grammar)), 1, builds)
        self.assertEqual(sum(Path(p).name == "grammar" for p in builds), 2, builds)
        # Seven candidate invocations, one shared baseline. Backdated external
        # headers must change both the build key and the cgo cache input.
        before = hosts.read_text().splitlines()
        self.assertEqual(len(before), 8)
        header.write_text("updated")
        os.utime(header, (946684800, 946684800))
        self.assertEqual(run(*command), ["base", expected])
        after = hosts.read_text().splitlines()
        self.assertEqual(len(after), 10)
        self.assertNotEqual(before[-1], after[-1])
        env["RUSTFLAGS"] = "--cfg fixture"
        self.assertEqual(run(*command), ["base", expected])
        self.assertEqual(len(hosts.read_text().splitlines()), 12)
        self.assertEqual(run(*command, "--no-cache"), ["base", expected])
        self.assertEqual(len(hosts.read_text().splitlines()), 14)
        dirs = snapshots.read_text().splitlines()
        self.assertEqual(dirs[-1], "disabled")
        self.assertEqual(dirs[:7], [dirs[0]] * 7)
        self.assertEqual(len(set(dirs[:-1])), 3)
        for directory in set(dirs[:-1]):
            path = Path(directory)
            self.assertEqual(path.parent, self.cache / "v4/snapshots")
            key, collector = path.name.split("-")
            self.assertTrue((self.cache / "v4" / key / "manifest").is_file())
            self.assertEqual(collector, compare.digest_file(runner))

        # Changing the collector invalidates streams but keeps the baseline pair.
        with runner.open("a") as script:
            script.write("# changed collector\n")
        self.assertEqual(run(*command), ["base", expected])
        updated = Path(snapshots.read_text().splitlines()[-1])
        self.assertEqual(updated.name.split("-"), [Path(dirs[-2]).name.split("-")[0], compare.digest_file(runner)])
        self.assertNotEqual(str(updated), dirs[-2])
        self.assertEqual(len(hosts.read_text().splitlines()), 15)

        # The baseline pair and its snapshot namespace must change together.
        # The candidate always builds and gets its own native input stamp.
        for flags, count in (("-O0", 17), ("-O3", 19), ("-O3", 20)):
            env["HOST_CFLAGS"] = flags
            self.assertEqual(run(*command), ["base", expected])
            self.assertEqual(len(hosts.read_text().splitlines()), count)
        slow, fast, warm = snapshots.read_text().splitlines()[-3:]
        self.assertNotEqual(slow, fast)
        self.assertEqual(fast, warm)
        stamps = hosts.read_text().splitlines()[-5:]
        self.assertNotEqual(stamps[1], stamps[3])
        self.assertEqual(stamps[3], stamps[4])

        # An opaque command must not share builds or snapshot paths.
        env["HOST_CC"] = "private-wrapper cc"
        self.assertEqual(run(*command), ["base", expected])
        self.assertEqual(snapshots.read_text().splitlines()[-1], "disabled")
        self.assertEqual(len(hosts.read_text().splitlines()), 22)

    @unittest.skipIf(os.name == "nt", "the local comparison requires Linux or macOS")
    def test_replaced_compiler_rebuilds_candidate_dependency(self):
        # Only linked output can catch Cargo keeping a dependency's old
        # native archive even though the comparison key changed.
        crate = self.root / "rust/graph-core"
        dep = crate / "grammar"
        (crate / "src").mkdir(parents=True)
        (dep / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[package]\nname = "standalone-graph"\nversion = "0.1.0"\nedition = "2021"\n'
            '[dependencies]\ngrammar = { path = "grammar" }\n')
        (crate / "src/main.rs").write_text('fn main() { println!("{}", grammar::value()); }')
        (dep / "Cargo.toml").write_text(
            '[package]\nname = "grammar"\nversion = "0.1.0"\nedition = "2021"\n')
        (dep / "src/lib.rs").write_text(
            'extern "C" { fn probe() -> i32; } pub fn value() -> i32 { unsafe { probe() } }')
        (dep / "probe.c").write_text("int probe(void) { return VALUE; }")
        # Model cc's environment tracking without fetching any crates.
        (dep / "build.rs").write_text("""
use std::{env, process::Command};
fn main() {
    println!("cargo:rerun-if-env-changed=HOST_CC");
    println!("cargo:rerun-if-changed=probe.c");
    let out = env::var("OUT_DIR").unwrap();
    let object = format!("{out}/probe.o");
    let archive = format!("{out}/libprobe.a");
    assert!(Command::new(env::var("HOST_CC").unwrap()).args(["-c", "probe.c", "-o", &object])
        .status().unwrap().success());
    assert!(Command::new("ar").args(["crs", &archive, &object]).status().unwrap().success());
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=probe");
}
""")
        compiler = self.root / "compiler"
        calls = self.root / "calls"
        env = dict(fixture_env(), HOST_CC=str(compiler), CALLS=str(calls),
                   CARGO_HOME=str(self.root), CARGO_NET_OFFLINE="true", CARGO_PROFILE_RELEASE_STRIP="none")
        subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=crate, env=env, check=True)

        def run(value, cache):
            compiler.write_text(f'#!/bin/sh\necho {value} >> "$CALLS"\nexec cc -DVALUE={value} "$@"\n')
            compiler.chmod(0o700)
            key, stamped, toolchain = self.native_inputs(env)
            self.assertIsNotNone(key)
            with compare.cargo_build(self.root, self.root / "bin", cache, toolchain=toolchain, env=stamped) as cargo:
                subprocess.run(["cargo", "build", "--release", "--locked", "--offline"],
                               cwd=crate, env=cargo, check=True)
                binary = Path(cargo["CARGO_TARGET_DIR"]) / "release/standalone-graph"
                return subprocess.check_output([binary], text=True, env=cargo).strip()

        self.assertEqual(run(1, self.cache), "1")
        self.assertEqual(run(1, self.cache), "1")
        self.assertEqual(calls.read_text().splitlines(), ["1"])
        # An edit confined to the root crate must retain compiled dependencies.
        with (crate / "src/main.rs").open("a") as source:
            source.write("\n")
        self.assertEqual(run(1, self.cache), "1")
        self.assertEqual(calls.read_text().splitlines(), ["1"])
        warm = run(2, self.cache)
        fresh = run(2, None)
        self.assertEqual(fresh, "2")
        self.assertEqual(warm, fresh)

    @unittest.skipIf(os.name == "nt", "the local comparison requires Linux or macOS")
    def test_candidate_legacy_stamp_and_opaque_tool(self):
        dest = self.root / "bin"
        key = "a" * 64
        cache = compare.private_cache(self.cache)
        with compare.cargo_build(self.root, dest, cache, toolchain=key) as env:
            target = Path(env["CARGO_TARGET_DIR"])
            target.mkdir()
        stamp = target.parent / "inputs"
        complete = stamp.read_bytes()
        self.assertEqual(len(complete), 96)
        # Early v4 stamps contained only the package and flag digests.
        # A short write can instead leave the toolchain prefix intact.
        for case, previous in (("early v4", complete[32:]), ("short write", complete[:-1])):
            with self.subTest(case=case), patch.object(compare.subprocess, "run") as clean:
                stamp.write_bytes(previous)
                with compare.cargo_build(self.root, dest, cache, toolchain=key):
                    pass
                clean.assert_called_once()
                self.assertNotIn("--package", clean.call_args.args[0])
                self.assertEqual(stamp.read_bytes(), complete)

        build_key, opaque, toolchain = self.native_inputs({"HOST_CC": "wrapper cc"})
        self.assertIsNone(build_key)
        self.assertIsNone(toolchain)
        with compare.cargo_build(self.root, dest, cache, toolchain=toolchain, env=opaque) as fresh:
            self.assertNotEqual(fresh["CARGO_TARGET_DIR"], str(target))

    @unittest.skipIf(os.name == "nt", "the local comparison requires Linux or macOS")
    def test_worktree_lock_and_failed_build(self):
        import fcntl

        src = self.root / "one"
        dest = self.root / "bin"
        private = {"CGO_CPPFLAGS": "-DPRIVATE=1"}
        toolchain = "a" * 64
        with compare.cargo_build(src, dest, self.cache, toolchain=toolchain, env=private) as env:
            target = Path(env["CARGO_TARGET_DIR"])
            target.mkdir()
            # A second open of this checkout's lock must fail without waiting.
            with (target.parent / "lock").open("a") as peer:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(peer, fcntl.LOCK_EX | fcntl.LOCK_NB)
        self.assertNotIn(b"PRIVATE", (target.parent / "inputs").read_bytes())
        with compare.cargo_build(self.root / "two", dest, self.cache, toolchain=toolchain) as other:
            for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
                self.assertNotEqual(env[key], other[key])

        with patch.object(compare.subprocess, "run") as run:
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                with compare.cargo_build(src, dest, self.cache, toolchain=toolchain, env=private):
                    raise RuntimeError("interrupted")
            run.assert_not_called()
            with compare.cargo_build(src, dest, self.cache, toolchain=toolchain, env=private) as retry:
                self.assertEqual(retry["CARGO_TARGET_DIR"], str(target))
            run.assert_called_once()
            self.assertEqual(run.call_args.args[0][:2], ["cargo", "clean"])
            self.assertNotIn("--package", run.call_args.args[0])

    @unittest.skipIf(os.name == "nt", "requires flock")
    def test_concurrent_publication_and_reuse(self):
        cache = compare.private_cache(self.cache)
        key = "a" * 64
        start = threading.Barrier(2, timeout=10)
        calls = []

        def build(src, dest, *, env):
            calls.append(src)
            if len(calls) == 1:
                self.assertFalse((cache / key).exists())
            dest.mkdir()
            for name in compare.BINARIES:
                binary = dest / name
                binary.write_text(src.name)
                binary.chmod(0o700)

        def request(name, cold=False):
            tree = self.root / name
            tree.mkdir()
            if cold:
                start.wait()
            compare.merge_base_build(cache, key, tree, tree / "bin", {})
            return [(tree / "bin" / n).read_bytes() for n in compare.BINARIES]

        with patch.object(compare, "build", build), ThreadPoolExecutor(max_workers=2) as pool:
            a, b = [pool.submit(request, name, True) for name in ("one", "two")]
            pair = a.result()
            self.assertEqual(pair, b.result())
            self.assertEqual(pair[0], pair[1])
            self.assertEqual(request("warm"), pair)
            self.assertEqual(len(calls), 1)
            for name in compare.BINARIES:
                self.assertFalse((self.root / "one/bin" / name).samefile(self.root / "two/bin" / name))
            # A swapped executable or manifest must never be executed.
            for i, name in enumerate((*compare.BINARIES, "manifest"), 2):
                path = cache / key / name
                path.unlink()
                path.write_bytes(b"corrupt")
                path.chmod(0o700)
                result = request(f"repair{i}")
                self.assertEqual(result, [f"repair{i}".encode()] * 2)
                self.assertEqual(len(calls), i)

    @unittest.skipIf(os.name == "nt", "requires flock")
    def test_failed_build_never_published(self):
        cache = compare.private_cache(self.cache)
        key = "b" * 64

        def fail(src, dest, *, env):
            dest.mkdir()
            (dest / "standalone-graph").touch()
            raise KeyboardInterrupt

        with patch.object(compare, "build", fail), self.assertRaises(KeyboardInterrupt):
            compare.merge_base_build(cache, key, self.root, self.root / "failed", {})
        self.assertFalse((cache / key).exists())
        # A new process can acquire the same lock even after a hard exit.
        code = """import fcntl, os, sys
with open(sys.argv[1], 'a') as lock:
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    os._exit(0)
"""
        subprocess.run([sys.executable, "-c", code, cache / (key + ".lock")], check=True, timeout=10)

        def retry(src, dest, *, env):
            dest.mkdir()
            for name in compare.BINARIES:
                (dest / name).write_bytes(b"ok")
                (dest / name).chmod(0o700)

        with patch.object(compare, "build", retry):
            compare.merge_base_build(cache, key, self.root, self.root / "retry", {})
        self.assertTrue((cache / key / "manifest").is_file())

    def test_wrapper_fallback(self):
        with patch.dict(os.environ, {}, clear=True), patch.object(shutil, "which") as which:
            which.return_value = None
            self.assertNotIn("RUSTC_WRAPPER", compare.build_env(True))
            which.return_value = "/bin/sccache"
            self.assertNotIn("RUSTC_WRAPPER", compare.build_env(False))
            self.assertEqual(compare.build_env(True)["RUSTC_WRAPPER"], "/bin/sccache")
            os.environ["RUSTC_WRAPPER"] = "custom"
            self.assertEqual(compare.build_env(True)["RUSTC_WRAPPER"], "custom")

    @unittest.skipIf(os.name == "nt", "POSIX permissions")
    def test_untrusted_cache(self):
        self.cache.mkdir()
        self.cache.chmod(0o777)
        with self.assertRaises(SystemExit):
            compare.private_cache(self.cache)
        link = self.root / "link"
        link.symlink_to(self.cache)
        with self.assertRaises(SystemExit):
            compare.private_cache(link)


if __name__ == "__main__":
    unittest.main()
