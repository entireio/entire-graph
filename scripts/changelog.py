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
        The pull request check; check_pr lists its four rules.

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
# not (see is_user_visible). Files the plugin runs from elsewhere in the
# repository come from its manifests (see plugin_run_files).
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

# The plugin installs the whole repository, so what users run outside the
# directories above is what its manifests name relative to the plugin root.
PLUGIN_MANIFESTS = ("hooks/hooks.json", ".claude-plugin/plugin.json")
PLUGIN_ROOT_REF = re.compile(r"\$\{?CLAUDE_PLUGIN_ROOT\}?/([^\s\"'`;|&<>)]+)")
# Scripts that no manifest names but that user settings written by earlier
# releases still run: `setup` recognizes this one (legacyStatusLineScript in
# internal/agentsetup/claude_statusline.go) as a legacy status line.
SETTINGS_SCRIPTS = ("scripts/entire-graph-statusline.sh",)

# A Markdown ATX heading: up to three spaces, one to six '#', then a space or
# the end of the line. '#1234 is fixed' is text.
ATX_HEADING = re.compile(r" {0,3}#{1,6}(?:[ \t]|$)")

# Tree modes of a regular file; anything else (symlink 120000, submodule
# 160000) is refused as a fragment.
REGULAR_MODES = ("100644", "100755")

SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?$")


class ChangelogError(Exception):
    pass


# --- fragments --------------------------------------------------------------


