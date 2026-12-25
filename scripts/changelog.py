#!/usr/bin/env python3
"""Changelog fragments: one file per change, assembled into CHANGELOG.md at release.

Each user-visible change adds one Markdown file under ``changelog.d/<section>/``
instead of editing ``CHANGELOG.md``. The directory names the Keep a Changelog
section; the file holds the entry text without its leading ``- ``. Because
every change adds a different file, two branches never touch the same lines.

    scripts/changelog.py check
        Validate every fragment in the working tree.
    scripts/changelog.py preview
        Print the [Unreleased] section as a release would write it.
    scripts/changelog.py release <version> [--date YYYY-MM-DD]
        Move the fragments into CHANGELOG.md as a new version section and
        delete them. `mise run changelog:release <version>` runs this.
    scripts/changelog.py check-pr --base <rev> --head <rev> [--event <path>]
        The pull request check: fail when CHANGELOG.md is edited other than by
        `release`, and when shipped code changes without a fragment.

Standard library only, so CI runs it with the runner's python3.
"""

import argparse
import datetime
import json
import os
import re
import subprocess
import sys
from pathlib import Path

CHANGELOG = "CHANGELOG.md"
FRAGMENT_DIR = "changelog.d"
FRAGMENT_README = FRAGMENT_DIR + "/README.md"
REPO_URL = "https://github.com/entireio/entire-graph"

# Directory name -> heading, in the order a version section lists them. The
# order matches the sections CHANGELOG.md already uses: [0.5.0] opens with
# Removed and ends with Documentation, and [Unreleased] keeps that order.
SECTIONS = [
    ("removed", "Removed"),
    ("added", "Added"),
    ("changed", "Changed"),
    ("deprecated", "Deprecated"),
    ("fixed", "Fixed"),
    ("security", "Security"),
    ("documentation", "Documentation"),
]
SECTION_HEADING = dict(SECTIONS)

# Pull request opt-outs from the fragment requirement, and from the rule that
# CHANGELOG.md only changes at a release.
NO_CHANGELOG_LABEL = "no-changelog"
NO_CHANGELOG_MARKER = "Changelog: none"
CHANGELOG_EDIT_LABEL = "changelog-edit"

# Paths that reach users: the binary's sources, the plugin manifest, the
# GitHub Action and the agent plugin files. Tests and fixtures under them do
# not (see is_user_visible).
USER_VISIBLE_PREFIXES = (
    "cmd/",
    "internal/",
    "rust/",
    "action/",
    "hooks/",
    "skills/",
    ".claude-plugin/",
)
USER_VISIBLE_FILES = ("action.yml", "entire-plugin.yml", "go.mod")

SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?$")


class ChangelogError(Exception):
    pass


# --- fragments --------------------------------------------------------------


class Fragment:
    def __init__(self, path, text):
        self.path = path
        parts = path.split("/")
        self.section = parts[1] if len(parts) == 3 else None
        self.name = parts[-1]
        self.text = text

    def sort_key(self):
        # Natural order, so 99-x.md sorts before 100-x.md.
        return [int(p) if p.isdigit() else p for p in re.split(r"(\d+)", self.name)]

    def problems(self):
        if self.section is None or not self.name.endswith(".md") or self.name == ".md":
            return [f"{self.path}: fragments are {FRAGMENT_DIR}/<section>/<name>.md"]
        if self.section not in SECTION_HEADING:
            known = ", ".join(s for s, _ in SECTIONS)
            return [f"{self.path}: unknown section {self.section!r} (one of: {known})"]
        lines = entry_lines(self.text)
        if not lines:
            return [f"{self.path}: empty fragment"]
        out = []
        if lines[0].startswith(("- ", "* ", "+ ")) or lines[0] in ("-", "*", "+"):
            out.append(f"{self.path}: write the entry text without the leading list marker")
        if lines[0][:1].isspace():
            out.append(f"{self.path}: the first line must not be indented")
        fence = None
        for n, line in enumerate(lines, 1):
            stripped = line.lstrip()
            marker = stripped[:3]
            if marker in ("```", "~~~"):
                fence = None if fence == marker else (fence or marker)
            elif fence is None and line.startswith("#"):
                out.append(f"{self.path}:{n}: a heading would split the section; "
                           "the directory names the section")
        return out

    def render(self):
        lines = entry_lines(self.text)
        out = ["- " + lines[0]]
        out += ["  " + line if line else "" for line in lines[1:]]
        return out


