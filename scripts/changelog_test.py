#!/usr/bin/env python3
"""Tests for scripts/changelog.py: fragments, release assembly and the PR check.

    python3 scripts/changelog_test.py
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(HERE))
import changelog  # noqa: E402

# A real-world sample: CHANGELOG.md as it stood while fragments were being
# introduced, a long hand-written [Unreleased] above the released 0.5.0. It is
# test data, never synced, so it differs from the live file as entries land;
# the release and layout tests read it so they keep passing after a real
# release empties the live file's [Unreleased]. LIVE, the current file, is
# checked for structure.
REAL = (HERE / "testdata/changelog-before-fragments.md").read_text(encoding="utf-8")
LIVE = (ROOT / "CHANGELOG.md").read_text(encoding="utf-8")
GIT_ENV = {**os.environ, "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull,
           "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@example.invalid",
           "GIT_COMMITTER_NAME": "t", "GIT_COMMITTER_EMAIL": "t@example.invalid"}


# Host guards. The script and these tests are supported where CI runs them, a
# POSIX host; a test that needs something another host may refuse skips itself
# with the reason instead of emulating it.
def skip_unless_text_mode_writes_lf(test):
    """Fixtures are written in text mode and read back through git, which hands
    the script the bytes untranslated; the script and the expected output use
    LF, so a host whose text mode writes other line endings cannot run them."""
    if os.linesep != "\n":
        test.skipTest(f"text mode on this host writes {os.linesep!r} line endings, not LF")


def symlink_or_skip(test, target, link):
    """Create the symlink fixture, or skip when the host refuses to."""
    try:
        os.symlink(target, link)
    except (OSError, NotImplementedError) as e:
        test.skipTest(f"this host cannot create symlinks: {e}")


def explode(text):
    """Today's [Unreleased] entries as fragments, in their current order."""
    log = changelog.Changelog(text)
    _, subs = changelog.split_subsections(log.versions[0][1])
    by_heading = {h: s for s, h in changelog.SECTIONS}
    fragments = []
    for heading, lines in subs:
        entries = []
        for line in lines:
            if line.startswith("- "):
                entries.append([line[2:]])
            else:
                entries[-1].append(line[2:] if line.startswith("  ") else line)
        for n, entry in enumerate(entries):
            path = f"changelog.d/{by_heading[heading]}/{n:04d}-entry.md"
            fragments.append(changelog.Fragment(path, "\n".join(entry) + "\n"))
    return fragments


def separated(body):
    """body with exactly one blank line between entries.

    The assembler writes every entry that way, as most of CHANGELOG.md does;
    a few hand-written entries sit directly under the previous one.
    """
    out = []
    for line in body:
        if line.startswith("- ") and out and out[-1] and not out[-1].startswith("#"):
            out.append("")
        out.append(line)
    return out


def emptied(text):
    """text with its [Unreleased] section emptied."""
    log = changelog.Changelog(text)
    log.versions[0][1] = [""]
    return log.render()


class StructureTest(unittest.TestCase):
    def test_changelogs_render_byte_identical(self):
        for text in (REAL, LIVE):
            self.assertEqual(changelog.Changelog(text).render(), text)

    def test_preview_without_fragments_is_the_unreleased_section(self):
        for text in (REAL, LIVE):
            log = changelog.Changelog(text)
            body = "\n".join([log.versions[0][0]] + log.versions[0][1])
            self.assertEqual(changelog.preview(text, []), body.rstrip("\n") + "\n")


