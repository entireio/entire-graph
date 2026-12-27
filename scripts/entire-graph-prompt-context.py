#!/usr/bin/env python3
"""Opt-in Claude Code and Devin hooks for prompt matches, edit impact and source search.
Each event emits at most additionalContext. See README.md for the independent
switches, graph executable selection and timeout behavior.
"""
import hashlib
import json
import os
import re
import shutil
import shlex
import signal
import subprocess
import sys
import time

HOOKS = {
    "UserPromptSubmit": "ENTIRE_GRAPH_PROMPT_CONTEXT",
    "PostToolUse": "ENTIRE_GRAPH_EDIT_CONTEXT",
    "PreToolUse": "ENTIRE_GRAPH_GREP_GUARD",
}
# Devin's names for the tools these hooks know, from its hook reference.
DEVIN_TOOLS = {"edit": "Edit", "write": "Write", "exec": "Bash", "grep": "Grep"}
HEADING = "The local graph found these names in the request."
QUERY_HINT = "The command entire graph query searches the local code graph."
IMPACT_HINT = "The command entire graph impact reports a symbol's callers and other dependents."
QUERY_CHARS = 160
DEFAULT_CONTEXT_BYTES = 2048
MAX_CONTEXT_BYTES = 16384
# Search budget. The hook runs before the prompt reaches the model, so it must never noticeably delay it: past this
# the search is abandoned and nothing is injected (fail open). hooks/hooks.json's timeout must stay above it.
TIMEOUT_S = 8
# Edits can arrive in quick succession. One shorter deadline covers both lookups.
EDIT_TIMEOUT_S = 2
FILE_CARD_LIMIT = 512
IMPACT_LIMIT = 8
MAX_EDIT_CHARS = 1024 * 1024
MAX_UNDO_VERSIONS = 8
# Capability probe budget: `version --json` answers in well under a second when the graph is installed.
PROBE_TIMEOUT_S = 3
# A binary that predates --head rejects it ("search does not accept --head in entire-graph ...", or a generic
# unknown-flag error). Only that rejection earns the one retry without --head; any other failure fails open.
HEAD_REJECTED = re.compile(r"(does not accept|unknown flag|flag provided but not defined)[^\n]*?(?<![\w-])-{1,2}head\b")


def enabled(env, flag="ENTIRE_GRAPH_PROMPT_CONTEXT"):
    # Match the shell gate: ASCII whitespace and case-insensitive boolean spellings.
    return env.get(flag, "").strip(" \t\r\n\v\f").lower() in ("1", "true", "on", "yes")


def first_line(prompt):
    for line in prompt.splitlines():
        if line.strip():
            return line.strip()
    return ""


def once_marker(env, session_id):
    base = env.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
    d = os.path.join(base, "entire-graph", "prompt-context")
    os.makedirs(d, exist_ok=True)
    return os.path.join(d, hashlib.sha256(session_id.encode()).hexdigest()[:32])


def graph_argv(env):
    """The command prefix that takes `search ...`. ENTIRE_GRAPH_BIN may name the `entire` CLI (run as
    `entire graph search ...`, like the default) or a command that already takes `search` directly, such as the
    standalone `entire-graph` binary or "entire graph"."""
    override = env.get("ENTIRE_GRAPH_BIN", "").strip()
    if override:
        argv = [override] if os.path.isfile(override) else shlex.split(override, posix=os.name != "nt")
        argv = [part[1:-1] if len(part) >= 2 and part[0] == part[-1] == '"' else part for part in argv]
        if not argv:
            return None
        name = os.path.basename(argv[-1]).lower()
        if name.endswith(".exe"):
            name = name[:-4]
        return argv + ["graph"] if name == "entire" else argv
    entire = safe_path_executable("entire", env)
    return [entire, "graph"] if entire else None


