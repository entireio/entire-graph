#!/usr/bin/env python3
"""Replay qualification for entire-graph locate calls. v2, after peer review.

Answers ONE question before any replay-savings number is quoted: of the graph locate calls
recorded in agent transcripts, how many can be replayed, and at what fidelity?

  source-identity-candidate
                   the recorded RESPONSE carries a real commit AND tree, so the call is a
                   CANDIDATE for exact replay. Not a certification: the binary, its build, the
                   working directory, the option set and the source's clean status are all
                   unqualified here.
  frozen-render  : the recorded RESPONSE can be re-rendered to compare payload/coverage.
                   Requires a payload with STRUCTURE -- several ranked entries carrying the
                   renderer's own marks, or a JSON envelope with real per-result fields --
                   not rank-shaped text, which any printf can produce.
  unattributable-output
                   a graph call is present but the transcript cannot say which stage produced
                   the recorded bytes: stdout redirected away, piped, teed, multi-statement,
                   or guarded by && / ||.
  neither        : replayable at neither fidelity.
  full-execution : NOT ASSESSED. This parser establishes none of the bindings exact replay
                   needs, so the tier is reported as UNKNOWN rather than zero. That is a
                   statement about this classifier and the records it has been shown, NOT
                   about transcripts as a medium -- a harness recording the raw response
                   alongside a receipt and build metadata would qualify, and one exists.

Tiers are reported separately and never summed.

v1 DEFECTS, all found by peer review, all fixed here, each with a fixture in tests():
  1. "graph" substring + a verb anywhere counted `echo 'graph search'` as a call. Now the
     invocation must be the HEAD of a pipeline stage, and the verb must follow the binary.
  2. --repo parsed by regex, so quoted paths broke. Now shlex.
  3. any 40-hex anywhere counted as a revision, including inside --query text.
  4. one ranking line counted as a frozen-renderable payload.
  5. subagent transcripts were skipped entirely.
  6. malformed / non-list content raised TypeError.

Read-only. Never writes the corpus.
"""
import json, glob, os, re, sys, shlex, hashlib, collections

RANK = re.compile(r'^\s*\d+\.\s+\S+?:\d+', re.M)
HEX40 = re.compile(r'^[0-9a-f]{40}$')
VERBS = {"query", "search", "neighbors", "impact", "def", "explain"}
SPLIT = re.compile(r'\|\||&&|[|;&\n]')


def _mask_shell(command):
    r"""Blank quoted spans, escaped characters and trailing comments.

    Peer review defeated the quote-only version with `# entire graph query` inside a comment
    and with `\;` escaped separators. Length is preserved so offsets stay valid.
    """
    cmd = command or ""
    out, quote, k = [], None, 0
    while k < len(cmd):
        ch = cmd[k]
        if quote:
            if ch == "\\" and quote != "'" and k + 1 < len(cmd):
                out.append("  "); k += 2; continue
            out.append(ch if ch == quote else " ")
            if ch == quote:
                quote = None
            k += 1
            continue
        if ch == "\\":
            # an escaped character is literal text, never a separator
            out.append("  " if k + 1 < len(cmd) else " ")
            k += 2
            continue
        if ch == "#":
            # A shell comment ends at the NEWLINE. The first repair blanked everything to the
            # end of the string, so `# note\nentire graph query ...` lost a command the shell
            # really runs -- a false negative introduced by the fix for a false positive.
            # It also appended spaces without advancing the read cursor, which desynchronised
            # the mask from the source and silently corrupted every later offset.
            nl = cmd.find("\n", k)
            if nl < 0:
                out.append(" " * (len(cmd) - k)); break
            out.append(" " * (nl - k)); k = nl
            continue
        if ch in "'\"":
            quote = ch; out.append(ch); k += 1; continue
        out.append(ch); k += 1
    return "".join(out).ljust(len(cmd))[:len(cmd)]


def _mask_quoted(command):
    """Blank out quoted spans so separators INSIDE them cannot create a fake statement.

    Peer review fixture: `echo 'graph search; entire graph query --repo .'` split on the
    quoted semicolon and the tail became an "invocation". Length is preserved so offsets
    stay valid for the caller.
    """
    out, quote = [], None
    for ch in command or "":
        if quote:
            out.append(" " if ch != quote else ch)
            if ch == quote: quote = None
        elif ch in "'\"":
            quote = ch; out.append(ch)
        else:
            out.append(ch)
    return "".join(out)


def stages(command):
    """Leading stage of each statement -- the only position a real invocation occupies."""
    out = []
    masked = _mask_shell(command or "")
    for lo, hi in _spans(masked):
        part = (command or "")[lo:hi]
        part = part.strip()
        if part:
            out.append(part)
    return out


def _neutralise_redirect_amps(masked):
    """Blunt the `&` inside a redirect so the statement splitter cannot see a separator there.

    `entire graph query --repo . 2>&1` was being split into TWO statements -- `... 2>` and `1`
    -- because SPLIT treats a bare `&` as a separator. One of the commonest invocation shapes
    there is was therefore read as a compound command and refused attribution outright.
    Length-preserving, like every other mask here, so offsets stay valid.
    """
    out = list(masked)
    for i, ch in enumerate(out):
        if ch != "&":
            continue
        if (i > 0 and out[i - 1] == ">") or (i + 1 < len(out) and out[i + 1] == ">"):
            out[i] = "@"
    return "".join(out)


def _spans(masked):
    """Statement boundaries computed on the MASKED text, applied to the original."""
    masked = _neutralise_redirect_amps(masked)
    spans, start = [], 0
    for m in SPLIT.finditer(masked):
        spans.append((start, m.start())); start = m.end()
    spans.append((start, len(masked)))
    return spans


def argv_of(stage):
    try:
        return shlex.split(stage)
    except ValueError:
        return stage.split()