class ReleaseTest(unittest.TestCase):
    def test_fragments_reassemble_todays_layout(self):
        # Every [Unreleased] entry becomes a fragment; releasing them into an
        # empty [Unreleased] must reproduce today's section, under a version
        # heading, with every older section untouched. The only difference
        # allowed is one blank line between entries that today sit together.
        fragments = explode(REAL)
        self.assertGreater(len(fragments), 50)
        out = changelog.assemble(emptied(REAL), fragments, "9.9.9", "2027-01-02")
        log = changelog.Changelog(REAL)
        expected = changelog.Changelog(REAL)
        expected.versions[0][1] = [""]
        body = separated(log.versions[0][1])
        self.assertEqual([line for line in body if line],
                         [line for line in log.versions[0][1] if line])
        expected.versions.insert(1, ["## [9.9.9] - 2027-01-02", body])
        expected.links.insert(
            0, "[9.9.9]: https://github.com/entireio/entire-graph/compare/v0.5.0...v9.9.9")
        self.assertEqual(out, expected.render())

    def test_release_of_real_changelog_keeps_every_existing_line(self):
        out = changelog.assemble(REAL, [], "0.6.0", "2027-01-02")
        lines = out.split("\n")
        self.assertEqual(lines[12:15], ["## [Unreleased]", "", "## [0.6.0] - 2027-01-02"])
        # Removing the two inserted lines and the new link gives back the file.
        rest = lines[:13] + lines[15:]
        rest.remove("[0.6.0]: https://github.com/entireio/entire-graph/compare/v0.5.0...v0.6.0")
        self.assertEqual("\n".join(rest), REAL)

    def test_fragments_go_first_and_in_canonical_section_order(self):
        text = ("# Changelog\n\n## [Unreleased]\n\n### Added\n\n- Old entry.\n\n"
                "## [1.0.0] - 2026-01-01\n\n### Fixed\n\n- A fix.\n\n"
                "[1.0.0]: https://example.invalid\n")
        fragments = [
            changelog.Fragment("changelog.d/added/100-b.md", "Second\nwrapped.\n"),
            changelog.Fragment("changelog.d/added/99-a.md", "First.\n"),
            changelog.Fragment("changelog.d/removed/1-x.md", "Gone.\n"),
        ]
        out = changelog.assemble(text, fragments, "1.1.0", "2026-02-02")
        self.assertEqual(out, (
            "# Changelog\n\n## [Unreleased]\n\n## [1.1.0] - 2026-02-02\n\n"
            "### Removed\n\n- Gone.\n\n"
            "### Added\n\n- First.\n\n- Second\n  wrapped.\n\n- Old entry.\n\n"
            "## [1.0.0] - 2026-01-01\n\n### Fixed\n\n- A fix.\n\n"
            "[1.1.0]: https://github.com/entireio/entire-graph/compare/v1.0.0...v1.1.0\n"
            "[1.0.0]: https://example.invalid\n"))

    def test_release_refusals(self):
        empty = emptied(REAL)
        for args, message in [
            ((empty, [], "1.0.0", "2027-01-01"), "nothing to release"),
            ((REAL, [], "0.5.0", "2027-01-01"), "already has a section"),
            ((REAL, [], "1.0", "2027-01-01"), "not a version"),
            ((REAL, [], "1.0.0-nightly.3", "2027-01-01"), "nightly"),
        ]:
            with self.assertRaisesRegex(changelog.ChangelogError, message):
                changelog.assemble(*args)

    def test_repeated_unreleased_heading_is_refused(self):
        text = ("# Changelog\n\n## [Unreleased]\n\n### Added\n\n- One.\n\n"
                "### Fixed\n\n- Fix.\n\n### Added\n\n- Two.\n\n"
                "## [1.0.0] - 2026-01-01\n\n- A fix.\n")
        for call in (lambda: changelog.assemble(text, [], "1.1.0", "2026-02-02"),
                     lambda: changelog.preview(text, [])):
            with self.assertRaisesRegex(changelog.ChangelogError, "'### Added' more than once"):
                call()

    def test_release_notes_script_reads_the_assembled_section(self):
        if shutil.which("sh") is None:
            self.skipTest("the release notes script needs a POSIX sh, which this host lacks")
        skip_unless_text_mode_writes_lf(self)
        out =changelog.assemble(emptied(REAL), explode(REAL), "9.9.9", "2027-01-02")
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp, "CHANGELOG.md")
            path.write_text(out, encoding="utf-8")
            notes = subprocess.run(["sh", str(HERE / "changelog-section.sh"), "v9.9.9"],
                                   env={**os.environ, "CHANGELOG_FILE": str(path)},
                                   check=True, capture_output=True, text=True).stdout
        body = separated(changelog.Changelog(REAL).versions[0][1])
        self.assertEqual(notes, "\n".join(body).strip("\n") + "\n")