def entry_lines(text):
    lines = [line.rstrip() for line in text.replace("\r\n", "\n").split("\n")]
    while lines and not lines[0]:
        lines.pop(0)
    while lines and not lines[-1]:
        lines.pop()
    return lines


def is_fragment_path(path):
    return path.startswith(FRAGMENT_DIR + "/") and path != FRAGMENT_README


def worktree_fragments(root):
    base = root / FRAGMENT_DIR
    if not base.is_dir():
        return []
    out = []
    for p in sorted(base.rglob("*")):
        if p.is_file():
            rel = p.relative_to(root).as_posix()
            if is_fragment_path(rel):
                out.append(Fragment(rel, p.read_text(encoding="utf-8")))
    return out


def validate(fragments):
    problems = []
    for f in fragments:
        problems += f.problems()
    return problems


# --- CHANGELOG.md structure -------------------------------------------------


class Changelog:
    """CHANGELOG.md split at its level-2 headings.

    preamble: lines before the first ``## `` heading.
    versions: [heading line, body lines] per ``## `` section, newest first.
    links: the trailing link reference definitions (``[0.5.0]: <url>``).
    """

    def __init__(self, text):
        lines = text.split("\n")
        if lines and lines[-1] == "":
            lines.pop()
        end = len(lines)
        while end and not lines[end - 1].strip():
            end -= 1
        start = end
        while start and is_link_definition(lines[start - 1]):
            start -= 1
        self.links = lines[start:end]
        body = lines[:start]
        self.preamble, self.versions = [], []
        fence = None
        for line in body:
            marker = line.lstrip()[:3]
            if marker in ("```", "~~~"):
                fence = None if fence == marker else (fence or marker)
            if fence is None and line.startswith("## "):
                self.versions.append([line, []])
            elif self.versions:
                self.versions[-1][1].append(line)
            else:
                self.preamble.append(line)
        if not self.versions or version_label(self.versions[0][0]) != "Unreleased":
            raise ChangelogError(f"{CHANGELOG} must open with a '## [Unreleased]' section")

    def labels(self):
        return [version_label(h) for h, _ in self.versions]

    def render(self):
        lines = list(self.preamble)
        for heading, body in self.versions:
            lines.append(heading)
            lines += body
        if self.links:
            while lines and not lines[-1]:
                lines.pop()
            lines.append("")
            lines += self.links
        return "\n".join(lines) + "\n"


def is_link_definition(line):
    if not line.startswith("[") or "]: " not in line:
        return False
    label = line[1:line.index("]: ")]
    return bool(label) and "]" not in label


def version_label(heading):
    rest = heading[len("## "):]
    if rest.startswith("[") and "]" in rest:
        return rest[1:rest.index("]")]
    return rest.split(" ", 1)[0]


def split_subsections(body):
    """Body lines of a version section -> (lead lines, [(heading, entry lines)])."""
    lead, subs = [], []
    fence = None
    for line in body:
        marker = line.lstrip()[:3]
        if marker in ("```", "~~~"):
            fence = None if fence == marker else (fence or marker)
        if fence is None and line.startswith("### "):
            subs.append((line[len("### "):].strip(), []))
        elif subs:
            subs[-1][1].append(line)
        else:
            lead.append(line)
    return lead, [(h, entry_lines("\n".join(b))) for h, b in subs]


def merged_unreleased(body, fragments):
    """The [Unreleased] body with fragments placed under their headings.

    Fragments go first in their subsection, in file-name order: entries in
    CHANGELOG.md read newest first, and every fragment is newer than the
    hand-written entries already there. Existing subsections keep their text.
    """
    lead, subs = split_subsections(body)
    lead = entry_lines("\n".join(lead))
    existing = dict(subs)
    by_section = {}
    for f in sorted(fragments, key=Fragment.sort_key):
        by_section.setdefault(SECTION_HEADING[f.section], []).append(f)
    order = [h for _, h in SECTIONS if h in existing or h in by_section]
    order += [h for h, _ in subs if h not in SECTION_HEADING.values()]
    out = [""]
    if lead:
        out += lead + [""]
    for heading in order:
        out += ["### " + heading, ""]
        entries = [f.render() for f in by_section.get(heading, [])]
        for rendered in entries:
            out += rendered + [""]
        if existing.get(heading):
            out += existing[heading] + [""]
    return out, any(existing.values()) or bool(lead)