class Fragment:
    def __init__(self, path, text, regular=True):
        self.path = path
        # False for a symlink, submodule or other non-file entry: its text is
        # never read, so a release cannot copy what a link points to.
        self.regular = regular
        parts = path.split("/")
        self.section = parts[1] if len(parts) == 3 else None
        self.name = parts[-1]
        self.text = text

    def sort_key(self):
        # Natural order, so 99-x.md sorts before 100-x.md.
        return [int(p) if p.isdigit() else p for p in re.split(r"(\d+)", self.name)]

    def problems(self):
        if not self.regular:
            return [f"{self.path}: not a regular file; everything in {FRAGMENT_DIR}/ "
                    "must be a plain file (no symlinks or submodules)"]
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
            elif fence is None and ATX_HEADING.match(line):
                out.append(f"{self.path}:{n}: an entry has no headings; "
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
    """Every fragment in the working tree, plus every entry that is not a
    regular file (as a Fragment with regular=False, which fails validation).
    Symlinks, to files or directories, are never followed."""
    base = root / FRAGMENT_DIR
    if base.is_symlink() or (base.exists() and not base.is_dir()):
        return [Fragment(FRAGMENT_DIR, "", regular=False)]
    if not base.is_dir():
        return []
    out = []
    for dirpath, dirnames, filenames in os.walk(base, followlinks=False):
        for name in dirnames + filenames:
            p = Path(dirpath, name)
            rel = p.relative_to(root).as_posix()
            if p.is_symlink() or not (p.is_dir() or p.is_file()):
                out.append(Fragment(rel, "", regular=False))
            elif p.is_file() and is_fragment_path(rel):
                out.append(Fragment(rel, p.read_text(encoding="utf-8")))
    return sorted(out, key=lambda f: f.path)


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

    Fragments go ahead of the entries already written in a subsection, since
    every fragment is newer than those. Among themselves they follow natural
    file-name order (99-x.md before 100-x.md), which is not a date order: a
    name is any unique name. Existing subsections keep their text; a heading
    that appears twice is refused rather than merged or dropped.
    """
    lead, subs = split_subsections(body)
    lead = entry_lines("\n".join(lead))
    seen = set()
    for heading, _ in subs:
        if heading in seen:
            raise ChangelogError(f"{CHANGELOG} [Unreleased] has '### {heading}' more than "
                                 "once; merge them into one before releasing")
        seen.add(heading)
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
    """Fragments at rev; entries whose tree mode is not a regular file come
    back with regular=False and their content unread."""
    out = []
    for record in git(root, "ls-tree", "-r", "-z", rev, "--", FRAGMENT_DIR).split("\0"):
        if not record:
            continue
        meta, path = record.split("\t", 1)
        mode = meta.split(" ", 1)[0]
        if mode not in REGULAR_MODES:
            out.append(Fragment(path, "", regular=False))
        elif is_fragment_path(path):
            out.append(Fragment(path, git_file(root, rev, path)))
    return out


def plugin_run_files(root, rev):
    """Repository paths the plugin's manifests at rev run through
    ${CLAUDE_PLUGIN_ROOT}, read from every string in the parsed JSON."""
    found = set()

    def walk(value):
        if isinstance(value, str):
            found.update(m.group(1) for m in PLUGIN_ROOT_REF.finditer(value))
        elif isinstance(value, dict):
            for v in value.values():
                walk(v)
        elif isinstance(value, list):
            for v in value:
                walk(v)

    for manifest in PLUGIN_MANIFESTS:
        try:
            text = git_file(root, rev, manifest)
        except subprocess.CalledProcessError:
            continue  # not present at this revision
        try:
            walk(json.loads(text))
        except json.JSONDecodeError as e:
            raise ChangelogError(f"{manifest} at {rev} is not valid JSON: {e}") from e
    return found


def is_user_visible(path, shipped=()):
    """Whether a change to path reaches users. shipped holds further files the
    plugin runs (plugin_run_files); SETTINGS_SCRIPTS always count."""
    if (path not in USER_VISIBLE_FILES and path not in shipped
            and path not in SETTINGS_SCRIPTS
            and not path.startswith(USER_VISIBLE_PREFIXES)):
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
    try:
        base_text = git_file(root, merge_base, CHANGELOG)
        head_text = git_file(root, head, CHANGELOG)
    except subprocess.CalledProcessError:
        return f"{CHANGELOG} is missing on one side"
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
    """Problems with a pull request from base to head; empty when it passes.

    Four independent rules, each adding at most one problem (the table in
    changelog_test.py's DecisionTableTest lists every combination):

    1. CHANGELOG.md is edited, the edit is not a release, and the pull request
       is not labeled changelog-edit.
    2. A fragment is deleted and the pull request is not a release. Neither
       label nor the marker exempts this: only a release removes entries.
    3. A release deletes a fragment that reappears under another path, so the
       entry would be released twice.
    4. Shipped code changes, no new fragment is added, the pull request is not
       a release and it does not opt out.

    A release is a CHANGELOG.md change that is exactly what `release` writes
    from the fragments the pull request deletes, whatever its labels. Every
    fragment at head must also be well formed.
    """
    merge_base = git(root, "merge-base", base, head).strip()
    # Rename detection pairs a moved or renamed fragment (a misfiled section,
    # say) into one R record, so a move is neither a deletion nor a new entry.
    fields = git(root, "diff", "--find-renames", "--name-status", "-z",
                 merge_base, head).split("\0")
    changed = []  # (status letter, old path, new path)
    i = 0
    while i < len(fields) and fields[i]:
        status = fields[i][0]
        if status in "RC":
            changed.append((status, fields[i + 1], fields[i + 2]))
            i += 3
        else:
            changed.append((status, fields[i + 1], fields[i + 1]))
            i += 2
    paths = {p for _, old, new in changed for p in (old, new)}
    problems = list(validate(revision_fragments(root, head)))
    # Only a fragment that did not exist before is a new entry: editing or
    # moving an existing one documents some earlier change, not this one.
    added = [new for s, old, new in changed if is_fragment_path(new) and
             (s in "AC" or (s == "R" and not is_fragment_path(old)))]
    deleted = [old for s, old, new in changed if is_fragment_path(old) and
               (s == "D" or (s == "R" and not is_fragment_path(new)))]
    moved = [(old, new) for s, old, new in changed
             if s == "R" and is_fragment_path(old) and is_fragment_path(new)]
    edits_changelog = CHANGELOG in paths
    why_not_release = release_problem(root, merge_base, head) if edits_changelog else None
    is_release = edits_changelog and why_not_release is None
    opted_out = (NO_CHANGELOG_LABEL in labels or
                 any(line.strip() == NO_CHANGELOG_MARKER for line in body.splitlines()))

    if edits_changelog and not is_release and CHANGELOG_EDIT_LABEL not in labels:
        problems.append(
            f"{CHANGELOG} changes only at a release, and this change is not one: "
            f"{why_not_release}. Add the entry as a file under {FRAGMENT_DIR}/<section>/ "
            f"instead (see {FRAGMENT_README}), or label the pull request "
            f"'{CHANGELOG_EDIT_LABEL}' to correct a released entry.")
    if deleted and not is_release:
        problems.append(
            f"fragments are removed only by a release, and no label or marker changes "
            f"that: {', '.join(deleted)}")
    if moved and is_release:
        problems.append(
            "a release deletes every fragment it releases, but this one reappears under "
            "another path and would be released again: "
            + ", ".join(f"{old} -> {new}" for old, new in moved)
            + ". Move fragments in a separate pull request.")
    shipped = plugin_run_files(root, merge_base) | plugin_run_files(root, head)
    visible = sorted(p for p in paths if is_user_visible(p, shipped))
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