class FragmentTest(unittest.TestCase):
    def problems(self, path, text):
        return changelog.Fragment(path, text).problems()

    def test_valid(self):
        self.assertEqual(self.problems("changelog.d/fixed/12-x.md", "Text\nmore.\n"), [])
        self.assertEqual(self.problems("changelog.d/added/a.md",
                                       "Text:\n\n```sh\n# a comment\n```\n"), [])

    def test_invalid(self):
        for path, text, message in [
            ("changelog.d/x.md", "T", "<section>/<name>.md"),
            ("changelog.d/added/x.txt", "T", "<section>/<name>.md"),
            ("changelog.d/new/x.md", "T", "unknown section"),
            ("changelog.d/added/x.md", "\n \n", "empty"),
            ("changelog.d/added/x.md", "- T", "list marker"),
            ("changelog.d/added/x.md", "T\n### Fixed\n", "headings"),
            ("changelog.d/added/x.md", "# T\n", "headings"),
            ("changelog.d/added/x.md", "T\n#\n", "headings"),
            ("changelog.d/added/x.md", "T\n   ## Indented\n", "headings"),
        ]:
            found = self.problems(path, text)
            self.assertTrue(any(message in p for p in found), (path, text, found))

    def test_hash_that_is_not_a_heading(self):
        for text in ("Wrapped text naming\n#1234 is fixed.\n", "Tags\n#tag and ####### seven.\n",
                     "Code:\n\n    # indented four is code\n"):
            self.assertEqual(self.problems("changelog.d/fixed/1-x.md", text), [], text)

    def test_non_regular_entry_is_refused_unread(self):
        f = changelog.Fragment("changelog.d/fixed/1-x.md", "", regular=False)
        self.assertEqual(len(f.problems()), 1)
        self.assertIn("not a regular file", f.problems()[0])

    def test_user_visible_paths(self):
        for path, visible in [
            ("internal/cli/run.go", True), ("internal/cli/run_test.go", False),
            ("rust/graph-core/src/lib.rs", True), ("rust/graph-core/tests/x.rs", False),
            ("rust/graph-core/src/edges/tests.rs", False),
            ("internal/sem/testdata/a.go", False), ("internal/corpus/x.go", False),
            ("entire-plugin.yml", True), ("action/run.sh", True),
            ("action/comment_test.py", False), ("docs/commands.md", False),
            ("scripts/release.sh", False), (".github/workflows/test.yml", False),
            ("scripts/entire-graph-statusline.sh", True),
            ("scripts/entire-graph-statusline_test.sh", False),
        ]:
            self.assertEqual(changelog.is_user_visible(path), visible, path)
        shipped = {"scripts/run.py"}
        self.assertTrue(changelog.is_user_visible("scripts/run.py", shipped))
        self.assertFalse(changelog.is_user_visible("scripts/dev.py", shipped))

    def test_repository_plugin_files_are_user_visible(self):
        # Read from this repository's committed manifests: the prompt-context
        # hook's script ships, development scripts beside it do not.
        shipped = changelog.plugin_run_files(ROOT, "HEAD")
        self.assertIn("scripts/entire-graph-prompt-context.py", shipped)
        for path in shipped:
            self.assertTrue((ROOT / path).is_file(), path)
        self.assertFalse(changelog.is_user_visible("scripts/changelog.py", shipped))
        # Every settings-run script is one setup still recognizes.
        setup = (ROOT / "internal/agentsetup/claude_statusline.go").read_text(encoding="utf-8")
        for path in changelog.SETTINGS_SCRIPTS:
            self.assertTrue((ROOT / path).is_file(), path)
            self.assertIn(f'"{Path(path).name}"', setup, path)