def graph_invocation(command):
    """(verb, argv) when a stage really invokes the graph, else None.

    Returns None for an event whose execution or output the transcript cannot settle. Peer
    review's guidance, and it is the right one: REJECT the ambiguous event rather than invent
    an execution model for it. A transcript records the command text and the combined result,
    never which stage produced which bytes or whether a guarded stage ran at all.
    """
    for stage in stages(command):
        argv = argv_of(stage)
        i = 0
        while i < len(argv) and ("=" in argv[i] and not argv[i].startswith("-")):
            i += 1  # leading VAR=value assignments
        # `env` and `env FOO=1` wrap the real command; the head was being read as `env` and
        # the invocation missed entirely.
        while i < len(argv) and os.path.basename(argv[i]) == "env":
            i += 1
            while i < len(argv) and ("=" in argv[i] and not argv[i].startswith("-")):
                i += 1
        if i >= len(argv):
            continue
        head = os.path.basename(argv[i])
        rest = argv[i + 1:]
        if head in ("entire", "rtk") and rest[:1] == ["graph"]:
            rest = rest[1:]
        elif head == "entire-graph":
            pass
        else:
            continue
        if rest and rest[0] in VERBS:
            return rest[0], rest
    return None


def output_is_attributable(command):
    """Can the recorded result be credited to the graph stage at all?

    It could not, and this was the most persistent defect in the classifier: the whole Bash
    result was handed to whichever stage was detected first. Two counterexamples from review,
    both of which scored as clean graph renders:

        entire graph query ... >/dev/null; printf '1. a/b.go:1 F\n2. c/d.go:2 G'

    -- the graph's output was DISCARDED and printf produced every byte that was scored. And
    any multi-stage pipeline at all, where the tail transforms what the graph emitted.

    So attribution now requires exactly one statement whose stdout goes nowhere else.
    """
    masked = _mask_shell(command or "")
    # CONDITIONAL EXECUTION. `false && entire graph query ...` never runs, and nothing in the
    # record says whether the guard passed. A first repair refused such commands outright,
    # which also threw away `cd /r && entire graph impact` -- a real invocation, in one of the
    # commonest shapes there is. The uncertainty is about WHETHER IT RAN and what produced the
    # bytes, so it belongs here, in attribution, and the event lands in the unknown tier
    # instead of being deleted or credited.
    if "&&" in masked or "||" in masked:
        return False
    if len([x for x in stages(command) if x.strip()]) != 1:
        return False
    return stdout_reaches_the_record(masked)


# An EXPLICIT, deliberately small redirect grammar. Everything it does not recognise is treated
# as discarding stdout, so an unfamiliar shape costs a case rather than inventing one.
#
#   >  >>  1>  1>>   stdout goes elsewhere -- the record did not come from this command
#   2>  2>>          stderr only; stdout still reaches the record
#   &>  >&  1>&      both streams away
#   n>  for any other n   unknown fd, refused rather than guessed
#
# The previous version was one regex, `(?<![0-9<>])>`, whose lookbehind was there to skip a file
# descriptor digit -- and skipped the one descriptor that matters. `1>/dev/null` and `1>>out`
# discard stdout and were both read as clean, so a discarded graph call scored as a render.
REDIRECT = re.compile(r"(?P<fd>\d*)(?P<op>>>|>&|>)")


def stdout_reaches_the_record(masked):
    """Could the bytes in the transcript have come from this command's stdout?

    EVERY redirect is inspected. The first version returned True the moment it saw a
    stderr-only redirect, so `2>&1 >/dev/null` -- stderr duplicated to the terminal, then
    stdout thrown away -- was accepted, and marker-shaped STDERR then scored as a graph render.
    Order matters in a shell and an early return cannot see it.
    """
    if "|" in masked or re.search(r"\btee\b", masked):
        return False
    if "&>" in masked:
        return False
    for m in REDIRECT.finditer(masked):
        fd, op = m.group("fd"), m.group("op")
        if op == ">&":
            if fd in ("", "1"):
                return False          # stdout duplicated somewhere else
            if fd != "2":
                return False          # an fd we do not model: refuse rather than guess
            continue                  # 2>&1 moves stderr; stdout is still in play -- keep going
        if fd in ("", "1"):
            return False              # stdout redirected away
        if fd != "2":
            return False
        # 2> / 2>> touch stderr only. Keep scanning: a later redirect may still take stdout.
    return True

def flag_value(argv, name):
    for i, a in enumerate(argv):
        if a == name and i + 1 < len(argv):
            return argv[i + 1]
        if a.startswith(name + "="):
            return a.split("=", 1)[1]
    return None


def recorded_source_identity(argv, body=""):
    """Does this recorded call carry the identity of the tree it ran against?

    TWICE WRONG BEFORE THIS. First it looked for --rev/--revision/--commit/--at, none of which
    exist -- the binary rejects each, so a command carrying one never ran. Then it was
    hardcoded False on the reasoning that no CLI flag binds a revision, and "exact replay is
    unreachable by construction" was reported as a finding.

    That was wrong too, and peer review caught it with output rather than argument: the JSON
    payload ALREADY EMITS commit and tree. Verified directly --
        commit db90c908f928565d...  tree fb0c6dfb62bbc9a0...
    So the identity was never in the argv, it was in the RESULT, and I had been auditing the
    wrong half of the record. Absence of a flag is not absence of provenance.

    Still NOT sufficient for full-execution replay on its own: the binary version, the option
    set and the working directory remain unqualified, and a text/agent-format call carries no
    envelope at all. So this reports the identity as PRESENT and the tier stays conservative
    until the rest is qualified -- a candidate, not a certification.
    """
    if not body:
        return False
    stripped = body.lstrip()
    if not stripped.startswith("{"):
        return False
    try:
        d = json.loads(stripped)
    except Exception:
        return False
    if not isinstance(d, dict):
        return False
    commit, tree = d.get("commit"), d.get("tree")
    # BOTH must be real object names. The first repair validated only `commit` and accepted
    # any truthy `tree`, so a fabricated `tree: "b"` qualified. Checking one half of a pair
    # and trusting the other is how the original always-false bug got replaced by a
    # false positive.
    return bool(HEX40.match(str(commit or "")) and HEX40.match(str(tree or "")))