def assemble(text, fragments, version, date):
    """CHANGELOG.md text with [Unreleased] and the fragments released as version."""
    if not SEMVER.match(version):
        raise ChangelogError(f"{version!r} is not a version like 1.2.3")
    if "-nightly." in version:
        raise ChangelogError("nightly prereleases are not listed in the changelog")
    problems = validate(fragments)
    if problems:
        raise ChangelogError("\n".join(problems))
    log = Changelog(text)
    if version in log.labels():
        raise ChangelogError(f"{CHANGELOG} already has a section for {version}")
    body, had_entries = merged_unreleased(log.versions[0][1], fragments)
    if not fragments and not had_entries:
        raise ChangelogError("nothing to release: no fragments and an empty [Unreleased]")
    previous = next((label for label in log.labels()[1:] if SEMVER.match(label)), None)
    log.versions[0][1] = [""]
    log.versions.insert(1, [f"## [{version}] - {date}", body])
    if previous:
        link = f"[{version}]: {REPO_URL}/compare/v{previous}...v{version}"
    else:
        link = f"[{version}]: {REPO_URL}/releases/tag/v{version}"
    log.links.insert(0, link)
    return log.render()


def preview(text, fragments):
    problems = validate(fragments)
    if problems:
        raise ChangelogError("\n".join(problems))
    log = Changelog(text)
    body, _ = merged_unreleased(log.versions[0][1], fragments)
    return "\n".join([log.versions[0][0]] + body).rstrip("\n") + "\n"


# --- pull request check -----------------------------------------------------


def git(root, *args):
    return subprocess.run(["git", "-C", str(root), *args], check=True,
                          capture_output=True, text=True).stdout


def git_file(root, rev, path):
    return subprocess.run(["git", "-C", str(root), "show", f"{rev}:{path}"], check=True,
                          capture_output=True).stdout.decode("utf-8")


def revision_fragments(root, rev):
    out = git(root, "ls-tree", "-r", "--name-only", "-z", rev, "--", FRAGMENT_DIR)
    return [Fragment(p, git_file(root, rev, p))
            for p in out.split("\0") if p and is_fragment_path(p)]


def is_user_visible(path):
    if path not in USER_VISIBLE_FILES and not path.startswith(USER_VISIBLE_PREFIXES):
        return False
    parts = path.split("/")
    name = parts[-1]
    if "testdata" in parts or "tests" in parts or path.startswith("internal/corpus/"):
        return False
    if name.endswith(("_test.go", "_test.py", "_test.sh")) or name == "tests.rs":
        return False
    return True


def release_problem(root, merge_base, head):
    """None when head's CHANGELOG.md is exactly a release of merge_base's fragments."""
    base_text = git_file(root, merge_base, CHANGELOG)
    head_text = git_file(root, head, CHANGELOG)
    try:
        head_log = Changelog(head_text)
        base_labels = Changelog(base_text).labels()
    except ChangelogError as e:
        return str(e)
    new = [(h, label) for (h, _), label in zip(head_log.versions, head_log.labels())
           if label not in base_labels]
    if not new:
        return "it adds no version section"
    if len(new) > 1:
        return f"it adds {len(new)} version sections; a release adds one"
    heading, version = new[0]
    date = heading.split(" - ", 1)[1].strip() if " - " in heading else ""
    head_paths = {f.path for f in revision_fragments(root, head)}
    released = [f for f in revision_fragments(root, merge_base) if f.path not in head_paths]
    try:
        expected = assemble(base_text, released, version, date)
    except ChangelogError as e:
        return str(e)
    if expected != head_text:
        return (f"it differs from what `scripts/changelog.py release {version} --date {date}` "
                "writes from the fragments it deletes")
    return None


def pull_request_context(event_path):
    if not event_path:
        return set(), ""
    with open(event_path, encoding="utf-8") as fh:
        pr = json.load(fh).get("pull_request") or {}
    labels = {label.get("name", "") for label in pr.get("labels") or []}
    return labels, pr.get("body") or ""