class ScratchRepo(unittest.TestCase):
    """A scratch repository with CHANGELOG.md, changelog.d/ and shipped code."""

    def setUp(self):
        skip_unless_text_mode_writes_lf(self)
        self.dir = Path(tempfile.mkdtemp())
        self.git("init", "-q", "-b", "main")
        (self.dir / "CHANGELOG.md").write_text(REAL, encoding="utf-8")
        (self.dir / "changelog.d").mkdir()
        (self.dir / "changelog.d/README.md").write_text("fragments\n", encoding="utf-8")
        (self.dir / "internal").mkdir()
        (self.dir / "internal/a.go").write_text("package a\n", encoding="utf-8")
        self.commit("base")

    def tearDown(self):
        shutil.rmtree(self.dir)

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.dir), *args], check=True, env=GIT_ENV,
                              capture_output=True, text=True).stdout

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def write(self, path, text):
        p = self.dir / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text, encoding="utf-8")

    def branch(self, name, start="main"):
        self.git("checkout", "-q", "-b", name, start)

    def check(self, labels=(), body=""):
        return changelog.check_pr(self.dir, "main", "HEAD", set(labels), body)

    def cli(self, *args):
        return subprocess.run([sys.executable, str(HERE / "changelog.py"), "--repo",
                               str(self.dir), *args], env=GIT_ENV, capture_output=True,
                              text=True)