def payload_has_structure(body):
    """Is this a graph payload we could re-render, or merely rank-SHAPED text?

    Peer review defeated the first version with `printf '1. a.go:1\n2. b.go:2'` and with
    `{"results":[{"rank":1}]}` -- both passed a check that only counted shapes. A payload we
    can re-render has to carry the fields a renderer consumes, so:
      text  >=2 ranked entries that each name a plausible source path AND a line number
      json  a results array whose first entry carries file_path and a line
    An explicitly truncated payload is refused outright: it is not the artifact the call
    produced, so re-rendering it compares against something that never existed.
    """
    if not body:
        return False
    low = body.lower()
    # Case-insensitive: the harness emits "[Output truncated]" capitalised, which walked
    # straight past the lowercase-only test.
    if "[truncated" in low or "(truncated" in low or "output truncated" in low:
        return False
    hits = [m for m in RANK.finditer(body)]
    good = 0
    for m in hits:
        line = body[m.start():body.find("\n", m.end()) if body.find("\n", m.end()) > 0 else len(body)]
        path = line.split(".", 1)[1].strip().split(":")[0] if "." in line else ""
        base = os.path.basename(path or "")
        # a real source path has a directory or an extension; `1. one` and `printf`-shaped
        # text have neither, and peer review passed both through the old check
        if ("/" in path and "." in base) or re.match(r"^[\w.-]+\.[A-Za-z]{1,5}$", base):
            good += 1
    # Two plausible path:line ranks are not enough: peer review's
    #     printf '1. a/b.go:1 F\n2. c/d.go:2 G'
    # satisfies that and was never produced by the graph. Real ranked output carries the
    # renderer's own marks -- a score, a completeness signal, a focus line, or the header the
    # command prints above the ranks. Checked against the authorized capture, where every
    # ranked line reads like
    #     1. internal/sem/provider.go:18911-18925 walkWorktreeFilesAfterGitFailure [complete] s=21.9 [focus:18911]
    # Only `query` emits ranked text at all; impact and neighbors produce no ranks, so this
    # tightening costs those verbs nothing.
    # SHAPE, NOT ATTRIBUTION. These marks say the text looks like something the renderer
    # produces; they do not say the renderer produced it, and `printf` can emit them just as
    # easily as it emitted bare ranks. Attribution is a separate and independent guard
    # (output_is_attributable), and a marker-bearing payload from a redirected or compound
    # command is still refused -- there is a fixture for exactly that below.
    marked = bool(re.search(r"\bs=\d", body) or "[complete]" in body or "[focus:" in body
                  or re.search(r"^(Coverage|Index|Completeness):", body, re.M))
    if good >= 2 and marked:
        return True
    stripped = body.lstrip()
    if stripped.startswith("{"):
        try:
            d = json.loads(stripped)
        except Exception:
            return False
        rs = d.get("results") if isinstance(d, dict) else None
        if not isinstance(rs, list) or not rs or not isinstance(rs[0], dict):
            return False
        r0 = rs[0]
        # file_path + start_line is a POINTER, not a payload. Re-rendering needs what the
        # renderer consumes; a two-field stub is indistinguishable from something hand-written
        # and was accepted as a re-renderable artifact.
        if not (r0.get("file_path") and r0.get("start_line") is not None):
            return False
        return any(r0.get(k) not in (None, "", [], {}) for k in
                   ("snippet", "body", "symbol_name", "end_line", "signals", "score"))
    return False


def tool_events(path):
    out = []
    try:
        fh = open(path, errors="ignore")
    except OSError:
        return out
    for line in fh:
        if '"tool_use"' not in line and '"tool_result"' not in line:
            continue
        try:
            d = json.loads(line)
        except Exception:
            continue
        if not isinstance(d, dict):
            continue                      # a top-level JSON list reached .get and crashed
        msg = d.get("message")
        if not isinstance(msg, dict):
            continue
        c = msg.get("content")
        if not isinstance(c, list):
            continue                      # malformed / string content: skip, never raise
        for b in c:
            if isinstance(b, dict) and b.get("type") in ("tool_use", "tool_result"):
                out.append(b)
    return out


def graph_answer_body(block):
    text = result_text(block)
    if not (isinstance(block, dict) and block.get("is_error")):
        return text
    first, _, rest = text.partition("\n")
    return rest if first.strip() in ("Exit code 2", "Exit code 3") else ""

def result_text(block):
    if not isinstance(block, dict):
        return ""
    con = block.get("content")
    if isinstance(con, str):
        return con
    if isinstance(con, list):
        # join with newline, not space: space-joined blocks merge adjacent rank lines into
        # one and the ranked-entry count silently halves
        return "\n".join(str(x.get("text", "")) for x in con if isinstance(x, dict))
    return ""


