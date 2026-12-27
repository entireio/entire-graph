#!/usr/bin/env python3
"""Tests for scripts/merge-conflict-check.py against throwaway Git repositories
and, for the base selection, a fake `gh` that applies the real filter with jq.

Usage: python3 -I scripts/merge-conflict-check-test.py
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "merge-conflict-check.py")

GIT_ENV = {
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_SYSTEM": os.devnull,
    "GIT_AUTHOR_NAME": "Merge Check Test",
    "GIT_AUTHOR_EMAIL": "merge-check@example.com",
    "GIT_COMMITTER_NAME": "Merge Check Test",
    "GIT_COMMITTER_EMAIL": "merge-check@example.com",
}


def pull(base, *, draft=False):
    return {"base": {"ref": base}, "draft": draft}


@unittest.skipIf(os.name == "nt", "the check runs only on the Linux CI runner")
class MergeConflictCheckTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = os.path.join(self.tmp.name, "repo")
        self.summary = os.path.join(self.tmp.name, "summary.md")
        self.env = dict(os.environ, **GIT_ENV)
        self.env.pop("GITHUB_STEP_SUMMARY", None)
        self.env.pop("GITHUB_EVENT_NAME", None)
        os.mkdir(self.repo)
        self.git("init", "-q", "-b", "main")
        self.write("shared.txt", "one\ntwo\nthree\n")
        self.write("gone.txt", "keep\n")
        self.write("dir, with: comma/notes.txt", "base\n")
        self.commit("base")

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *args, input=None):
        return subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True,
                              input=input, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE).stdout.decode()

    def commit_tree(self, files, message, *parents):
        """Commit files (a map of path bytes to text) without a working tree,
        so a path need not be a valid name on the local file system."""
        entries = b""
        for path, text in sorted(files.items()):
            blob = self.git("hash-object", "-w", "--stdin", input=text.encode()).strip()
            entries += b"100644 blob " + blob.encode() + b"\t" + path + b"\0"
        tree = self.git("mktree", "-z", input=entries).strip()
        args = ["commit-tree", tree, "-m", message]
        for parent in parents:
            args += ["-p", parent]
        return self.git(*args).strip()

    def write(self, path, text):
        full = os.path.join(self.repo, path)
        os.makedirs(os.path.dirname(full), exist_ok=True)
        with open(full, "w", encoding="utf-8") as out:
            out.write(text)

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD").strip()

    def run_check(self, base, head, summary=True, branch=None, pulls=(), lookup_status=0):
        """With branch, let the script select bases from the supplied open PRs."""
        env = dict(self.env)
        if summary:
            env["GITHUB_STEP_SUMMARY"] = self.summary
        if branch is None:
            args = ["--base", base, "--head", head, "--base-name", "main"]
        else:
            args = ["--head", head, "--branch", branch, "--head-owner", "owner",
                    "--repository", "owner/repo", "--default-branch", "main"]
            env["PATH"] = self.fake_gh(pulls, lookup_status) + os.pathsep + env["PATH"]
        proc = subprocess.run([sys.executable, "-I", SCRIPT, *args],
                              cwd=self.repo, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE)
        return proc.returncode, proc.stdout.decode()

    def fake_gh(self, pulls, status):
        """Record the CLI arguments and filter the same JSON the API returns."""
        bin_dir = os.path.join(self.tmp.name, "bin")
        os.makedirs(bin_dir, exist_ok=True)
        with open(os.path.join(self.tmp.name, "gh-output"), "w", encoding="utf-8") as out:
            json.dump(pulls, out)
        gh = os.path.join(bin_dir, "gh")
        with open(gh, "w", encoding="utf-8") as out:
            out.write("#!/bin/bash\nset -eu\n"
                      f"printf '%s\\n' \"$@\" > '{self.tmp.name}/gh-args'\n"
                      f"jq -r \"${{!#}}\" '{self.tmp.name}/gh-output'\n"
                      f"exit {status}\n")
        os.chmod(gh, 0o755)
        return bin_dir

    def gh_args(self):
        with open(os.path.join(self.tmp.name, "gh-args"), encoding="utf-8") as args:
            return args.read().splitlines()

    def branches(self):
        """Make main conflict with pr, and release (cut from the same base)
        merge with it cleanly. The repository is its own origin."""
        self.git("branch", "release")
        self.branch_pr()
        self.write("shared.txt", "one\nPR\nthree\n")
        head = self.commit("pr")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\nMAIN\nthree\n")
        self.commit("main")
        self.git("checkout", "-q", "release")
        self.write("gone.txt", "release\n")
        self.commit("release")
        self.git("remote", "add", "origin", self.repo)
        return head

    def read_summary(self):
        if not os.path.exists(self.summary):
            return ""
        with open(self.summary, encoding="utf-8") as summary:
            return summary.read()

    def branch_pr(self):
        self.git("checkout", "-q", "-b", "pr")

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
        self.write("dir, with: comma/notes.txt", "pr\n")
        head = self.commit("pr changes three files")
        self.git("checkout", "-q", "main")
        self.write("shared.txt", "one\nMAIN\nthree\n")
        os.remove(os.path.join(self.repo, "gone.txt"))
        self.write("dir, with: comma/notes.txt", "main\n")
        base = self.commit("main changes the same lines and deletes one file")

        status, out = self.run_check(base, head)

        self.assertEqual(status, 1, out)
        self.assertIn("cannot be merged into main cleanly: 3 files conflict", out)
        self.assertIn("GitHub skips new pull request test runs", out)
        self.assertIn("Merge main into this branch", out)
        self.assertIn("mark a draft ready to start the tests", out)
        self.assertIn("  - shared.txt (contents)\n", out)
        self.assertIn("  - gone.txt (modify/delete)\n", out)
        self.assertIn("  - dir, with: comma/notes.txt (contents)\n", out)
        # One file-scoped annotation per file; property values are escaped so a
        # comma or colon in a path cannot end the file= property early.
        self.assertIn("::error file=shared.txt,title=Conflicts with main::", out)
        self.assertIn("::error file=dir%2C with%3A comma/notes.txt,title=Conflicts with main::", out)
        self.assertEqual(out.count("::error"), 4, out)
        summary = self.read_summary()
        self.assertIn("### Merge conflict with main", summary)
        self.assertIn("- <code>gone.txt</code> (modify/delete)", summary)

    def test_a_path_cannot_inject_a_workflow_command(self):
        # A pull request controls its file names. A name holding a newline, or
        # one that starts with "::", must not put a workflow command on a line
        # of its own: the runner reads any line that starts with "::" after
        # leading whitespace as a command.
        names = ["x\n::warning::injected", "::notice::injected"]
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

    def test_a_path_that_is_not_utf8_does_not_cut_the_report_short(self):
        # A pull request can name a file with bytes that are not valid UTF-8.
        # The report shows those bytes as \\xNN escapes and still names every
        # later file, the remedy and the summary.
        bad, other = b"caf\xe9.txt", b"zeta.txt"
        base = self.commit_tree({bad: "base\n", other: "base\n"}, "base")
        head = self.commit_tree({bad: "pr\n", other: "pr\n"}, "pr", base)
        main = self.commit_tree({bad: "main\n", other: "main\n"}, "main", base)

        status, out = self.run_check(main, head)

        self.assertEqual(status, 1, out)
        self.assertIn("2 files conflict", out)
        self.assertIn("::error file=caf\\xe9.txt,title=Conflicts with main::", out)
        self.assertIn("::error file=zeta.txt,title=Conflicts with main::", out)
        self.assertIn("  - caf\\xe9.txt (contents)\n", out)
        self.assertIn("  - zeta.txt (contents)\n", out)
        self.assertIn("mark a draft ready to start the tests", out.splitlines()[-1])
        summary = self.read_summary()
        self.assertIn("- <code>caf\\xe9.txt</code> (contents)", summary)
        self.assertIn("- <code>zeta.txt</code> (contents)", summary)
        self.assertIn("mark a draft ready to start the tests", summary)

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


    def test_no_open_pull_request_checks_the_default_branch(self):
        self.env["GITHUB_EVENT_NAME"] = "push"
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr")

        self.assertEqual(status, 1, out)
        self.assertEqual(self.gh_args(), [
            "api", "--paginate", "-X", "GET", "repos/owner/repo/pulls",
            "-f", "state=open", "-f", "head=owner:pr", "--jq", ".[].base.ref"])
        self.assertIn("No pull request is open from pr: checking against the default branch main", out)
        self.assertIn("This branch cannot be merged into main cleanly: 1 file conflicts", out)

    def test_pull_request_checks_only_ready_bases(self):
        self.env["GITHUB_EVENT_NAME"] = "pull_request"
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr",
                                     pulls=[pull("main", draft=True), pull("release")])

        self.assertEqual(status, 0, out)
        self.assertEqual(self.gh_args()[-2:], ["--jq", ".[] | select(.draft == false) | .base.ref"])
        self.assertIn("Merges into release without conflicts", out)
        self.assertNotIn("main", out)

    def test_return_to_draft_does_not_check_the_default_branch(self):
        self.env["GITHUB_EVENT_NAME"] = "pull_request"
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr", pulls=[pull("main", draft=True)])

        self.assertEqual(status, 0, out)
        self.assertIn("No open pull request from pr is ready for review", out)
        self.assertNotIn("main", out)

    def test_one_open_pull_request_is_checked_against_its_base_only(self):
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr", pulls=[pull("release")])

        self.assertEqual(status, 0, out)
        self.assertIn("Merges into release without conflicts", out)
        self.assertNotIn("main", out)

    def test_several_bases_are_each_checked_and_one_conflict_fails(self):
        self.env["GITHUB_EVENT_NAME"] = "pull_request"
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr", pulls=[pull("release"), pull("main")])

        self.assertEqual(status, 1, out)
        self.assertIn("Merges into release without conflicts", out)
        self.assertIn("This branch cannot be merged into main cleanly", out)
        self.assertIn("::error title=Merge conflict with main::", out)
        self.assertNotIn("No pull request is open", out)

    def test_a_base_shared_by_two_pull_requests_is_checked_once(self):
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr", pulls=[pull("release"), pull("release")])

        self.assertEqual(status, 0, out)
        self.assertEqual(out.count("Merges into release without conflicts"), 1, out)

    def test_a_base_that_cannot_be_fetched_is_reported_and_the_others_still_run(self):
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr",
                                     pulls=[pull("gone-base"), pull("main"), pull("release")])

        # An error outranks the conflict on main; both are reported, and the
        # clean base is still checked.
        self.assertEqual(status, 2, out)
        self.assertIn("::error title=Merge check failed::Could not fetch the base branch gone-base", out)
        self.assertIn("This branch cannot be merged into main cleanly", out)
        self.assertIn("Merges into release without conflicts", out)

    def test_a_failed_pull_request_lookup_is_an_error_not_a_fallback(self):
        head = self.branches()

        status, out = self.run_check(None, head, branch="pr", lookup_status=1)

        self.assertEqual(status, 2, out)
        self.assertIn("::error title=Merge check failed::Could not list the open pull requests from pr", out)
        self.assertNotIn("Merges into", out)
        self.assertNotIn("No pull request is open", out)


if __name__ == "__main__":
    unittest.main(verbosity=2)