class GitTest(ScratchRepo):
    """Branches, merges, releases and the PR check in a scratch repository."""

    def test_two_fragment_branches_merge_without_conflict(self):
        for name in ("one", "two"):
            self.branch(name)
            self.write(f"changelog.d/added/{name}.md", f"Entry {name}.\n")
            self.write("internal/a.go", "package a\n")
            self.commit(name)
            self.git("checkout", "-q", "main")
        self.git("merge", "-q", "--no-edit", "one")
        self.git("merge", "-q", "--no-edit", "two")  # raises on a conflict
        self.assertEqual(self.git("ls-files", "changelog.d/added").split(),
                         ["changelog.d/added/one.md", "changelog.d/added/two.md"])
        result = self.cli("release", "1.0.0", "--date", "2027-01-01")
        self.assertEqual(result.returncode, 0, result.stderr)
        text = (self.dir / "CHANGELOG.md").read_text(encoding="utf-8")
        self.assertIn("## [1.0.0] - 2027-01-01\n\n### Added\n\n- Entry one.\n\n- Entry two.\n\n"
                      "- Exit codes say", text)
        self.assertFalse((self.dir / "changelog.d/added").exists())
        self.assertTrue((self.dir / "changelog.d/README.md").exists())

    def test_direct_changelog_edit_fails(self):
        self.branch("direct")
        self.write("CHANGELOG.md", REAL.replace("### Added\n\n", "### Added\n\n- New.\n\n", 1))
        self.write("internal/a.go", "package a // changed\n")
        self.commit("direct")
        problems = self.check()
        self.assertTrue(any("changes only at a release" in p for p in problems), problems)
        self.assertTrue(any("no changelog fragment" in p for p in problems), problems)
        self.assertEqual(self.check(labels=["changelog-edit", "no-changelog"]), [])

    def test_shipped_change_needs_a_fragment_or_an_opt_out(self):
        self.branch("code")
        self.write("internal/a.go", "package a // changed\n")
        self.commit("code")
        self.assertEqual(len(self.check()), 1)
        self.assertEqual(self.check(body="Fixes a typo.\n\nChangelog: none\n"), [])
        self.assertEqual(self.check(labels=["no-changelog"]), [])
        self.write("changelog.d/fixed/1-code.md", "Fixed it.\n")
        self.commit("fragment")
        self.assertEqual(self.check(), [])

    def test_test_only_change_needs_no_fragment(self):
        self.branch("tests")
        self.write("internal/a_test.go", "package a\n")
        self.write("docs/x.md", "doc\n")
        self.commit("tests")
        self.assertEqual(self.check(), [])

    def test_invalid_fragment_fails(self):
        self.branch("bad")
        self.write("changelog.d/misc/1.md", "Text.\n")
        self.commit("bad")
        self.assertTrue(any("unknown section" in p for p in self.check()))

    def test_merging_main_does_not_count_as_an_edit(self):
        self.branch("feature")
        self.write("changelog.d/added/1-f.md", "Feature.\n")
        self.commit("feature")
        self.git("checkout", "-q", "main")
        self.write("CHANGELOG.md", REAL.replace("# Changelog", "# Changelog ", 1))
        self.commit("main edits changelog")
        self.git("checkout", "-q", "feature")
        self.git("merge", "-q", "--no-edit", "main")
        self.assertEqual(self.check(), [])

    def test_release_pull_request_passes_and_a_tampered_one_fails(self):
        self.write("changelog.d/added/1-a.md", "Landed.\n")
        self.commit("fragment on main")
        self.branch("release")
        result = self.cli("release", "0.6.0", "--date", "2027-01-01")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.commit("release 0.6.0")
        self.assertEqual(self.check(), [])
        self.write("CHANGELOG.md", (self.dir / "CHANGELOG.md").read_text(encoding="utf-8")
                   .replace("- Landed.", "- Landed, edited.", 1))
        self.commit("tamper")
        self.assertTrue(any("differs from what" in p for p in self.check()))

    def test_deleting_a_fragment_outside_a_release_fails(self):
        self.write("changelog.d/added/1-a.md", "Landed.\n")
        self.commit("fragment on main")
        self.branch("drop")
        (self.dir / "changelog.d/added/1-a.md").unlink()
        self.commit("drop")
        self.assertTrue(any("removed only by a release" in p for p in self.check()))

    def test_script_run_by_a_plugin_hook_needs_a_fragment(self):
        self.write("hooks/hooks.json", json.dumps({"hooks": {"UserPromptSubmit": [{"hooks": [{
            "type": "command",
            "command": 'python3 "${CLAUDE_PLUGIN_ROOT}/scripts/hook.py"; exit 0'}]}]}}))
        self.write("scripts/hook.py", "print(1)\n")
        self.write("scripts/dev.py", "print(1)\n")
        self.commit("hook")
        self.branch("hook-change")
        self.write("scripts/dev.py", "print(2)\n")
        self.commit("dev tooling")
        self.assertEqual(self.check(), [])
        self.write("scripts/hook.py", "print(2)\n")
        self.commit("hook behavior")
        problems = self.check()
        self.assertTrue(any("scripts/hook.py" in p and "no changelog fragment" in p
                            for p in problems), problems)

    def test_editing_an_existing_fragment_is_not_a_new_entry(self):
        self.write("changelog.d/added/1-a.md", "Landed.\n")
        self.commit("fragment on main")
        self.branch("edit")
        self.write("changelog.d/added/1-a.md", "Landed, typo fixed.\n")
        self.write("internal/a.go", "package a // changed\n")
        self.commit("edit")
        self.assertTrue(any("no changelog fragment" in p for p in self.check()))
        self.write("changelog.d/fixed/2-b.md", "Own entry.\n")
        self.commit("own fragment")
        self.assertEqual(self.check(), [])

    def test_moving_a_misfiled_fragment_passes(self):
        self.write("changelog.d/added/1-a.md", "A fix that was filed as an addition.\n")
        self.commit("fragment on main")
        self.branch("move")
        (self.dir / "changelog.d/fixed").mkdir()
        self.git("mv", "changelog.d/added/1-a.md", "changelog.d/fixed/1-a-renamed.md")
        self.commit("move")
        self.assertEqual(self.check(), [])

    def test_symlinked_fragment_is_refused_and_never_read(self):
        secret = self.dir.parent / (self.dir.name + "-secret.txt")
        secret.write_text("SECRET-CONTENT\n", encoding="utf-8")
        try:
            (self.dir / "changelog.d/fixed").mkdir(parents=True)
            symlink_or_skip(self, secret, self.dir / "changelog.d/fixed/1-x.md")
            symlink_or_skip(self, secret.parent, self.dir / "changelog.d/added")
            before = (self.dir / "CHANGELOG.md").read_text(encoding="utf-8")
            for args in (["check"], ["preview"], ["release", "1.0.0", "--date", "2027-01-01"]):
                result = self.cli(*args)
                self.assertEqual(result.returncode, 1, (args, result.stderr))
                self.assertIn("changelog.d/fixed/1-x.md: not a regular file", result.stderr)
                self.assertIn("changelog.d/added: not a regular file", result.stderr)
                self.assertNotIn("SECRET-CONTENT", result.stdout + result.stderr)
            self.assertEqual((self.dir / "CHANGELOG.md").read_text(encoding="utf-8"), before)
            self.assertTrue((self.dir / "changelog.d/fixed/1-x.md").is_symlink())
            self.branch("link")
            self.write("internal/a.go", "package a // changed\n")
            self.commit("link")
            problems = self.check()
            self.assertTrue(any("1-x.md: not a regular file" in p for p in problems), problems)
            self.assertTrue(any("changelog.d/added: not a regular file" in p
                                for p in problems), problems)
        finally:
            secret.unlink()

    def test_cli_reads_labels_and_body_from_the_event(self):
        self.branch("event")
        self.write("internal/a.go", "package a // changed\n")
        self.commit("event")
        event = self.dir.parent / (self.dir.name + "-event.json")
        try:
            for body, code in [("no marker", 1), ("Changelog: none", 0)]:
                event.write_text(json.dumps({"pull_request": {"labels": [], "body": body}}))
                result = self.cli("check-pr", "--base", "main", "--head", "HEAD",
                                  "--event", str(event))
                self.assertEqual(result.returncode, code, result.stderr)
        finally:
            event.unlink()