def qualify(root):
    tiers = collections.Counter()
    reasons = collections.Counter()
    # subagent transcripts live in nested dirs; v1's fixed glob depth missed them
    files = sorted(set(glob.glob(os.path.join(root, "**", "*.jsonl"), recursive=True)))
    seen_ids = set()
    for f in files:
        evs = tool_events(f)
        res = {b.get("tool_use_id"): b for b in evs if b.get("type") == "tool_result"}
        for b in evs:
            if b.get("type") != "tool_use" or b.get("name") != "Bash":
                continue
            uid = b.get("id")
            if uid in seen_ids:
                continue
            seen_ids.add(uid)
            binp = b.get("input")
            if not isinstance(binp, dict):
                continue                  # a string-valued Bash input reached .get and crashed
            cmdtext = str(binp.get("command", ""))
            inv = graph_invocation(cmdtext)
            if not inv:
                continue
            _, argv = inv
            rblock = res.get(uid, {})
            # An errored result is not an artifact: it records a failure, not a payload. A
            # lookup that exited 2 (no match) or 3 (ambiguous) printed its answer; the harness
            # marks it is_error only for the exit status, so its body is kept without that line.
            body = graph_answer_body(rblock)
            if not output_is_attributable(cmdtext):
                # The command ran, but the transcript cannot say which stage produced the
                # recorded bytes. Unknown is the honest tier; crediting the graph is how
                # printf-shaped text became a graph render.
                tiers["unattributable-output"] += 1
                reasons["result cannot be attributed to the graph stage"] += 1
                continue
            if recorded_source_identity(argv, body):
                # A CANDIDATE, not a certification, and the previous version promoted it
                # straight to the top tier while its own docstring said it must not.
                # Exact replay additionally needs the binary identity, the build, the working
                # directory, the full option set and the source's clean status.
                #
                # CAREFUL WITH THE NEXT SENTENCE. THIS PARSER does not establish those, so
                # full-execution is UNKNOWN here -- which is NOT the claim that a transcript
                # could never carry them. I made exactly that categorical mistake once already
                # ("exact replay is unreachable by construction"), and the peer bundle of raw
                # response plus receipt plus build metadata disproves the stronger version
                # again: a harness that records those bindings would qualify. The limit is
                # this classifier and the records it has been shown, not the medium.
                tiers["source-identity-candidate"] += 1
            elif payload_has_structure(body):
                tiers["frozen-render"] += 1
            else:
                tiers["neither"] += 1
                if not body:
                    reasons["no recorded result"] += 1
                elif not RANK.search(body):
                    reasons["result carries no ranked payload (transformed or non-ranking output)"] += 1
                else:
                    reasons["ranked payload too thin to re-render"] += 1
            if not recorded_source_identity(argv, body):
                reasons["no source revision bound to the tree"] += 1
            if not flag_value(argv, "--repo"):
                reasons["--repo absent (cwd-inherited; tree not recoverable)"] += 1
    return tiers, reasons, len(files)



# EVERY temp directory this suite makes, so the run can remove them. Without it each --test
# leaked its fixtures: a single sweep runs the suite dozens of times, the seal cases BUILD A GO
# BINARY into a fresh directory each pass, and by the end of one session 15,946 directories and
# 1.1 GB were sitting in TMPDIR. Nothing failed, which is why nobody noticed.
_TEMPDIRS = []


def _mkdtemp(prefix):
    import tempfile
    d = tempfile.mkdtemp(prefix=prefix)
    _TEMPDIRS.append(d)
    return d


def _cleanup_tempdirs():
    """Remove the tracked directories and report how many ACTUALLY went.

    The first version returned len(_TEMPDIRS) whether or not anything was removed, so a broken
    cleanup reported "removed 25" beside 25 survivors. A count of what was attempted, presented
    as a count of what was done, is the same defect this whole directory keeps turning up.
    """
    import shutil
    gone, stuck = 0, []
    for d in _TEMPDIRS:
        shutil.rmtree(d, ignore_errors=True)
        if os.path.exists(d):
            # A PATH THAT DID NOT GO STAYS TRACKED. Clearing the list unconditionally meant a
            # failed removal ERASED ITS OWN EVIDENCE: the body cleaned up, the survivor
            # remained on disk, the record of it was dropped, and the wrapper's survivor check
            # saw an empty list and reported success. A leak that deletes the proof of itself
            # is worse than one that does not, and it took forcing a real unremovable path
            # through the actual entrypoint to see it.
            stuck.append(d)
        else:
            gone += 1
    _TEMPDIRS[:] = stuck
    return gone


def _tmpjsonl(line):
    import tempfile
    d = _mkdtemp(prefix="rq-")
    p = os.path.join(d, "t.jsonl")
    with open(p, "w") as fh:
        fh.write('{"type":"x","tool_use":1,"tool_result":1}\n' + line + "\n")
    return p

def _tier_for_command(cmd, body):
    """Classify one real transcript event end to end.

    Peer review asked for CLASSIFICATION, not a helper returning a boolean: a predicate can be
    right while the tier it feeds is wrong, and that gap is where marker-shaped stderr became a
    graph render.
    """
    import tempfile
    d = _mkdtemp(prefix="rq-")
    with open(os.path.join(d, "t.jsonl"), "w") as fh:
        fh.write(json.dumps({"message": {"content": [
            {"type": "tool_use", "id": "u1", "name": "Bash", "input": {"command": cmd}}]}}) + "\n")
        fh.write(json.dumps({"message": {"content": [
            {"type": "tool_result", "tool_use_id": "u1", "content": [{"text": body}]}]}}) + "\n")
    tiers, _, _ = qualify(d)
    return next(iter(tiers), None)


def _tier_for_identity():
    """Classify one clean invocation whose response carries a real commit and tree."""
    import tempfile
    d = _mkdtemp(prefix="rq-")
    body = json.dumps({"commit": "a" * 40, "tree": "b" * 40, "results": []})
    with open(os.path.join(d, "t.jsonl"), "w") as fh:
        fh.write(json.dumps({"message": {"content": [
            {"type": "tool_use", "id": "u1", "name": "Bash",
             "input": {"command": "entire graph query --repo /r --query x"}}]}}) + "\n")
        fh.write(json.dumps({"message": {"content": [
            {"type": "tool_result", "tool_use_id": "u1",
             "content": [{"text": body}]}]}}) + "\n")
    tiers, _, _ = qualify(d)
    return next(iter(tiers), None)

def _qualify_str_input():
    """A Bash block whose `input` is a bare string reached .get and raised."""
    import tempfile
    d = _mkdtemp(prefix="rq-")
    with open(os.path.join(d, "t.jsonl"), "w") as fh:
        fh.write(json.dumps({"message": {"content": [
            {"type": "tool_use", "id": "u1", "name": "Bash", "input": "entire graph query --repo ."}]}}) + "\n")
    try:
        qualify(d); return True
    except Exception:
        return False