def check_pr(root, base, head, labels, body):
    """Problems with a pull request from base to head; empty when it passes."""
    merge_base = git(root, "merge-base", base, head).strip()
    changes = []
    for line in git(root, "diff", "--no-renames", "--name-status", "-z",
                    merge_base, head).split("\0"):
        if line:
            changes.append(line)
    # -z with --name-status alternates status and path.
    changed = list(zip(changes[0::2], changes[1::2]))
    problems = [p for p in validate(revision_fragments(root, head))]
    added = [p for s, p in changed if s != "D" and is_fragment_path(p)]
    deleted = [p for s, p in changed if s == "D" and is_fragment_path(p)]
    edits_changelog = any(p == CHANGELOG for _, p in changed)
    is_release = False
    if edits_changelog and CHANGELOG_EDIT_LABEL not in labels:
        why = release_problem(root, merge_base, head)
        if why is None:
            is_release = True
        else:
            problems.append(
                f"{CHANGELOG} changes only at a release, and this change is not one: {why}. "
                f"Add the entry as a file under {FRAGMENT_DIR}/<section>/ instead "
                f"(see {FRAGMENT_README}), or label the pull request "
                f"'{CHANGELOG_EDIT_LABEL}' to correct a released entry.")
    elif deleted and not edits_changelog:
        problems.append(f"fragments are removed only by a release: {', '.join(deleted)}")
    visible = [p for _, p in changed if is_user_visible(p)]
    opted_out = (NO_CHANGELOG_LABEL in labels or
                 any(line.strip() == NO_CHANGELOG_MARKER for line in body.splitlines()))
    if visible and not added and not is_release and not opted_out:
        shown = ", ".join(visible[:5]) + (" ..." if len(visible) > 5 else "")
        problems.append(
            f"this change touches shipped code ({shown}) and adds no changelog fragment. "
            f"Add {FRAGMENT_DIR}/<section>/<name>.md (see {FRAGMENT_README}), or, when "
            f"users see no difference, put a line '{NO_CHANGELOG_MARKER}' in the pull "
            f"request description or label it '{NO_CHANGELOG_LABEL}'.")
    return problems


# --- command line -----------------------------------------------------------


def repo_root():
    return Path(__file__).resolve().parent.parent


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    parser.add_argument("--repo", type=Path, default=None,
                        help="repository root (default: this script's repository)")
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("check", help="validate the fragments in the working tree")
    sub.add_parser("preview", help="print [Unreleased] as a release would write it")
    rel = sub.add_parser("release", help="assemble the fragments into CHANGELOG.md")
    rel.add_argument("version")
    rel.add_argument("--date", default=None, help="release date (default: today, UTC)")
    pr = sub.add_parser("check-pr", help="the pull request check")
    pr.add_argument("--base", required=True)
    pr.add_argument("--head", required=True)
    pr.add_argument("--event", default=os.environ.get("GITHUB_EVENT_PATH"),
                    help="GitHub event JSON with the pull request's labels and body")
    args = parser.parse_args(argv)
    root = args.repo.resolve() if args.repo else repo_root()

    try:
        if args.command == "check":
            problems = validate(worktree_fragments(root))
            for p in problems:
                print(p, file=sys.stderr)
            return 1 if problems else 0
        if args.command == "preview":
            text = (root / CHANGELOG).read_text(encoding="utf-8")
            sys.stdout.write(preview(text, worktree_fragments(root)))
            return 0
        if args.command == "release":
            version = args.version[1:] if args.version.startswith("v") else args.version
            date = args.date or datetime.datetime.now(datetime.timezone.utc).date().isoformat()
            if not re.match(r"^\d{4}-\d{2}-\d{2}$", date):
                raise ChangelogError(f"--date {date!r} is not YYYY-MM-DD")
            path = root / CHANGELOG
            fragments = worktree_fragments(root)
            path.write_text(assemble(path.read_text(encoding="utf-8"), fragments,
                                     version, date), encoding="utf-8")
            for f in fragments:
                (root / f.path).unlink()
            for d in sorted((root / FRAGMENT_DIR).glob("*/"), reverse=True):
                if d.is_dir() and not any(d.iterdir()):
                    d.rmdir()
            print(f"released {len(fragments)} fragment(s) as {version} in {CHANGELOG}",
                  file=sys.stderr)
            return 0
        labels, body = pull_request_context(args.event)
        problems = check_pr(root, args.base, args.head, labels, body)
        for p in problems:
            print(f"::error::{p}" if os.environ.get("GITHUB_ACTIONS") else p, file=sys.stderr)
        if not problems:
            print("changelog check passed", file=sys.stderr)
        return 1 if problems else 0
    except ChangelogError as e:
        print(e, file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as e:
        print(f"git failed: {' '.join(e.cmd)}: {e.stderr.strip() if e.stderr else ''}",
              file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