# The decision of `check-pr`, one row per group of cases. Columns:
#   CHANGELOG.md   unchanged | release | edit (corrects a released entry)
#   changelog-edit label on the pull request
#   opt-out        the no-changelog label or the 'Changelog: none' marker
#   fragments      what the pull request does to fragments: none | added (a
#                  new file) | modified | moved | deleted (an existing file)
#   shipped        whether it also changes shipped code
# and the expected problems, by the rule that reports each:
#   A  CHANGELOG.md changes only at a release   (rule 1 of check_pr)
#   B  fragments are removed only by a release  (rule 2)
#   C  a release's fragment reappears           (rule 3)
#   D  shipped code without a new fragment      (rule 4)
# ANY matches every value of its column. Every combination must match exactly
# one row: a combination no row covers, or two rows cover, fails the test.
ANY = None
KEEP = ("none", "modified", "moved")
DECISION_TABLE = [
    # CHANGELOG.md  label  opt-out  fragments                  shipped  problems
    ("release",     ANY,   ANY,     ("none", "added", "modified", "deleted"), ANY, ""),
    ("release",     ANY,   ANY,     ("moved",),                ANY,     "C"),
    ("unchanged",   ANY,   ANY,     ("added",),                ANY,     ""),
    ("unchanged",   ANY,   ANY,     KEEP,                      False,   ""),
    ("unchanged",   ANY,   True,    KEEP,                      True,    ""),
    ("unchanged",   ANY,   False,   KEEP,                      True,    "D"),
    ("unchanged",   ANY,   True,    ("deleted",),              ANY,     "B"),
    ("unchanged",   ANY,   False,   ("deleted",),              False,   "B"),
    ("unchanged",   ANY,   False,   ("deleted",),              True,    "BD"),
    ("edit",        True,  ANY,     ("added",),                ANY,     ""),
    ("edit",        True,  ANY,     KEEP,                      False,   ""),
    ("edit",        True,  True,    KEEP,                      True,    ""),
    ("edit",        True,  False,   KEEP,                      True,    "D"),
    ("edit",        True,  True,    ("deleted",),              ANY,     "B"),
    ("edit",        True,  False,   ("deleted",),              False,   "B"),
    ("edit",        True,  False,   ("deleted",),              True,    "BD"),
    ("edit",        False, ANY,     ("added",),                ANY,     "A"),
    ("edit",        False, ANY,     KEEP,                      False,   "A"),
    ("edit",        False, True,    KEEP,                      True,    "A"),
    ("edit",        False, False,   KEEP,                      True,    "AD"),
    ("edit",        False, True,    ("deleted",),              ANY,     "AB"),
    ("edit",        False, False,   ("deleted",),              False,   "AB"),
    ("edit",        False, False,   ("deleted",),              True,    "ABD"),
]
PROBLEM_TEXT = {
    "A": "changes only at a release",
    "B": "removed only by a release",
    "C": "would be released again",
    "D": "adds no changelog fragment",
}