def _entrypoint_residue_guard(check):
    """Drive the REAL entrypoint into the residue state and check its exit, owning the fixture.

    A driver that reimplements `0 if tests() else 1` tests the driver; the defect lives between
    this module's return value and the actual __main__ line. And a bare exit 1 is what a crash,
    an import error or a syntax error also produce, so the exit code is read together with a
    completion sentinel.
    """
    import shutil as _sh, subprocess as _sp, sys as _sys, tempfile as _tf
    holder = _tf.mkdtemp(prefix=_FORCED_HOLDER_PREFIX)   # empty; the child creates inside it
    try:
        env = dict(os.environ, RQ_FORCE_RESIDUE="1", RQ_FORCE_RESIDUE_HOLDER=holder)
        env.pop("RQ_FORCE_RESIDUE_PATH", None)
        r = _sp.run([_sys.executable, os.path.abspath(__file__), "--test"],
                    capture_output=True, text=True, timeout=600, env=env)
        out = r.stdout + r.stderr
        check("forced residue: the real entrypoint exits non-zero", r.returncode, 1)
        check("forced residue: ...and the run completed rather than crashed",
              "owned temp path(s) behind" in out, True)
        check("forced residue: ...and the body itself still passed",
              "ALL PASS" in out or "FAILURES ABOVE" in out, True)
    finally:
        # The parent created it, so the parent removes it -- named exactly, never by scanning.
        os.chmod(holder, 0o700)
        _sh.rmtree(holder, ignore_errors=True)
    check("forced residue: the guard leaves no fixture behind", os.path.exists(holder), False)


_FORCED_HOLDER_PREFIX = "rq-guard-"


def _forced_holder_ok(holder):
    """Whether `holder` is a fresh, empty, parent-issued fixture holder this process may use.

    It must be a real directory (not a symlink), owned by this user, named with the guard's
    prefix, and empty. Anything else is refused, so an inherited environment variable cannot
    point this hook at a path someone else owns.
    """
    import stat as _st
    if not holder:
        return False
    try:
        info = os.lstat(holder)
    except OSError:
        return False
    return (_st.S_ISDIR(info.st_mode) and not _st.S_ISLNK(info.st_mode)
            and info.st_uid == os.getuid()
            and os.path.basename(holder.rstrip(os.sep)).startswith(_FORCED_HOLDER_PREFIX)
            and not os.listdir(holder))


def _force_residue_for_testing():
    """In the forced child only, leave one path it CREATED behind, and return that path.

    The first version created its fixture where the parent could not find it, so it leaked
    every run. The second ADOPTED any existing directory named by RQ_FORCE_RESIDUE_PATH into
    the tracker -- without even requiring RQ_FORCE_RESIDUE=1 -- so `--test` under an inherited
    environment would recursively delete a directory it had never made.

    Now nothing is adopted. The parent hands over an EMPTY holder it owns and will remove; the
    child checks it (see _forced_holder_ok), creates a fresh directory inside it, tracks only
    that, and seals the holder so cleanup cannot remove it. The only path this process can ever
    delete is one it just created.
    """
    if os.environ.get("RQ_FORCE_RESIDUE") != "1":
        return None
    holder = os.environ.get("RQ_FORCE_RESIDUE_HOLDER")
    if not _forced_holder_ok(holder):
        print("  ..    forced residue: holder refused (not a fresh parent-issued holder)")
        return None
    import tempfile as _tf
    stuck = _tf.mkdtemp(prefix="stuck-", dir=holder)
    _TEMPDIRS.append(stuck)
    os.chmod(holder, 0o500)                      # cleanup cannot unlink `stuck`
    return stuck


def _forced_hook_decoy_controls(check):
    """Paths the hook must refuse and leave untouched, each a disposable dir made here."""
    import shutil as _sh, tempfile as _tf
    base = _tf.mkdtemp(prefix="rq-decoys-")
    try:
        valid = _tf.mkdtemp(prefix=_FORCED_HOLDER_PREFIX, dir=base)
        wrong_name = _tf.mkdtemp(prefix="unrelated-", dir=base)
        full = _tf.mkdtemp(prefix=_FORCED_HOLDER_PREFIX, dir=base)
        with open(os.path.join(full, "keep.txt"), "w") as fh:
            fh.write("decoy")
        link = os.path.join(base, _FORCED_HOLDER_PREFIX + "link")
        os.symlink(valid, link)
        check("decoy: a fresh parent-issued holder is accepted", _forced_holder_ok(valid), True)
        for label, path in (("a wrong-name dir", wrong_name), ("a non-empty holder", full),
                            ("a symlink to a valid holder", link),
                            ("a missing path", os.path.join(base, "absent"))):
            check(f"decoy: {label} is refused", _forced_holder_ok(path), False)
        snapshot = {p: (os.lstat(p).st_mode, sorted(os.listdir(p)) if os.path.isdir(p) else None)
                    for p in (valid, wrong_name, full, link)}
        tracked = list(_TEMPDIRS)
        saved = {k: os.environ.get(k) for k in ("RQ_FORCE_RESIDUE", "RQ_FORCE_RESIDUE_HOLDER",
                                                "RQ_FORCE_RESIDUE_PATH")}
        try:
            for force, holder in ((None, valid), ("1", wrong_name), ("1", full), ("1", link)):
                os.environ.pop("RQ_FORCE_RESIDUE", None)
                if force:
                    os.environ["RQ_FORCE_RESIDUE"] = force
                os.environ["RQ_FORCE_RESIDUE_HOLDER"] = holder
                os.environ["RQ_FORCE_RESIDUE_PATH"] = holder   # the old adoption variable, ignored
                check(f"decoy: hook with FORCE={force} on {os.path.basename(holder)} creates nothing",
                      _force_residue_for_testing(), None)
        finally:
            for k, v in saved.items():
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v
        check("decoy: nothing was added to the tracker", _TEMPDIRS == tracked, True)
        after = {p: (os.lstat(p).st_mode, sorted(os.listdir(p)) if os.path.isdir(p) else None)
                 for p in (valid, wrong_name, full, link)}
        check("decoy: every decoy is untouched (mode and contents)", after == snapshot, True)
    finally:
        # A hook that misbehaves under test may have sealed a decoy; unseal before removing,
        # without following symlinks, so the controls cannot leak what they made.
        for root, dirs, _files in os.walk(base):
            for name in dirs:
                path = os.path.join(root, name)
                if not os.path.islink(path):
                    os.chmod(path, 0o700)
        _sh.rmtree(base, ignore_errors=True)
    check("decoy: controls leave no fixture behind", os.path.exists(base), False)


