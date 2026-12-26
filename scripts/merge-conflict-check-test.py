#!/usr/bin/env python3
"""Tests for scripts/merge-conflict-check.py against throwaway Git repositories.

Usage: python3 -I scripts/merge-conflict-check-test.py
"""
import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "merge-conflict-check.py")

# The machine's Git configuration stays out of the fixtures: Git for Windows
# sets core.autocrlf=true system-wide, which would rewrite the line endings the
# tests commit. GIT_CONFIG_NOSYSTEM also skips the configuration file Git for
# Windows reads beside the system one; the global file is an empty file that
# setUp creates.
GIT_ENV = {
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "Merge Check Test",
    "GIT_AUTHOR_EMAIL": "merge-check@example.com",
    "GIT_COMMITTER_NAME": "Merge Check Test",
    "GIT_COMMITTER_EMAIL": "merge-check@example.com",
}


def representable(name):
    """Whether this filesystem stores a file under exactly this name.

    Windows rejects a colon or a newline in a name, and on NTFS "a:b" can even
    open an alternate data stream of "a" instead of failing, so creating the
    file is not enough: the directory must list the exact name back.
    """
    with tempfile.TemporaryDirectory() as probe:
        try:
            with open(os.path.join(probe, name), "w", encoding="utf-8"):
                pass
            return os.listdir(probe) == [name]
        except (OSError, ValueError):
            return False


class MergeConflictCheckTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = os.path.join(self.tmp.name, "repo")
        self.summary = os.path.join(self.tmp.name, "summary.md")
        empty_config = os.path.join(self.tmp.name, "empty.gitconfig")
        open(empty_config, "wb").close()
        self.env = dict(os.environ, **GIT_ENV, GIT_CONFIG_GLOBAL=empty_config)
        self.env.pop("GITHUB_STEP_SUMMARY", None)
        os.mkdir(self.repo)
        self.git("init", "-q", "-b", "main")
        self.write("shared.txt", "one\ntwo\nthree\n")
        self.write("gone.txt", "keep\n")
        self.write("dir, with comma/notes.txt", "base\n")
        self.commit("base")

    def tearDown(self):
        self.tmp.cleanup()

    def git_bytes(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE).stdout

    def git(self, *args):
        return self.git_bytes(*args).decode("utf-8")

    def write(self, path, text):
        # newline="\n": text mode on Windows would otherwise write CRLF.
        full = os.path.join(self.repo, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8", newline="\n") as out:
            out.write(text)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD").strip()

    def run_check(self, base, head, summary=True):
        env = dict(self.env)
        if summary:
            env["GITHUB_STEP_SUMMARY"] = self.summary
        proc = subprocess.run([sys.executable, "-I", SCRIPT, "--base", base, "--head", head,
                               "--base-name", "main"],
                              cwd=self.repo, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE)
        # Read the bytes: a text-mode read would hide CRLF and decode with the
        # locale's code page. The script writes UTF-8 with LF on every platform.
        stderr = proc.stderr.decode("utf-8", "replace")
        self.assertNotIn(b"\r", proc.stdout, stderr)
        return proc.returncode, proc.stdout.decode("utf-8")

    def read_summary(self):
        if not os.path.exists(self.summary):
            return ""
        with open(self.summary, "rb") as summary:
            data = summary.read()
        self.assertNotIn(b"\r", data)
        return data.decode("utf-8")

    def branch_pr(self):
        self.git("checkout", "-q", "-b", "pr")

    def test_fixtures_are_committed_byte_for_byte(self):
        # Neither the file write nor Git's configuration may turn LF into CRLF.
        with open(os.path.join(self.repo, "shared.txt"), "rb") as written:
            self.assertEqual(written.read(), b"one\ntwo\nthree\n")
        self.assertEqual(self.git_bytes("cat-file", "blob", "HEAD:shared.txt"),
                         b"one\ntwo\nthree\n")
        # Exit 1 from "git config --get-all" means no configuration sets it.
        unset = subprocess.run(["git", "config", "--get-all", "core.autocrlf"], cwd=self.repo,
                               env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.assertEqual((unset.returncode, unset.stdout), (1, b""))

    def test_clean_merge_passes(self):
        self.branch_pr()
        self.write("shared.txt", "ONE\ntwo\nthree\n")
        head = self.commit("pr edits the first line")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\ntwo\nTHREE\n")
        base = self.commit("main edits the last line")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 0, out)
        self.assertIn("Merges into main without conflicts", out)
        self.assertNotIn("::error", out)
        self.assertEqual(self.read_summary(), "")

    def test_content_and_modify_delete_conflicts_name_each_file(self):
        self.branch_pr()
        self.write("shared.txt", "one\nPR\nthree\n")
        self.write("gone.txt", "pr changed it\n")
        self.write("dir, with comma/notes.txt", "pr\n")
        head = self.commit("pr changes three files")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\nMAIN\nthree\n")
        os.remove(os.path.join(self.repo, "gone.txt"))
        self.write("dir, with comma/notes.txt", "main\n")
        base = self.commit("main changes the same lines and deletes one file")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 1, out)
        self.assertIn("cannot be merged into main cleanly: 3 files conflict", out)
        self.assertIn("no test has run on this commit", out)
        self.assertIn("Merge main into this branch", out)
        self.assertIn("the test workflow still needs a push", out)
        self.assertIn("  - shared.txt (contents)\n", out)
        self.assertIn("  - gone.txt (modify/delete)\n", out)
        self.assertIn("  - dir, with comma/notes.txt (contents)\n", out)
        # One file-scoped annotation per file; property values are escaped so a
        # comma in a path cannot end the file= property early.
        self.assertIn("::error file=shared.txt,title=Conflicts with main::", out)
        self.assertIn("::error file=dir%2C with comma/notes.txt,title=Conflicts with main::", out)
        self.assertEqual(out.count("::error"), 4, out)
        summary = self.read_summary()
        self.assertIn("### Merge conflict with main", summary)
        self.assertIn("- <code>gone.txt</code> (modify/delete)", summary)

    def test_a_colon_in_a_path_is_escaped(self):
        name = "dir: with colon"
        if not representable(name):
            self.skipTest("this filesystem cannot store a colon in a file name")
        path = name + "/notes.txt"
        self.write(path, "base\n")
        self.commit("add a directory with a colon")
        self.branch_pr()
        self.write(path, "pr\n")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write(path, "main\n")
        base = self.commit("main")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 1, out)
        self.assertIn("  - dir: with colon/notes.txt (contents)\n", out)
        # A colon in a property value is escaped, so it cannot end file= early.
        self.assertIn("::error file=dir%3A with colon/notes.txt,title=Conflicts with main::", out)

    def test_a_path_cannot_inject_a_workflow_command(self):
        # A pull request controls its file names. A name holding a newline, or
        # one that starts with "::", must not put a workflow command on a line
        # of its own: the runner reads any line that starts with "::" after
        # leading whitespace as a command.
        names = ["x\n::warning::injected", "::notice::injected"]
        if not all(representable(name) for name in names):
            self.skipTest("this filesystem cannot store a newline or colon in a file name")
        for name in names:
            self.write(name, "base\n")
        self.commit("add files with hostile names")
        self.branch_pr()
        for name in names:
            self.write(name, "pr\n")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        for name in names:
            self.write(name, "main\n")
        base = self.commit("main")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 1, out)
        self.assertIn("2 files conflict", out)
        for line in out.splitlines():
            if line.lstrip().startswith("::"):
                self.assertRegex(line, r"^::error (title|file)=", line)
        self.assertIn("  - x%0A::warning::injected (contents)\n", out)
        self.assertIn("  - ::notice::injected (contents)\n", out)
        self.assertIn("::error file=x%0A%3A%3Awarning%3A%3Ainjected,", out)

    def test_a_path_outside_the_locale_code_page_is_reported_in_utf8(self):
        name = "snow \u2603"
        if not representable(name):
            self.skipTest("this filesystem cannot store a non-ASCII file name")
        path = name + "/notes.txt"
        self.write(path, "base\n")
        self.commit("add a directory with a non-ASCII name")
        self.branch_pr()
        self.write(path, "pr\n")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write(path, "main\n")
        base = self.commit("main")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 1, out)
        self.assertIn("  - snow \u2603/notes.txt (contents)\n", out)
        self.assertIn("::error file=snow \u2603/notes.txt,title=Conflicts with main::", out)
        self.assertIn("- <code>snow \u2603/notes.txt</code> (contents)", self.read_summary())

    def test_conflict_without_summary_file_still_reports(self):
        self.branch_pr()
        self.write("shared.txt", "one\nPR\nthree\n")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\nMAIN\nthree\n")
        base = self.commit("main")

        status, out = self.run_check(base, head, summary=False)

        self.assertEqual(status, 1, out)
        self.assertIn("1 file conflicts", out)
        self.assertFalse(os.path.exists(self.summary))

    def test_resolving_by_merging_main_turns_the_check_green(self):
        self.branch_pr()
        self.write("shared.txt", "one\nPR\nthree\n")
        self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\nMAIN\nthree\n")
        base = self.commit("main")
        self.git("checkout", "-q", "pr")
        self.assertEqual(self.run_check(base, "pr")[0], 1)

        subprocess.run(["git", "merge", "-q", "main"], cwd=self.repo, env=self.env,
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.write("shared.txt", "one\nPR and MAIN\nthree\n")
        head = self.commit("merge main and resolve")

        status, out = self.run_check(base, head)
        self.assertEqual(status, 0, out)

    def test_unknown_revision_is_an_error_not_a_pass(self):
        status, out = self.run_check("main", "does-not-exist")

        self.assertEqual(status, 2, out)
        self.assertIn("::error title=Merge check failed::", out)


def load_script():
    spec = importlib.util.spec_from_file_location("merge_conflict_check", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ConfigureOutputTest(unittest.TestCase):
    """The stream setup, against a stream that behaves like a Windows pipe."""

    def windows_like_stream(self):
        raw = io.BytesIO()
        return raw, io.TextIOWrapper(raw, encoding="cp1252", errors="strict", newline="\r\n")

    def test_without_it_a_windows_pipe_writes_crlf_and_cannot_encode_paths(self):
        raw, stream = self.windows_like_stream()
        stream.write("a\n")
        stream.flush()
        self.assertEqual(raw.getvalue(), b"a\r\n")
        with self.assertRaises(UnicodeEncodeError):
            stream.write("\u2603")

    def test_it_writes_utf8_with_lf(self):
        raw, stream = self.windows_like_stream()
        load_script().configure_output(stream)
        stream.write("  - snow \u2603/notes.txt (contents)\n")
        stream.flush()
        self.assertEqual(raw.getvalue(), "  - snow \u2603/notes.txt (contents)\n".encode("utf-8"))

    def test_it_writes_undecodable_path_bytes_back_unchanged(self):
        raw, stream = self.windows_like_stream()
        load_script().configure_output(stream)
        stream.write(b"bad\xff.txt".decode("utf-8", "surrogateescape") + "\n")
        stream.flush()
        self.assertEqual(raw.getvalue(), b"bad\xff.txt\n")


if __name__ == "__main__":
    unittest.main(verbosity=2)