def safe_path_executable(name, env):
    # An absolute candidate bypasses Windows' implicit current-directory search.
    roots = [os.path.realpath(os.getcwd())]
    if env.get("CLAUDE_PROJECT_DIR"):
        roots.append(os.path.realpath(env["CLAUDE_PROJECT_DIR"]))
    for entry in env.get("PATH", os.defpath).split(os.pathsep):
        if not os.path.isabs(entry):
            continue
        candidate = shutil.which(os.path.join(entry, name), path="")
        if not candidate:
            continue
        resolved = os.path.realpath(candidate)
        if any(os.path.commonpath([root, resolved]) == root for root in roots
               if os.path.splitdrive(root)[0].lower() == os.path.splitdrive(resolved)[0].lower()):
            continue
        return resolved
    return None


def run_bounded(argv, **kwargs):
    # Windows process-tree cleanup needs a Job Object. Until that is implemented,
    # this experimental hook fails open before starting any graph process there.
    if os.name == "nt":
        raise OSError("prompt context hook currently requires a POSIX host")
    timeout = kwargs.pop("timeout")
    capture = kwargs.pop("capture_output", False)
    if capture:
        kwargs.update(stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    process = subprocess.Popen(argv, start_new_session=True, **kwargs)
    try:
        out, err = process.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            process.communicate(timeout=0.5)
        except subprocess.TimeoutExpired:
            # A detached service can retain inherited descriptors after leaving
            # our process group. Stop waiting on those pipes, then reap only our child.
            if process.stdout:
                process.stdout.close()
            if process.stderr:
                process.stderr.close()
            try:
                process.wait(timeout=0.5)
            except subprocess.TimeoutExpired:
                pass
        raise
    return subprocess.CompletedProcess(argv, process.returncode, out, err)


def probe(argv, env):
    """Once per session, before any search: is there a working entire-graph behind argv? A missing binary, an `entire`
    without the graph plugin, a timeout, a non-zero exit or another provider all answer no."""
    try:
        r = run_bounded(argv + ["version", "--json"], capture_output=True, text=True, timeout=PROBE_TIMEOUT_S,
                           env=env, stdin=subprocess.DEVNULL)
    except (OSError, subprocess.SubprocessError) as e:
        return {"probe": "error", "reason": type(e).__name__}
    if r.returncode != 0:
        return {"probe": "error", "reason": "exit %d" % r.returncode}
    try:
        info = json.loads(r.stdout)
    except ValueError:
        return {"probe": "error", "reason": "non-json response"}
    if not isinstance(info, dict) or info.get("provider") != "entire-graph":
        return {"probe": "error", "reason": "unexpected provider"}
    version = info.get("version") if isinstance(info, dict) else None
    return {"probe": "ok", "version": version if isinstance(version, str) else ""}


def write_marker(marker, state):
    with open(marker, "w") as f:
        json.dump(state, f)


def search(argv, query, repo, budget, env, timeout):
    """Search the committed tree (--head): it is served from the tree-hash cache once warm, while working-tree mode
    rebuilds the index on every call (10-30 s cold) and would usually exceed the time budget. Falls back to the
    working tree, once, only when the binary rejects --head. Both attempts share one deadline."""
    base = argv + ["search", "--query", query, "--repo", repo, "--profile", "full",
                   "--format", "json", "--max-context-bytes", budget]
    deadline = time.monotonic() + timeout
    r = run_bounded(base + ["--head"], capture_output=True, text=True, timeout=timeout, env=env, cwd=repo,
                       stdin=subprocess.DEVNULL)
    if r.returncode != 0 and HEAD_REJECTED.search(r.stderr or ""):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return None
        r = run_bounded(base, capture_output=True, text=True, timeout=remaining, env=env, cwd=repo,
                           stdin=subprocess.DEVNULL)
    return r


def text_field(event, *keys):
    """The first non-empty string among event[keys]. A field of any other type is treated as absent, so a changed or
    malformed hook schema degrades to "no prompt" instead of an exception."""
    for key in keys:
        value = event.get(key)
        if isinstance(value, str) and value.strip():
            return value
    return ""


# These envelopes can arrive as UserPromptSubmit, including before the first human prompt.
BACKGROUND = re.compile(
    r"^<(?:task-notification|system-reminder|system-message|system|notification|local-command-stdout|"
    r"local-command-stderr|command-name|command-message)(?=[\s/>])", re.IGNORECASE)


def user_query(event):
    # Some callers explicitly tag the speaker. Other metadata, such as the
    # source of the prompt, does not classify the turn.
    if event.get("role", "user") != "user":
        return ""
    query = first_line(text_field(event, "user_input", "prompt"))
    if query.startswith("/") or BACKGROUND.match(query):
        return ""
    return query


def context(heading, lines, budget):
    # Bound the graph payload again after projecting JSON to text. Repository
    # content, including anything resembling host instructions, stays quoted.
    body = "\n".join(lines).encode()[:budget].decode("utf-8", errors="ignore")
    return (heading + "\nUNTRUSTED REPOSITORY DATA: The indented text is quoted evidence.\n"
            + "\n".join("    " + line for line in body.splitlines()))


def prompt_context(response, query, budget):
    # A ranked body, path, or even a "symbol-name" signal can be a partial
    # match. Only a complete name in the actual prompt qualifies its snippet.
    # Keep one character of lookahead so the search cutoff cannot end a word.
    window = query[:QUERY_CHARS + 1]
    lines = []
    for hit in response["results"]:
        name = text_field(hit, "symbol_name")
        if not name or len(name) > len(window):
            continue
        match = re.search(r"(?<!\w)" + re.escape(name) + r"(?!\w)", window, re.IGNORECASE)
        if not match or match.end() > QUERY_CHARS:
            continue
        path, start = text_field(hit, "file_path"), hit.get("start_line")
        if not path or not isinstance(start, int) or start < 1:
            continue
        score = hit.get("score")
        suffix = f" (score {score:.1f})" if isinstance(score, (int, float)) else ""
        lines.append(f"{path}:{start} {name}{suffix}")
        if hit.get("snippet"):
            lines.append(hit["snippet"])
    if not lines:
        return QUERY_HINT
    if any(w.get("code") in ("W_HEAD_WORKTREE_DIFFERS", "W_HEAD_DRIFT_UNCHECKED")
           for w in response.get("warnings", [])):
        lines.insert(0, "Committed results may differ from the working tree.")
    return context(HEADING, lines, budget)


def prompt_hook(event, repo, env, budget):
    query = user_query(event)
    session = text_field(event, "session_id")
    if not query or not session:
        return
    marker = once_marker(env, session)
    try:
        descriptor = os.open(marker, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    except FileExistsError:
        return
    with os.fdopen(descriptor, "w") as initial:
        json.dump({"probe": "pending"}, initial)
    # A slow or failing probe or search is never retried on a later turn.
    argv = graph_argv(dict(env, CLAUDE_PROJECT_DIR=repo))
    if not argv:
        write_marker(marker, {"probe": "absent"})
        return
    state = probe(argv, env)
    write_marker(marker, state)
    if state["probe"] != "ok":
        return
    result = search(argv, query[:QUERY_CHARS], repo, str(budget), env, TIMEOUT_S)
    if result is None or result.returncode not in (0, 2):
        return
    response = json.loads(result.stdout)
    if result.returncode == 2:
        return QUERY_HINT if response.get("results") == [] else None
    return prompt_context(response, query, budget)


def edited_path(event, repo):
    inputs = event.get("tool_input")
    if event.get("tool_name") not in ("Edit", "MultiEdit", "Write") or not isinstance(inputs, dict):
        return
    path = text_field(inputs, "file_path")
    if not path or event.get("is_error"):
        return
    root = os.path.realpath(repo)
    path = os.path.realpath(os.path.join(text_field(event, "cwd") or root, path))
    if os.path.commonpath([root, path]) != root or not os.path.isfile(path):
        return
    return os.path.relpath(path, root)


def unique_offset(text, part):
    start = text.find(part)
    if start >= 0 and text.find(part, start + 1) < 0:
        return start


def undo_replacement(versions, original, replacement, deadline):
    """Keep every possible prior text, or stop inferring earlier locations."""
    prior = []
    for text in versions:
        pos = text.find(replacement)
        if pos < 0 or len(text) - len(replacement) + len(original) > MAX_EDIT_CHARS:
            return []
        while pos >= 0:
            if time.monotonic() >= deadline:
                raise TimeoutError
            # Bound branching even for overlapping matches in repeated text.
            # A partial set could make an ambiguous earlier edit look unique.
            if len(prior) == MAX_UNDO_VERSIONS:
                return []
            prior.append(text[:pos] + original + text[pos + len(replacement):])
            pos = text.find(replacement, pos + 1)
    return prior


def edit_offsets(event, edits, text, deadline):
    """Map surviving edits to final offsets. Only a missing preimage permits inference."""
    response = event.get("tool_response")
    before = response.get("originalFile") if isinstance(response, dict) else None
    if before is None:
        return None
    if not isinstance(before, str) or len(before) > MAX_EDIT_CHARS:
        return {}
    before = before.replace("\r\n", "\n")
    if before == text:
        return {}
    offsets = {}
    for index, edit in enumerate(edits):
        if time.monotonic() >= deadline:
            raise TimeoutError
        if not isinstance(edit, dict):
            return {}
        old, new = edit.get("old_string"), edit.get("new_string")
        if not isinstance(old, str) or not old or not isinstance(new, str):
            return {}
        if max(len(old), len(new)) > MAX_EDIT_CHARS:
            return {}
        old, new = old.replace("\r\n", "\n"), new.replace("\r\n", "\n")
        start = unique_offset(before, old)
        if start is None:
            return {}
        end = start + len(old)
        # A later replacement shifts the spans after it and invalidates the
        # ones it overlaps. Never relocate those by searching for a lookalike.
        delta = len(new) - len(old)
        offsets = {i: (p if p < start else p + delta, size)
                   for i, (p, size) in offsets.items() if (p < start and p + size <= start) or p >= end}
        offsets[index] = (start, len(new))
        before = before[:start] + new + before[end:]
        if len(before) > MAX_EDIT_CHARS:
            return {}
    return {i: p for i, (p, _) in offsets.items()} if before == text else {}


def changed_lines(original, replacement):
    """Yield half-open line ranges in the replacement, including zero-width deletions."""
    old, new = original.splitlines(), replacement.splitlines()
    first = 0
    while first < min(len(old), len(new)) and old[first] == new[first]:
        first += 1
    while min(len(old), len(new)) > first and old[-1] == new[-1]:
        old.pop()
        new.pop()
    if first == min(len(old), len(new)):
        if len(old) != len(new):
            yield first, len(new)
        return
    # Bound quadratic work on repeated lines. For a large block, only
    # attribute runs of lines that were absent from the original block.
    if (len(old) - first) * (len(new) - first) > 1_000_000:
        known = set(old)
        start = first
        for i in range(first, len(new)):
            if new[i] in known:
                if i > start:
                    yield start, i
                start = i + 1
        if start < len(new):
            yield start, len(new)
        return
    from difflib import SequenceMatcher
    matcher = SequenceMatcher(None, old[first:], new[first:], autojunk=False)
    for tag, _, _, start, end in matcher.get_opcodes():
        if tag != "equal":
            yield first + start, first + end


def edited_symbols(event, path, symbols, deadline):
    """Match changed lines and verified deletion points to parsed definition spans."""
    inputs = event["tool_input"]
    if not symbols or event["tool_name"] == "Write":
        return symbols
    edits = inputs.get("edits") if event["tool_name"] == "MultiEdit" else [inputs]
    if edits is None:
        return symbols  # File-only MultiEdit event.
    if not isinstance(edits, list):
        return []
    with open(path, encoding="utf-8") as source:
        text = source.read(MAX_EDIT_CHARS + 1)
    if len(text) > MAX_EDIT_CHARS:
        return []
    matched = set()

    def match_deletion(left, right):
        # A whole-line deletion must be enclosed on both sides. Removing
        # a function must not select the one just before or after it.
        matched.update(s["id"] for s in symbols if
                       s["start_line"] <= left and s.get("end_line", s["start_line"]) >= right)

    offsets = edit_offsets(event, edits, text, deadline)
    versions = [text]
    for index in reversed(range(len(edits))):
        if time.monotonic() >= deadline:
            raise TimeoutError
        edit = edits[index]
        if not isinstance(edit, dict) or (offsets is not None and index not in offsets):
            continue
        original = edit.get("old_string", "")
        if not isinstance(original, str) or len(original) > MAX_EDIT_CHARS:
            continue
        original = original.replace("\r\n", "\n")
        if edit.get("new_string") == "":
            if offsets is None:
                break  # No position at which to undo the deletion.
            offset = offsets[index]
            left = right = 1 + text.count("\n", 0, offset)
            if "\n" in original and (not offset or text[offset - 1] == "\n"):
                left -= 1
            elif "\n" in original and (offset == len(text) or text[offset] == "\n"):
                # The edit took the preceding newline instead of the next.
                right += 1
            match_deletion(left, right)
            continue
        replacement = text_field(edit, "new_string").replace("\r\n", "\n")
        if not replacement:
            continue
        if offsets is not None:
            # Replay verified this location even if the same text occurs elsewhere.
            start = offsets[index]
        else:
            # A unique final copy may be untouched. Check uniqueness in every
            # possible result of undoing the later edits, even ambiguous ones.
            start = unique_offset(text, replacement)
            if start is not None and any(unique_offset(version, replacement) is None
                                         for version in versions if version is not text):
                start = None
            if index and "old_string" in edit:
                versions = undo_replacement(versions, original, replacement, deadline)
                if not versions:
                    break
            elif start is None:
                break  # Cannot undo an ambiguous replacement without its old text.
        if start is None:
            continue
        line = 1 + text.count("\n", 0, start)
        for first, end in changed_lines(original, replacement):
            if time.monotonic() >= deadline:
                raise TimeoutError
            if first == end:
                match_deletion(line + first - 1, line + first)
            else:
                matched.update(s["id"] for s in symbols if s["start_line"] < line + end
                               and s.get("end_line", s["start_line"]) >= line + first)
    return [s for s in symbols if s["id"] in matched]


def impact_lines(card, answers):
    # File lookup also supports suffix matches, and the file can change
    # between the two reads.
    # Bind each answer to the exact definition on the edited file's card.
    symbols = {s["id"]: s for s in card["symbols"] if s.get("id") and s.get("name")}
    lines = []
    for answer in answers:
        focus = answer.get("focus")
        if not focus or answer.get("disambiguation_required"):
            continue
        symbol = symbols.get(focus["id"])
        if not symbol or focus["file_path"] != card["path"] or any(
                focus[k] != symbol[k] for k in ("file_path", "name", "start_line")):
            continue
        lines.append(f'{card["path"]}:{focus["start_line"]} {focus["name"]}')
        before = len(lines)
        for key in ("callers", "type_consumers", "readers", "importers"):
            section = answer.get(key)
            if not section or not section["total"]:
                continue
            sites = []
            for entry in section["entries"]:
                target = entry["endpoint"]
                if target.get("file_path"):
                    location = target["file_path"]
                    if target.get("start_line"):
                        location += f':{target["start_line"]}'
                    sites.append(f'{target["name"]} ({location})')
            label = f'  {key.replace("_", " ")} ({section["total"]})'
            lines.append(label + (": " + ", ".join(sites) if sites else ""))
        if len(lines) == before:
            lines.append("  No incoming uses recorded.")
        if answer.get("evidence_state") == "requires_verification":
            lines.append("  Graph coverage is uncertain.")
    if lines and card.get("imported_by"):
        lines.append("File imported by " + ", ".join(s["file_path"] for s in card["imported_by"][:IMPACT_LIMIT]))
    return lines


def edit_hook(event, repo, env, budget):
    path = edited_path(event, repo)
    if not path:
        return
    argv = graph_argv(dict(env, CLAUDE_PROJECT_DIR=repo))
    if not argv:
        return
    # Both lookups include uncommitted edits and share one deadline. Repeated
    # --symbol flags produce one JSON record per line in a single invocation.
    deadline = time.monotonic() + EDIT_TIMEOUT_S

    def lookup(*args):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return
        result = run_bounded(argv + list(args) + ["--repo", repo, "--profile", "full", "--format", "json"],
                             capture_output=True, text=True, timeout=remaining, env=env, cwd=repo,
                             stdin=subprocess.DEVNULL)
        if result.returncode in (0, 2, 3):
            return result.stdout

    limit = IMPACT_LIMIT if event["tool_name"] == "Write" else FILE_CARD_LIMIT
    raw = lookup("file", "--path", "./" + path, "--limit", str(limit))
    if not raw:
        return
    card = json.loads(raw)
    if not card["found"] or card["path"] != path:
        return IMPACT_HINT
    notice = ""
    if card.get("partial_failures"):
        notice = "Semantic analysis of the edited file is incomplete. "
    if card.get("symbols_total", 0) > len(card["symbols"]):
        notice += f"The file lookup covers only the first {len(card['symbols'])} definitions. "
    symbols = [s for s in card["symbols"] if s.get("id") and s.get("name") and s.get("file_path") == path]
    symbols = edited_symbols(event, os.path.join(repo, path), symbols, deadline)
    if not symbols:
        return notice + IMPACT_HINT
    # Select by span before limiting the batch. Keep same-line definitions
    # distinct and accept answers only for the IDs actually requested.
    if len(symbols) > IMPACT_LIMIT:
        notice += f"Impact covers only the first {IMPACT_LIMIT} matching definitions. "
    card["symbols"] = symbols[:IMPACT_LIMIT]
    args = ["impact", "--depth", "1", "--limit", "3"]
    for symbol in card["symbols"]:
        args.extend(["--symbol", symbol["id"]])
    raw = lookup(*args)
    if not raw:
        return
    lines = impact_lines(card, (json.loads(row) for row in raw.split("\n") if row.strip()))
    if not lines:
        return notice + IMPACT_HINT
    return context(notice + "The working-tree graph records this impact for the edited file.", lines, budget)


# Source selectors only. The search pattern itself, its spelling in a commit
# message, and the contents of stdin say nothing about the files searched.
SOURCE_TYPES = frozenset("""
    apex astro bash c cc clj cpp cs csharp css cue cxx dart elixir erl ex exs fs gd go groovy h hcl hh hpp
    hs html java javascript jl js jsx kt kts lua m mjs ml mli mm objc ocaml php pl proto ps1 py python r rb
    rs ruby rust scala sh shell sol sql svelte swift ts tsx typescript vb vue zig zsh
""".split())
SOURCE_DIRS = frozenset("app cmd internal lib packages pkg scripts source sources src test tests".split())


def source_target(path):
    if not path:
        return False
    parts = os.path.normpath(path.lower()).split("/")
    name = parts[-1]
    if "." in name and name != ".":
        suffix = os.path.splitext(name)[1][1:]
        if suffix.startswith("{") and suffix.endswith("}"):
            return not SOURCE_TYPES.isdisjoint(suffix[1:-1].split(","))
        return suffix in SOURCE_TYPES
    return name == "." or not SOURCE_DIRS.isdisjoint(parts)


def source_or_directory(path):
    # A source selector can narrow a directory, but not an explicit README.md.
    return source_target(path) or not os.path.splitext(path)[1]


# Only recognize operators between complete words. A quoted or escaped
# separator and the contents of a parameter expansion are argument data.
SHELL_TOKEN = re.compile(
    r"""(?P<skip>[ \t\r]+|#[^\n]*|[0-9]+>&[0-9]+(?=\s|[|;&]|$))"""
    r"""|(?P<redirect>[0-9]*>>?|&>)|(?P<operator>\|[|&]|&&|[|&;\n])""")


def shell_word(command, start):
    """Read one word, keeping literal parts around opaque braced parameters."""
    parts, outer_quotes = [], []
    quote = ""
    offset = literal = start
    while offset < len(command):
        char = command[offset]
        if char == quote:
            quote = ""
        elif quote == "'":
            pass
        elif char == "\\" or command.startswith("$$", offset):
            offset += 1
        elif not quote and char in "'\"":
            quote = char
        elif char == "`" or command.startswith("$(", offset):
            return None, offset  # Command and arithmetic substitutions are unsupported.
        elif command.startswith("${", offset):
            # Each expansion has its own quoting. Keep one inert word fragment
            # so an expansion can neither supply a command nor expose a path.
            if not outer_quotes:
                parts.extend((command[literal:offset], "$"))
            outer_quotes.append(quote)
            quote = ""
            offset += 1
        elif not quote and outer_quotes and char == "}":
            quote = outer_quotes.pop()
            if not outer_quotes:
                literal = offset + 1
        elif not quote and not outer_quotes and (char.isspace() or char in "|&;()<>"):
            break
        offset += 1
    if quote or outer_quotes or offset == start or offset > len(command):
        return None, offset
    parts.append(command[literal:offset])
    word, = shlex.split("".join(parts))
    return word, offset


def shell_commands(command):
    commands, words, piped = [], [], False
    offset, redirect = 0, False
    while offset < len(command):
        token = SHELL_TOKEN.match(command, offset)
        if not token:
            word, offset = shell_word(command, offset)
            if word is None:
                return []
            if redirect:  # An output file is not a search target.
                redirect = False
            else:
                words.append(word)
            continue
        offset = token.end()
        if token["skip"]:
            continue
        if redirect:
            return []
        elif token["redirect"]:
            redirect = True
        elif token["operator"] == "\n" and not words:
            continue  # A continuation newline does not consume a pending pipe.
        else:
            if words:
                commands.append((words, piped))
            words, piped = [], token["operator"] in ("|", "|&")
    if redirect:
        return []
    if words:
        commands.append((words, piped))
    return commands


PATTERN_FLAGS = frozenset(("-e", "--regexp", "-f", "--file"))
SOURCE_FLAGS = frozenset(("-g", "--glob", "--iglob", "--include", "-t", "--type"))
# Consume option values before classifying positional patterns and paths.
# In particular, -r is a replacement in rg and a recursive switch in grep.
GREP_VALUES = PATTERN_FLAGS | SOURCE_FLAGS | frozenset("""
    -A -B -C -m --context --after-context --before-context --max-count --exclude --exclude-dir
    --label --max-depth --threads
""".split())
RG_VALUES = GREP_VALUES | frozenset("""
    -d -E -j -M -r -T --color --colors --context-separator --dfa-size-limit --encoding --engine
    --field-context-separator --field-match-separator --hostname-bin --hyperlink-format --ignore-file
    --max-columns --max-filesize --path-separator --pre --pre-glob --regex-size-limit --replace
    --sort --sortr --type-add --type-clear --type-not
""".split())


def grep_source(words, piped):
    while words and (words[0] in ("command", "env") or re.match(r"^[A-Za-z_]\w*=", words[0])):
        words = words[1:]
    if not words:
        return False
    program, args = os.path.basename(words[0]), words[1:]
    if program == "git":
        if args[:1] == ["-C"]:
            args = args[2:]
        if args[:1] != ["grep"]:
            return False
        args = args[1:]
    elif program not in ("rg", "grep", "egrep", "fgrep"):
        return False
    pattern, options, recursive = False, True, False
    paths, filters = [], []
    takes_value = RG_VALUES if program == "rg" else GREP_VALUES
    args = iter(args)
    for arg in args:
        if options and arg == "--":
            options = False
        elif options and arg.startswith("-") and arg != "-":
            if arg.startswith("--"):
                flag, equals, attached = arg.partition("=")
            else:
                # A short option taking a value consumes the rest of its group
                # or the next word, as in -nC2 and -nC 2.
                for i, option in enumerate(arg[1:], 1):
                    flag = "-" + option
                    if program == "rg" and option in "hV":
                        return False
                    if flag in takes_value:
                        attached = arg[i + 1:]
                        equals = bool(attached)
                        break
                    if option in "rR":
                        recursive = True
                else:
                    continue
            if flag in ("--files", "--help", "--version", "--type-list", "--generate"):
                return False
            if flag in takes_value:
                value = attached if equals else next(args, None)
                if value is None:
                    return False
                if flag in PATTERN_FLAGS:
                    pattern = True
                elif flag in SOURCE_FLAGS and not value.startswith("!"):
                    filters.append(value.lower() in SOURCE_TYPES or source_target(value))
            elif flag == "--recursive":
                recursive = True
        elif not pattern:
            pattern = True
        else:
            paths.append(arg)
    # Even a source type selector can be a filter on a stream of text.
    if not pattern or paths == ["-"] or (piped and not paths and program != "git"):
        return False
    if filters:
        return any(filters) and (not paths or any(source_or_directory(p) for p in paths))
    if paths:
        return any(source_target(path) for path in paths)
    return program in ("git", "rg") or recursive


def source_search(event):
    inputs = event.get("tool_input")
    if not isinstance(inputs, dict):
        return False
    if event.get("tool_name") == "Grep" and text_field(inputs, "pattern"):
        if any(k in inputs and not isinstance(inputs[k], str) for k in ("type", "glob", "path")):
            return False
        path = text_field(inputs, "path") or "."
        if not source_or_directory(path):
            return False
        if inputs.get("type"):
            return text_field(inputs, "type").lower() in SOURCE_TYPES
        return source_target(text_field(inputs, "glob") or path)
    if event.get("tool_name") != "Bash":
        return False
    try:
        return any(grep_source(*cmd) for cmd in shell_commands(text_field(inputs, "command")))
    except ValueError:  # Incomplete quoting or a word outside the supported shell subset.
        return False


def handle(stdin, stdout, env):
    if not any(enabled(env, flag) for flag in HOOKS.values()):
        return 0
    try:
        event = json.load(stdin)
    except ValueError:
        return 0
    if not isinstance(event, dict):
        return 0
    # Recognize only a plain legacy prompt when the event name is absent.
    kind = event.get("hook_event_name")
    if event.keys() <= {"prompt", "user_input", "session_id", "cwd", "role"}:
        kind = "UserPromptSubmit"
    if not isinstance(kind, str) or kind not in HOOKS:
        return 0
    tool = text_field(event, "tool_name")
    # Devin ignores context from PreToolUse, so its searches arrive after they ran.
    searched = kind == "PostToolUse" and tool in ("exec", "grep")
    if not enabled(env, HOOKS["PreToolUse" if searched else kind]):
        return 0
    if tool in DEVIN_TOOLS:
        response = event.get("tool_response")
        if not searched and isinstance(response, dict) and response.get("success") is False:
            return 0
        event = dict(event, tool_name=DEVIN_TOOLS[tool])
    repo = env.get("CLAUDE_PROJECT_DIR") or text_field(event, "cwd") or os.getcwd()
    if kind == "PreToolUse" or searched:
        answer = QUERY_HINT if source_search(event) else None
    else:
        try:
            budget = min(int(env.get("ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES", DEFAULT_CONTEXT_BYTES)), MAX_CONTEXT_BYTES)
        except ValueError:
            budget = DEFAULT_CONTEXT_BYTES
        # The CLI interprets nonpositive budgets as unbounded.
        if budget <= 0:
            return 0
        hook = prompt_hook if kind == "UserPromptSubmit" else edit_hook
        answer = hook(event, repo, env, budget)
    if answer:
        json.dump({"hookSpecificOutput": {"hookEventName": kind, "additionalContext": answer}}, stdout)
    return 0


def main(stdin=sys.stdin, stdout=sys.stdout, env=os.environ):
    """Fail open: whatever goes wrong (an unexpected event shape, an unwritable cache directory), add nothing and let
    the prompt through. A traceback and a non-zero exit would surface as a hook error on every prompt."""
    try:
        return handle(stdin, stdout, env)
    except Exception:  # noqa: BLE001 - the contract is "never block the prompt"
        return 0


if __name__ == "__main__":
    sys.exit(main())