def _finish_tempdirs():
    """Remove everything allocated and return the OWNED paths that survived.

    Called from a `finally`, so a suite that raises -- an exception, a timeout, a SystemExit
    from a refusal under test -- still cleans up. Cleanup at the normal tail only meant the
    failure paths, which are the ones that allocate most and are hit most during a mutation
    sweep, leaked every time.
    """
    owned = list(_TEMPDIRS)
    _cleanup_tempdirs()
    return [d for d in owned if os.path.exists(d)]


def _tests_body():
    """Retained fixtures, including the two RED cases peer review supplied."""
    ok = True

    def check(name, got, want):
        nonlocal ok
        if got != want:
            ok = False
            print(f"  FAIL {name}: got {got!r} want {want!r}")
        else:
            print(f"  ok   {name}")

    check("echo is not an invocation", graph_invocation("echo 'graph search'"), None)
    check("rg mentioning graph is not one", graph_invocation("rg -n 'entire graph query' ."), None)
    check("exit 3 answer kept", graph_answer_body({"is_error": True, "content": "Exit code 3\n1. a.go:1 X s=1"}), "1. a.go:1 X s=1")
    check("exit 2 answer kept", graph_answer_body({"is_error": True, "content": "Exit code 2\nNo search results."}), "No search results.")
    check("exit 1 is a failure", graph_answer_body({"is_error": True, "content": "Exit code 1\n1. a.go:1 X s=1"}), "")
    check("real invocation", (graph_invocation("entire graph query --repo . --query x") or ("",))[0], "query")
    check("entire-graph binary", (graph_invocation("/tmp/entire-graph search --repo .") or ("",))[0], "search")
    check("after cd", (graph_invocation("cd /r && entire graph impact --symbol X") or ("",))[0], "impact")
    check("env prefix", (graph_invocation("FOO=1 entire graph def --repo .") or ("",))[0], "def")
    check("quoted repo path", flag_value(argv_of("entire graph query --repo '/a b/c' --query x"), "--repo"), "/a b/c")
    check("40hex in query is not a revision",
          recorded_source_identity(argv_of("entire graph query --query " + "a" * 40)), False)
    check("40hex in query text is not a revision",
          recorded_source_identity(argv_of("entire graph query --query " + "0" * 40)), False)
    # Superseded, and the correction is the finding: --rev/--revision/--commit/--at DO NOT
    # EXIST. The binary rejects each with "query does not accept --rev", so a command carrying
    # one never ran. No CLI flag binds a call to a revision, which makes full-execution replay
    # unreachable by construction rather than merely unobserved.
    check("phantom --rev does not count",
          recorded_source_identity(argv_of("entire graph query --rev " + "a" * 40)), False)
    # CORRECTED. This asserted that a one-character tree is an identity, which is precisely
    # the false positive found later: only `commit` was validated and any truthy `tree` passed.
    check("json commit+tree IS an identity",
          recorded_source_identity([], '{"commit":"'+"a"*40+'","tree":"'+"b"*40+'"}'), True)
    check("json without commit is not",
          recorded_source_identity([], '{"tree":"b"}'), False)
    check("--head alone is not an identity",
          recorded_source_identity(argv_of("entire graph query --head --repo .")), False)
    check("one rank line is not an artifact", payload_has_structure("1. a.go:1 foo s=1"), False)
    # CORRECTED. Two bare rank lines are rank-SHAPED; `printf '1. a/b.go:1 F\n2. c/d.go:2 G'`
    # produces exactly this and the graph did not. Real ranked output carries the renderer's
    # own marks, so the fixture now uses them and the bare form is a falsifier.
    check("two rank lines are", payload_has_structure(
        "1. a.go:1 foo [complete] s=21.9\n2. b.go:2 bar s=18.5"), True)
    check("rank-shaped printf output is not a graph payload",
          payload_has_structure("1. a/b.go:1 F\n2. c/d.go:2 G\n"), False)
    # Superseded: a results array whose entries carry no file_path/start_line is rank-SHAPED,
    # not re-renderable. The stricter `real json accepted` / `bare rank json refused` pair below
    # replaces this, and the two directly contradicted until this one was corrected.
    # CORRECTED. "real fields" meant file_path + start_line, a pointer rather than a payload;
    # the shape below is what the binary actually emits (see go-role-a0c-head-baseline.raw.json).
    check("json envelope with real fields is", payload_has_structure(
        '{"results":[{"rank":1,"file_path":"a.go","start_line":1,"end_line":4,'
        '"symbol_name":"F","snippet":"func F() {}"}]}'), True)
    check("empty json envelope is not", payload_has_structure('{"results":[]}'), False)
    # END-TO-END, because the first version's fixtures only ever called the small helpers and
    # never qualify/tool_events/result_text -- so a corpus-level regression could not fail it.
    import tempfile, json as _j
    with tempfile.TemporaryDirectory() as td:
        proj = os.path.join(td, "proj"); os.makedirs(proj)
        def rec(t, **kw):
            return _j.dumps({"message": {"content": [dict(type=t, **kw)]}})
        rows = [
            rec("tool_use", id="u1", name="Bash", input={"command": "echo 'graph query'"}),
            rec("tool_use", id="u2", name="Bash", input={"command": "entire graph query --repo ."}),
            rec("tool_result", tool_use_id="u2",
                content="1. a/b.go:10 Foo s=1\n2. c/d.go:20 Bar s=2\n"),
            rec("tool_use", id="u3", name="Bash", input={"command": "entire graph query --repo ."}),
            rec("tool_result", tool_use_id="u3", is_error=True, content="boom"),
            '{"message": {"content": "not-a-list"}}',
            "{ malformed",
        ]
        open(os.path.join(proj, "s.jsonl"), "w").write("\n".join(rows))
        tiers, _, nfiles = qualify(td)
        check("e2e: files discovered", nfiles, 1)
        check("e2e: echo excluded, 2 real calls", sum(tiers.values()), 2)
        check("e2e: frozen-render", tiers["frozen-render"], 1)
        check("e2e: errored result not frozen", tiers["neither"], 1)
        # RENAMED, not relaxed: "unreachable" was the categorical claim that turned out to be
        # false. The parser simply does not assess this tier, which is a different statement.
        check("e2e: full-execution never assessed", tiers["full-execution"], 0)
        check("e2e: identity lands in the candidate tier instead",
              _tier_for_identity(), "source-identity-candidate")
        # Corrected, not extended: this asserted a SPACE join, which merges adjacent rank
        # lines into one and silently halves the ranked-entry count that frozen-render
        # depends on. The fixture was pinning the defect.
        check("result_text on list content",
              result_text({"content": [{"text": "x"}, {"text": "y"}]}), "x\ny")
    check("printf ranks refused", payload_has_structure("1. one\n2. two"), False)
    check("shell comment is not an invocation",
          graph_invocation("# entire graph query --repo ."), None)
    check("escaped separator makes no statement",
          graph_invocation("echo a\\; entire graph query --repo ."), None)
    check("malformed block does not crash", result_text("not-a-dict"), "")
    check("list content joins on newline",
          result_text({"content": [{"text": "1. a/b.go:1 F"}, {"text": "2. c/d.go:2 G"}]}).count("\n"), 1)
    check("bare words are not source paths", payload_has_structure("1. alpha\n2. beta"), False)
    check("truncated payload refused",
          payload_has_structure("1. a/b.go:1 F\n2. c/d.go:2 G\n[truncated]"), False)
    check("bare rank json refused", payload_has_structure('{"results":[{"rank":1}]}'), False)
    # CORRECTED, not relaxed. This fixture used to assert that
    #   {"results":[{"rank":1,"file_path":"a.go","start_line":3}]}
    # is a "real" payload. It is a POINTER -- three fields, indistinguishable from something
    # typed by hand -- and calling it real is what let thin JSON qualify as a re-renderable
    # artifact. The authorized capture go-role-a0c-head-baseline.raw.json shows what the
    # binary actually emits per result: 18 fields including snippet, symbol_name, end_line,
    # score and signals. The fixture now uses that shape, and the thin one is a falsifier.
    check("real json accepted", payload_has_structure(
        '{"results":[{"rank":1,"file_path":"a.go","start_line":3,"end_line":9,'
        '"symbol_name":"F","snippet":"func F() {}","score":21.9,"signals":["complete-symbol"]}]}'), True)
    check("a file_path+start_line pointer is not a payload",
          payload_has_structure('{"results":[{"rank":1,"file_path":"a.go","start_line":3}]}'), False)
    # CONFOUNDED BEFORE THIS. The payload carried no graph markers either, so it was refused
    # for the wrong reason and the mutation sweep showed the truncation guard was unheld:
    # reverting to a case-sensitive match left the suite green. The payload now carries
    # markers, so truncation is the ONLY thing that can reject it.
    check("capitalised truncation is refused", payload_has_structure(
        "1. a/b.go:1 F [complete] s=21.9\n2. c/d.go:2 G s=18.5\n[Output truncated]"), False)
    check("the same payload without the truncation marker is accepted", payload_has_structure(
        "1. a/b.go:1 F [complete] s=21.9\n2. c/d.go:2 G s=18.5\n"), True)
    # `false && ...` NAMES an invocation -- the text is right there -- but whether the shell
    # reached it is unknowable from a transcript. So it is detected and then refused
    # attribution, rather than being counted as a clean render or silently dropped.
    check("false && still names an invocation",
          (graph_invocation("false && entire graph query --repo /synthetic") or ("",))[0], "query")
    check("false && is not attributable",
          output_is_attributable("false && entire graph query --repo /synthetic"), False)
    check("cd && graph is a real invocation",
          (graph_invocation("cd /r && entire graph impact --symbol X") or ("",))[0], "impact")
    check("env wrapper still names an invocation",
          (graph_invocation("env FOO=1 entire graph query --repo .") or (None,))[0], "query")
    check("a comment line does not hide the next command",
          (graph_invocation("# note\nentire graph query --repo .") or (None,))[0], "query")
    check("redirected graph output is not attributable",
          output_is_attributable("entire graph query --repo . >/dev/null; printf '1. a/b.go:1 F'"), False)
    check("a lone invocation is attributable",
          output_is_attributable("entire graph query --repo ."), True)
    check("a piped invocation is not", output_is_attributable("entire graph query --repo . | head"), False)
    # THE EXPLICIT REDIRECT GRAMMAR. `1>` and `1>>` discard stdout exactly as a bare `>` does,
    # and the old lookbehind skipped them because it was written to skip a file-descriptor
    # digit -- so it skipped the only descriptor that mattered.
    for cmd, want in (
        ("entire graph query --repo . >/dev/null", False),
        ("entire graph query --repo . >>log", False),
        ("entire graph query --repo . 1>/dev/null", False),
        ("entire graph query --repo . 1>>out.txt", False),
        ("entire graph query --repo . 1>&2", False),
        ("entire graph query --repo . &>/dev/null", False),
        ("entire graph query --repo . 9>/dev/null", False),   # unmodelled fd: refuse
        ("entire graph query --repo . 2>/dev/null", True),    # stderr only
        ("entire graph query --repo . 2>&1", True),
        # ORDER MATTERS, and an early return cannot see it. Both of these end with stdout
        # discarded; the first was accepted because the stderr redirect came first.
        ("entire graph query --repo . 2>&1 >/dev/null", False),
        ("entire graph query --repo . >/dev/null 2>&1", False),
        ("entire graph query --repo . 2>>err.log 1>/dev/null", False),
        ("entire graph query --repo . 2>>err.log", True),
    ):
        check("redirect grammar: " + cmd.split("--repo . ")[1], output_is_attributable(cmd), want)
    check("a one-character tree is not an identity",
          recorded_source_identity([], '{"commit":"' + "a"*40 + '","tree":"b"}'), False)
    check("two real object names are",
          recorded_source_identity([], '{"commit":"' + "a"*40 + '","tree":"' + "b"*40 + '"}'), True)
    # THE TIER ITSELF, which nothing asserted: the sweep showed that promoting identity
    # straight back to full-execution left the suite green -- the exact defect peer review
    # found, with no test standing against its return.
    check("identity is a candidate, never a certification", _tier_for_identity(),
          "source-identity-candidate")
    # Markers must not buy attribution: a printf that MIMICS the renderer, in the same
    # redirected compound command, is still refused.
    check("marker-shaped printf in a compound command is still unattributable",
          output_is_attributable(
              "entire graph query --repo /r >/dev/null; printf '1. a/b.go:1 F [complete] s=21.9'"),
          False)
    # END-TO-END CLASSIFICATION for both redirect orders. A marker-shaped payload is the hard
    # case: it looks exactly like a graph render, so only attribution can reject it.
    marked = "1. a/b.go:1 F [complete] s=21.9\n2. c/d.go:2 G s=18.5\n"
    check("stdout discarded after a stderr dup is not a render",
          _tier_for_command("entire graph query --repo /r --query x 2>&1 >/dev/null", marked),
          "unattributable-output")
    check("stdout discarded before a stderr dup is not a render",
          _tier_for_command("entire graph query --repo /r --query x >/dev/null 2>&1", marked),
          "unattributable-output")
    check("a plain invocation with stderr merged IS a render",
          _tier_for_command("entire graph query --repo /r --query x 2>&1", marked),
          "frozen-render")
    check("a top-level JSON list does not crash", tool_events(_tmpjsonl("[1,2,3]")), [])
    check("a string Bash input does not crash", _qualify_str_input(), True)
    _removed = _cleanup_tempdirs()
    if os.environ.get("RQ_FORCE_RESIDUE") == "1":
        print("  ..    entrypoint guard skipped in the forced child (it is the subject)")
    else:
        _forced_hook_decoy_controls(check)
        _entrypoint_residue_guard(check)



    print("  ALL PASS" if ok else "  FAILURES ABOVE")
    return ok


