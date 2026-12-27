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


class LocalBuilds(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.cache = self.root / "cache"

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
if [ "$1" = mod ]; then echo '{"Dir":"."}'; exit 0; fi
while [ "$1" != -o ]; do shift; done
case "$2" in
    */entire-graph) touch "$2" ;;
    */mergebasecompare) cp "$RUNNER" "$2" ;;
    *) exit 1 ;;
esac
""")
        runner = self.root / "runner"
        runner.write_text("""#!/bin/sh
set -eu
while [ "$#" -gt 0 ]; do
    case "$1" in
        --base-core) base=$2 ;;
        --head-core) head=$2 ;;
    esac
    shift
done
"$base"
"$head"
""")
        go.chmod(0o755)
        runner.chmod(0o755)
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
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
        legacy = self.cache / commit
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
        self.assertCountEqual([p.name for p in self.cache.iterdir()], [commit, "v2"])
        # Only one cold dependency build per side, despite backdated edits.
        builds = compiles.read_text().splitlines()
        self.assertEqual(builds.count(str(grammar)), 1, builds)
        self.assertEqual(sum(Path(p).name == "grammar" for p in builds), 2, builds)

    @unittest.skipIf(os.name == "nt", "the local comparison requires Linux or macOS")
    def test_worktree_lock_and_failed_build(self):
        import fcntl

        src = self.root / "one"
        dest = self.root / "bin"
        with compare.cargo_build(src, dest, self.cache) as env:
            target = Path(env["CARGO_TARGET_DIR"])
            target.mkdir()
            # A second open of this checkout's lock must fail without waiting.
            with (target.parent / "lock").open("a") as peer:
                with self.assertRaises(BlockingIOError):
                    fcntl.flock(peer, fcntl.LOCK_EX | fcntl.LOCK_NB)
        with compare.cargo_build(self.root / "two", dest, self.cache) as other:
            for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
                self.assertNotEqual(env[key], other[key])

        with patch.object(compare.subprocess, "run") as run:
            with self.assertRaisesRegex(RuntimeError, "interrupted"):
                with compare.cargo_build(src, dest, self.cache):
                    raise RuntimeError("interrupted")
            run.assert_not_called()
            with compare.cargo_build(src, dest, self.cache) as retry:
                self.assertEqual(retry["CARGO_TARGET_DIR"], str(target))
            run.assert_called_once()
            self.assertEqual(run.call_args.args[0][:2], ["cargo", "clean"])

    def test_concurrent_publication_and_reuse(self):
        # Hold both private builds halfway through, then race the real rename.
        # Neither a real compiler nor a scheduling delay is needed here.
        commit = "a" * 40
        barrier = threading.Barrier(2, timeout=10)

        def extract(revision, src):
            src.mkdir(parents=True)
            (src / "revision").write_text(revision)

        def run(command, *, env=None, **kwargs):
            label = threading.current_thread().name
            if command[0] == "go":
                Path(command[command.index("-o") + 1]).write_text(label)
                return
            dest = Path(command[-1])
            self.assertEqual(env["CARGO_TARGET_DIR"], env["CARGO_BUILD_TARGET_DIR"])
            for key in ("CARGO_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"):
                directory = Path(env[key])
                self.assertIn(self.cache, directory.parents)
                directory.mkdir(parents=True)  # fails if either builder shares a path
            (dest / "standalone-graph").write_text(label)
            barrier.wait()
            self.assertFalse((self.cache / "v2" / commit).exists())
            barrier.wait()

        with patch.object(compare, "extract", extract), patch.object(compare.subprocess, "run", run), \
                ThreadPoolExecutor(max_workers=2) as pool:
            a, b = [pool.submit(compare.merge_base_build, self.cache, commit) for _ in range(2)]
            entry = a.result()
            self.assertEqual(entry, b.result())
        self.assertEqual((entry / "src/revision").read_text(), commit)
        self.assertEqual((entry / "bin/standalone-graph").read_text(), (entry / "bin/entire-graph").read_text())
        self.assertCountEqual([p.name for p in entry.iterdir()], ["src", "bin", ".built"])
        self.assertEqual(list(entry.parent.iterdir()), [entry])
        with patch.object(compare, "extract", side_effect=AssertionError("rebuilt warm cache")):
            self.assertEqual(compare.merge_base_build(self.cache, commit), entry)

    def test_failed_build_never_published(self):
        def fail(src, dest):
            dest.mkdir(parents=True)
            (dest / "standalone-graph").touch()
            raise RuntimeError("failed")

        with patch.object(compare, "extract"), patch.object(compare, "build", fail):
            with self.assertRaisesRegex(RuntimeError, "failed"):
                compare.merge_base_build(self.cache, "b" * 40)
        self.assertEqual(list((self.cache / "v2").iterdir()), [])


if __name__ == "__main__":
    unittest.main()