def table_rows(case):
    """The DECISION_TABLE rows that cover case."""
    def covers(want, value):
        return want is ANY or (value in want if isinstance(want, tuple) else want == value)
    return [row for row in DECISION_TABLE if all(covers(w, v) for w, v in zip(row, case))]


class DecisionTableTest(ScratchRepo):
    """Every combination of DECISION_TABLE's columns, run through check_pr."""

    TARGET = "changelog.d/added/1-old.md"   # the fragment a case touches
    OTHER = "changelog.d/fixed/2-other.md"  # released by every release case

    def setUp(self):
        super().setUp()
        self.write(self.TARGET, "Old entry.\n")
        self.write(self.OTHER, "Other entry.\n")
        self.commit("fragments on main")
        self.base = {path: (self.dir / path).read_text(encoding="utf-8")
                     for path in (self.TARGET, self.OTHER)}

    def build(self, changelog_state, fragments, shipped):
        self.git("checkout", "-q", "-f", "-B", "case", "main")
        self.git("clean", "-q", "-f", "-d")
        if fragments == "added":
            self.write("changelog.d/changed/3-new.md", "New entry.\n")
        elif fragments == "modified":
            self.write(self.TARGET, "Old entry, reworded.\n")
        elif fragments == "moved":
            self.git("mv", self.TARGET, self.OTHER.replace("2-other", "1-old"))
        elif fragments == "deleted":
            (self.dir / self.TARGET).unlink()
        self.write("internal/a.go" if shipped else "docs/x.md", "changed\n")
        if changelog_state == "release":
            # What `release` writes from the fragments whose paths are gone.
            (self.dir / self.OTHER).unlink()
            gone = [p for p in self.base if not (self.dir / p).exists()]
            released = [changelog.Fragment(p, self.base[p]) for p in gone]
            self.write("CHANGELOG.md", changelog.assemble(REAL, released, "9.9.9",
                                                          "2027-01-01"))
        elif changelog_state == "edit":
            log = changelog.Changelog(REAL)
            body = log.versions[1][1]
            n = next(i for i, line in enumerate(body) if line.startswith("- "))
            body[n] += " (corrected)"
            self.write("CHANGELOG.md", log.render())
        self.commit("case")

    def test_decision_table(self):
        columns = (("unchanged", "release", "edit"), (False, True), (False, True),
                   ("none", "added", "modified", "moved", "deleted"), (False, True))
        cases = [()]
        for values in columns:
            cases = [c + (v,) for c in cases for v in values]
        for case in cases:
            changelog_state, label, opt_out, fragments, shipped = case
            with self.subTest(case=case):
                rows = table_rows(case)
                self.assertEqual(len(rows), 1, f"rows covering {case}: {rows}")
                self.build(changelog_state, fragments, shipped)
                labels = {"changelog-edit"} if label else set()
                problems = self.check(labels=labels,
                                      body="Changelog: none\n" if opt_out else "")
                got = "".join(code for code, text in PROBLEM_TEXT.items()
                              if any(text in p for p in problems))
                self.assertEqual(got, rows[0][5], problems)
                self.assertEqual(len(problems), len(got), problems)
        # The opt-out label behaves as the marker does.
        self.build("unchanged", "none", True)
        self.assertEqual(self.check(labels={"no-changelog"}), [])
        self.build("unchanged", "deleted", False)
        self.assertEqual(len(self.check(labels={"no-changelog", "changelog-edit"})), 1)


if __name__ == "__main__":
    unittest.main()