def tests():
    """Run the suite, and REMOVE WHAT IT ALLOCATED whether or not it finishes.

    Residual owned paths fail a normal return; an in-flight exception is preserved and simply
    reported alongside, because losing the real error to a cleanup complaint would be worse
    than the leak.
    """
    # THIS SUITE RETURNS TRUTHY ON SUCCESS -- its caller is `sys.exit(0 if tests() else 1)`.
    # The wrapper first returned 1 on residue, which is TRUTHY, so a detected leak would have
    # exited 0 and passed. A cleanup guard that reports the leak and then reports success is
    # worse than no guard: it prints a FAIL line and still goes green.
    _force_residue_for_testing()
    raised = None
    try:
        ok = _tests_body()
    except BaseException as exc:
        raised, ok = exc, False
    survivors = _finish_tempdirs()
    if survivors:
        print(f"  FAIL the suite left {len(survivors)} owned temp path(s) behind: "
              f"{survivors[0]}")
        ok = False
    if raised is not None:
        raise raised
    return ok


if __name__ == "__main__":
    if len(sys.argv) > 1 and sys.argv[1] == "--test":
        sys.exit(0 if tests() else 1)
    root = sys.argv[1] if len(sys.argv) > 1 else os.path.expanduser("~/.claude/projects")
    tiers, reasons, nfiles = qualify(root)
    total = sum(tiers.values())
    print(f"corpus root : {root}")
    print(f"transcripts : {nfiles} (recursive; subagents included)")
    print(f"locate calls: {total}\n")
    # EVERY TIER THE CLASSIFIER CAN ASSIGN, and the denominator they are shares of.
    # The old loop printed a fixed three, so `source-identity-candidate` and
    # `unattributable-output` -- the two tiers added precisely because the earlier ones were
    # wrong -- were computed and then never shown, and the percentages were shares of a
    # denominator that silently excluded them.
    print("TIERS (never summed; percentages are of the locate-call total above):")
    for k in ("source-identity-candidate", "frozen-render", "unattributable-output", "neither"):
        print(f"  {k:26s} {tiers[k]:6d}  {100*tiers[k]/max(total,1):5.1f}%")
    for k in sorted(set(tiers) - {"source-identity-candidate", "frozen-render",
                                  "unattributable-output", "neither"}):
        print(f"  {k:26s} {tiers[k]:6d}  {100*tiers[k]/max(total,1):5.1f}%   (unexpected tier)")
    # NOT ZERO. Printing `full-execution 0` reads as a measured absence, and it is not one:
    # this parser cannot establish the binary, build, working directory, option set or clean
    # status a full replay needs, so the honest value is that it was never assessed.
    print(f"  {'full-execution':26s} {'UNKNOWN':>6s}         not assessed by this parser; "
          f"see source-identity-candidate")
    print("\nWHY (counts overlap; diagnostic only):")
    for k, v in reasons.most_common():
        print(f"  {v:6d}  {k}")
    me = os.path.abspath(__file__)
    print(f"\nparser sha256 {hashlib.sha256(open(me,'rb').read()).hexdigest()}")
