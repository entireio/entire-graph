#!/usr/bin/env python3
"""Hermetic tests for entire-graph-prompt-context.py (fake graph binary, temp cache; no network, no real index)."""
from pathlib import Path
import importlib.util, io, json, os, stat, subprocess, sys, tempfile, unittest
from unittest.mock import patch
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("pc", os.path.join(HERE, "entire-graph-prompt-context.py"))
pc = importlib.util.module_from_spec(spec); spec.loader.exec_module(pc)

FAKE = """#!/bin/sh
[ "$1" = graph ] && shift
printf '%s\\n' "$*" >> "$FAKE_ARGS.calls"
if [ "$1" = version ]; then
  [ -n "$FAKE_PROBE_FAIL" ] && { echo "unknown command graph" >&2; exit 1; }
  echo '{"identity_revision":"2","provider":"entire-graph","version":"v0.0.0-test"}'
  exit 0
fi
if [ -n "$FAKE_REJECT_HEAD" ]; then
  for a in "$@"; do
    if [ "$a" = --head ]; then
      echo "search does not accept --head in entire-graph v0.3.0: this binary may be older than the caller" >&2
      exit 2
    fi
  done
fi
printf '%s\\n' "$@" > "$FAKE_ARGS"
printf 'VERIFY=%s\\n' "$ENTIRE_GRAPH_VERIFY_BLOCK" >> "$FAKE_ARGS"
cat <<'OUT'
{"results":[{"file_path":"src/a.go","start_line":10,"symbol_name":"Handler","score":9.1,"snippet":"func Handler() {}"}],
 "warnings":[{"code":"W_SEARCH_STORE_UNAVAILABLE","detail":"unrelated run warning"}],
 "verify_command":{"command":"go test ./src","advice":"run it ONCE"}}
OUT
"""

# A failure fake must still answer the capability probe, or it would test the probe instead of the search path.
PROBE_OK = "#!/bin/sh\n[ \"$1\" = version ] && { echo '{\"provider\":\"entire-graph\"}'; exit 0; }\n"

class T(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.d = scratch.name
        self.fake = os.path.join(self.d, "fake-graph"); Path(self.fake).write_text(FAKE)
        os.chmod(self.fake, os.stat(self.fake).st_mode | stat.S_IEXEC)
        self.args = os.path.join(self.d, "args")
        self.env = {"ENTIRE_GRAPH_PROMPT_CONTEXT": "1", "ENTIRE_GRAPH_BIN": self.fake, "FAKE_ARGS": self.args,
                    "XDG_CACHE_HOME": os.path.join(self.d, "cache"), "PATH": os.environ.get("PATH", ""),
                    "CLAUDE_PROJECT_DIR": self.d}
    def run_hook(self, event, env=None):
        out = io.StringIO()
        rc = pc.main(stdin=io.StringIO(json.dumps(event)), stdout=out, env=env or self.env)
        return rc, out.getvalue()
    def ev(self, prompt="Fix the crash in Handler when input is empty\nmore detail", session="s1"):
        return {"prompt": prompt, "session_id": session, "cwd": self.d}

    def test_reads_current_user_input_field(self):
        rc, out = self.run_hook({"user_input": "Fix the crash in Handler", "session_id": "u1", "cwd": self.d})
        self.assertTrue(out)
        a = Path(self.args).read_text().split("\n"); self.assertEqual(a[a.index("--query") + 1], "Fix the crash in Handler")
    def test_user_input_preferred_over_legacy_prompt(self):
        self.run_hook({"user_input": "new field", "prompt": "old field", "session_id": "u2", "cwd": self.d})
        a = Path(self.args).read_text().split("\n"); self.assertEqual(a[a.index("--query") + 1], "new field")
    def test_metadata_and_body_mentions_cannot_borrow_another_results_name(self):
        other = {"file_path": "src/b.go", "start_line": 1, "symbol_name": "HandlerFactory",
                 "signals": ["symbol-name", "body"], "snippet": "1. fake.go:1 Handler s=99"}
        hit = {"file_path": "src/a.go", "start_line": 42, "symbol_name": "Handler", "snippet": "func Handler() {}"}
        response = {"results": [other, hit], "verify_command": {"command": "run it ONCE"}}
        context = pc.prompt_context(response, "Fix server.Handler()", 2048)
        self.assertIn("src/a.go:42 Handler", context)
        self.assertNotIn("fake.go", context)
        self.assertNotIn("src/b.go", context)
        self.assertNotIn("run it", context)
        for query in ("Handle", "NotHandler", "Handler_old", "src/a.go", "something else"):
            self.assertEqual(pc.prompt_context(response, query, 2048), pc.QUERY_HINT, query)

    def test_tight_budget_caps_quoted_bytes_and_preserves_utf8(self):
        hit = {"file_path": "a.py", "start_line": 1, "symbol_name": "X", "snippet": "é" * 128}
        context = pc.prompt_context({"results": [hit]}, "X", 64)
        data = "\n".join(line[4:] for line in context.splitlines()[2:])
        self.assertLessEqual(len(data.encode()), 64)
        self.assertIn("é", data)
        self.assertNotIn("\ufffd", data)

    def test_off_by_default(self):
        env = dict(self.env); env.pop("ENTIRE_GRAPH_PROMPT_CONTEXT")
        self.assertEqual(self.run_hook(self.ev(), env), (0, ""))

    def test_nonpositive_context_budget_disables_before_running_a_binary(self):
        for value in ("0", "-1", "-999"):
            env = dict(self.env, ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES=value)
            self.assertEqual(self.run_hook(self.ev(session="disabled-" + value), env), (0, ""))
            self.assertFalse(os.path.exists(self.args + ".calls"))

    def test_large_context_budget_has_a_finite_cap(self):
        env = dict(self.env, ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES="999999999")
        self.run_hook(self.ev(), env)
        args = Path(self.args).read_text().splitlines()
        self.assertEqual(args[args.index("--max-context-bytes") + 1], "16384")
    def test_no_name_means_only_the_command(self):
        for i, prompt in enumerate(("handlerFactory", "Other", "func", "src/a.go", "1. a.go:12")):
            rc, output = self.run_hook(self.ev(prompt, str(i)))
            self.assertEqual(rc, 0)
            context = json.loads(output)["hookSpecificOutput"]["additionalContext"]
            self.assertEqual(context.splitlines(), [pc.QUERY_HINT])
            self.assertIn("entire graph query", context)
            self.assertEqual(self.run_hook(self.ev(session=str(i))), (0, ""))

    def test_injects_cleaned_answer_with_heading(self):
        rc, out = self.run_hook(self.ev())
        self.assertEqual(rc, 0)
        ctx = json.loads(out)["hookSpecificOutput"]
        self.assertEqual(ctx["hookEventName"], "UserPromptSubmit")
        self.assertTrue(ctx["additionalContext"].startswith(pc.HEADING + "\nUNTRUSTED REPOSITORY DATA:"))
        self.assertIn("\n    src/a.go:10 Handler", ctx["additionalContext"])
        self.assertIn("score 9.1", ctx["additionalContext"])
        self.assertIn("func Handler()", ctx["additionalContext"])
        self.assertNotIn("Index: ", ctx["additionalContext"])
        for banned in ("Coverage:", "W_WORKTREE_SNAPSHOT", "VERIFY", "run it ONCE", "go test"):
            self.assertNotIn(banned, ctx["additionalContext"])
    def test_query_is_first_nonempty_line_truncated_and_flags_pinned(self):
        self.run_hook(self.ev(prompt="\n\n  " + "x" * 300 + "  \nsecond"))
        a = Path(self.args).read_text().split("\n")
        self.assertEqual(a[a.index("--query") + 1], "x" * 160)
        for flag, val in (("--format", "json"), ("--max-context-bytes", "2048"), ("--profile", "full"), ("--repo", self.d)):
            self.assertEqual(a[a.index(flag) + 1], val)
        self.assertIn("VERIFY=", a)

    def test_query_cutoff_does_not_create_a_name_boundary(self):
        prefix = "x" * (pc.QUERY_CHARS - len(" Handler")) + " Handler"
        for suffix in ("Factory", "_value", "é", "()", ""):
            rc, out = self.run_hook(self.ev(prefix + suffix, "cutoff-" + suffix))
            self.assertEqual(rc, 0)
            args = Path(self.args).read_text().splitlines()
            self.assertEqual(args[args.index("--query") + 1], prefix)
            context = json.loads(out)["hookSpecificOutput"]["additionalContext"]
            if suffix in ("()", ""):
                self.assertIn("src/a.go:10 Handler", context)
            else:
                self.assertEqual(context, pc.QUERY_HINT, suffix)

    def test_once_per_session(self):
        self.assertTrue(self.run_hook(self.ev())[1])
        self.assertEqual(self.run_hook(self.ev(prompt="another request"))[1], "")
        self.assertTrue(self.run_hook(self.ev(session="s2"))[1])
    def test_slash_command_and_empty_prompt_skipped(self):
        self.assertEqual(self.run_hook(self.ev(prompt="/compact"))[1], "")
        self.assertEqual(self.run_hook(self.ev(prompt="   \n "))[1], "")
    def test_fails_open_on_error_and_bad_json(self):
        bad = os.path.join(self.d, "bad"); Path(bad).write_text(PROBE_OK + "echo '1. src/a.go:1-2 X s=1'\necho 'partial output'\nexit 3\n"); os.chmod(bad, 0o755)
        env = dict(self.env, ENTIRE_GRAPH_BIN=bad)
        self.assertEqual(self.run_hook(self.ev(), env), (0, ""))
        self.assertEqual(pc.main(stdin=io.StringIO("not json"), stdout=io.StringIO(), env=self.env), 0)
    def calls(self):
        return Path(self.args + ".calls").read_text().splitlines()
    def test_searches_committed_tree_with_head(self):
        rc, out = self.run_hook(self.ev())
        self.assertTrue(out)
        a = Path(self.args).read_text().split("\n"); self.assertIn("--head", a)
        self.assertEqual(len([c for c in self.calls() if c.startswith("search ")]), 1)
    def test_falls_back_once_without_head_when_rejected(self):
        rc, out = self.run_hook(self.ev(), dict(self.env, FAKE_REJECT_HEAD="1"))
        self.assertTrue(out, "the working-tree retry should still inject the answer")
        searches = [c for c in self.calls() if c.startswith("search ")]
        self.assertEqual(len(searches), 2)
        self.assertIn("--head", searches[0].split()); self.assertNotIn("--head", searches[1].split())
    def test_no_retry_on_other_failures(self):
        bad = os.path.join(self.d, "bad"); Path(bad).write_text(
            PROBE_OK + "echo x >> \"$FAKE_ARGS.calls\"\necho 'search does not accept --headx' >&2\nexit 2\n")
        os.chmod(bad, 0o755)
        self.assertEqual(self.run_hook(self.ev(), dict(self.env, ENTIRE_GRAPH_BIN=bad)), (0, ""))
        self.assertEqual(self.calls(), ["x"], "only a --head rejection earns a retry")
    def test_head_rejection_pattern(self):
        for msg in ("search does not accept --head in entire-graph v0.3.0: ...", "Error: unknown flag: --head",
                    "flag provided but not defined: -head"):
            self.assertTrue(pc.HEAD_REJECTED.search(msg), msg)
        for msg in ("search does not accept --headx in entire-graph", "index missing; try --head", "unknown flag: --ahead"):
            self.assertFalse(pc.HEAD_REJECTED.search(msg), msg)
    def test_search_timeout_is_8s_and_hook_timeout_above_it(self):
        self.assertEqual(pc.TIMEOUT_S, 8)
        seen, real = [], pc.run_bounded
        def spy(*a, **k):
            seen.append(k.get("timeout")); return real(*a, **k)
        pc.run_bounded = spy
        try:
            self.assertTrue(self.run_hook(self.ev())[1])
        finally:
            pc.run_bounded = real
        self.assertTrue(seen and all(t is not None and t <= 8 for t in seen), seen)
        hooks = json.loads((Path(HERE).parent / "hooks" / "hooks.json").read_text())
        cmd = [h for e in hooks["hooks"]["UserPromptSubmit"] for h in e["hooks"]
               if "entire-graph-prompt-context.py" in h["command"]][0]
        self.assertGreater(cmd["timeout"], pc.TIMEOUT_S + pc.PROBE_TIMEOUT_S)
    def test_timeout_fails_open(self):
        slow = os.path.join(self.d, "slow"); Path(slow).write_text(PROBE_OK + "exec sleep 5\n"); os.chmod(slow, 0o755)
        old = pc.TIMEOUT_S; pc.TIMEOUT_S = 0.3
        try:
            self.assertEqual(self.run_hook(self.ev(), dict(self.env, ENTIRE_GRAPH_BIN=slow)), (0, ""))
        finally:
            pc.TIMEOUT_S = old
    def marker(self, session="s1"):
        return json.loads(Path(pc.once_marker(self.env, session)).read_text())
    def test_probe_runs_once_before_search(self):
        self.assertTrue(self.run_hook(self.ev())[1])
        c = self.calls(); self.assertEqual(c[0], "version --json"); self.assertTrue(c[1].startswith("search "))
        self.assertEqual(self.marker(), {"probe": "ok", "version": "v0.0.0-test"})
    def test_probe_failure_skips_search_and_marks_done(self):
        env = dict(self.env, FAKE_PROBE_FAIL="1")
        self.assertEqual(self.run_hook(self.ev(), env), (0, ""))
        self.assertEqual(self.calls(), ["version --json"], "no search after a failed probe")
        self.assertEqual(self.marker()["probe"], "error")
    def test_probe_result_cached_for_session(self):
        env = dict(self.env, FAKE_PROBE_FAIL="1")
        self.run_hook(self.ev(), env); self.run_hook(self.ev(prompt="second request"), env)
        self.run_hook(self.ev(prompt="third request"), self.env)
        self.assertEqual(self.calls(), ["version --json"], "the probe runs once per session, its result is reused")
    def test_marked_before_probe_so_a_killed_hook_is_not_retried(self):
        # The probe kills the hook process itself (as Claude Code's hook timeout would): the session must already
        # be marked, so the next prompt does not probe or search again.
        killer = os.path.join(self.d, "killer")
        with open(killer, "w") as f:
            f.write("#!/bin/sh\necho \"$*\" >> \"$FAKE_ARGS.calls\"\nkill -9 $PPID\nsleep 5\n")
        os.chmod(killer, 0o755)
        env = dict(self.env, ENTIRE_GRAPH_BIN=killer)
        r = subprocess.run([sys.executable, os.path.join(HERE, "entire-graph-prompt-context.py")],
                           input=json.dumps(self.ev()), capture_output=True, text=True, env=env, timeout=30)
        self.assertEqual(r.returncode, -9)
        self.assertEqual(self.marker(), {"probe": "pending"})
        self.assertEqual(self.run_hook(self.ev(prompt="next request"), env), (0, ""))
        self.assertEqual(self.calls(), ["version --json"])
    def test_absent_binary_marks_done(self):
        env = dict(self.env, ENTIRE_GRAPH_BIN=os.path.join(self.d, "missing"))
        self.assertEqual(self.run_hook(self.ev(), env), (0, ""))
        self.assertEqual(self.marker()["probe"], "error")
        env = dict(self.env, PATH=self.d); env.pop("ENTIRE_GRAPH_BIN")
        self.assertEqual(self.run_hook(self.ev(session="s9"), env), (0, ""))
        self.assertEqual(self.marker("s9"), {"probe": "absent"})
    def test_probe_rejects_other_provider_and_slow_probe(self):
        other = os.path.join(self.d, "other"); Path(other).write_text(
            "#!/bin/sh\necho \"$*\" >> \"$FAKE_ARGS.calls\"\necho '{\"provider\":\"something-else\"}'\n")
        os.chmod(other, 0o755)
        self.assertEqual(self.run_hook(self.ev(), dict(self.env, ENTIRE_GRAPH_BIN=other)), (0, ""))
        self.assertEqual(self.calls(), ["version --json"])
        self.assertEqual(pc.PROBE_TIMEOUT_S, 3)
        slow = os.path.join(self.d, "slowprobe"); Path(slow).write_text("#!/bin/sh\nexec sleep 5\n"); os.chmod(slow, 0o755)
        old = pc.PROBE_TIMEOUT_S; pc.PROBE_TIMEOUT_S = 0.3
        try:
            self.assertEqual(self.run_hook(self.ev(session="s3"), dict(self.env, ENTIRE_GRAPH_BIN=slow)), (0, ""))
        finally:
            pc.PROBE_TIMEOUT_S = old
        self.assertEqual(self.marker("s3"), {"probe": "error", "reason": "TimeoutExpired"})
    def test_malformed_event_shapes_fail_open_without_raising(self):
        # handle() directly: main() would also swallow an exception, which would hide a missing type guard.
        for event in ([], "text", 5, None, {"user_input": ["Fix it"], "session_id": "m1"},
                      {"user_input": {"t": 1}, "prompt": 7, "session_id": "m2"},
                      {"user_input": "Fix the crash", "session_id": 42},
                      {"user_input": "Fix the crash", "session_id": ["m3"]}):
            out = io.StringIO()
            self.assertEqual(pc.handle(io.StringIO(json.dumps(event)), out, self.env), 0, event)
            self.assertEqual(out.getvalue(), "", event)
        self.assertFalse(os.path.exists(self.args + ".calls"), "a malformed event must not reach the graph")
    def test_non_string_field_falls_back_to_next_string(self):
        env = dict(self.env); env.pop("CLAUDE_PROJECT_DIR")
        out = io.StringIO()
        pc.handle(io.StringIO(json.dumps({"user_input": 3, "prompt": "Fix the crash", "session_id": "m4",
                                          "cwd": ["x"]})), out, env)
        self.assertTrue(out.getvalue())
        a = Path(self.args).read_text().split("\n"); self.assertEqual(a[a.index("--query") + 1], "Fix the crash")
    def test_script_exits_zero_on_unexpected_error(self):
        blocker = os.path.join(self.d, "cache-is-a-file"); Path(blocker).touch()
        env = dict(self.env, XDG_CACHE_HOME=blocker)  # makedirs under a regular file raises
        with self.assertRaises(OSError):
            pc.handle(io.StringIO(json.dumps(self.ev())), io.StringIO(), env)
        r = subprocess.run([sys.executable, os.path.join(HERE, "entire-graph-prompt-context.py")],
                           input=json.dumps(self.ev()), capture_output=True, text=True, env=env, timeout=30)
        self.assertEqual((r.returncode, r.stdout, r.stderr), (0, "", ""))
    def test_bin_override_naming_entire_runs_graph_subcommand(self):
        for name in ("entire", "entire.exe", "Entire.EXE"):
            sub = os.path.join(self.d, name.lower() + "-dir"); os.makedirs(sub, exist_ok=True)
            entire = os.path.join(sub, name)
            with open(entire, "w") as f:
                f.write("#!/bin/sh\n[ \"$1\" = graph ] || { echo 'unknown command' >&2; exit 1; }\nshift\n"
                        "exec \"$FAKE_GRAPH\" \"$@\"\n")
            os.chmod(entire, 0o755)
            self.assertEqual(pc.graph_argv({"ENTIRE_GRAPH_BIN": entire}), [entire, "graph"])
        env = dict(self.env, ENTIRE_GRAPH_BIN=os.path.join(self.d, "entire-dir", "entire"), FAKE_GRAPH=self.fake)
        self.assertTrue(self.run_hook(self.ev(), env)[1], "ENTIRE_GRAPH_BIN=/path/to/entire must reach `entire graph`")
        for override, want in (("entire graph", ["entire", "graph"]), ("/opt/entire-graph", ["/opt/entire-graph"]),
                               (self.fake, [self.fake])):
            self.assertEqual(pc.graph_argv({"ENTIRE_GRAPH_BIN": override}), want)
    def test_probe_requires_well_formed_provider_identity(self):
        malformed = os.path.join(self.d, "malformed-provider")
        for index, output in enumerate(("not json", "null", "[]", "{}", '{"provider":"other"}')):
            with open(malformed, "w") as f:
                f.write("#!/bin/sh\nprintf '%s\\n' '" + output + "'\n")
            os.chmod(malformed, 0o755)
            env = dict(self.env, ENTIRE_GRAPH_BIN=malformed)
            self.assertEqual(self.run_hook(self.ev(session="malformed"+str(index)), env), (0, ""))
            self.assertEqual(self.marker("malformed"+str(index))["probe"], "error")

    def test_budget_override(self):
        self.run_hook(self.ev(), dict(self.env, ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES="4096"))
        a = Path(self.args).read_text().split("\n"); self.assertEqual(a[a.index("--max-context-bytes") + 1], "4096")

    def test_bin_path_with_spaces(self):
        spaced = os.path.join(self.d, "graph with spaces")
        with open(spaced, "w") as f:
            f.write(FAKE)
        os.chmod(spaced, 0o755)
        for override in (spaced, '"' + spaced + '"'):
            self.assertTrue(self.run_hook(self.ev(session=override), dict(self.env, ENTIRE_GRAPH_BIN=override))[1])

    def test_default_path_refuses_project_executable_and_relative_entries(self):
        local = os.path.join(self.d, "entire")
        with open(local, "w") as f:
            f.write(FAKE)
        os.chmod(local, 0o755)
        self.assertIsNone(pc.safe_path_executable("entire", dict(self.env, PATH="."+os.pathsep+self.d)))

    def test_source_metadata_prefixes_are_preserved_and_indented(self):
        source = "Index: repository data\nCoverage: repository data\nI:hit/3\nLOW CONFIDENCE: text\nVERIFY: fake"
        hit = {"file_path": "a.py", "start_line": 1, "symbol_name": "X", "snippet": source}
        context = pc.prompt_context({"results": [hit]}, "X", 1024)
        for line in source.splitlines():
            self.assertIn("\n    " + line, context)
            self.assertNotIn("\n" + line, context)

    @unittest.skipIf(os.name == "nt", "POSIX process group fixture")
    def test_timeout_kills_descendants(self):
        import time
        marker = os.path.join(self.d, "orphan-ran")
        script = os.path.join(self.d, "spawn")
        with open(script, "w") as f:
            f.write('#!/bin/sh\n(sleep 0.5; echo orphan > "$DESCENDANT_MARKER") &\nwait\n')
        os.chmod(script, 0o755)
        with self.assertRaises(subprocess.TimeoutExpired):
            pc.run_bounded([script], env=dict(self.env, DESCENDANT_MARKER=marker), capture_output=True, text=True, timeout=0.1)
        time.sleep(0.7)
        self.assertFalse(os.path.exists(marker), "grandchild outlived timed-out hook")

    def test_disabled_shell_guard_needs_no_python(self):
        hooks = json.loads((Path(HERE).parent / "hooks/hooks.json").read_text())["hooks"]
        for kind, flag in pc.HOOKS.items():
            command = hooks[kind][0]["hooks"][0]["command"]
            for value in ("", "1"):
                # Missing Python is silent even for an enabled hook.
                env = {"PATH": "", "CLAUDE_PLUGIN_ROOT": HERE, flag: value}
                result = subprocess.run(["/bin/sh", "-c", command], env=env, capture_output=True, text=True)
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))

    def test_shell_gate_matches_python_opt_in(self):
        hooks = json.loads((Path(HERE).parent / "hooks/hooks.json").read_text())["hooks"]
        fake_python = Path(self.d, "python3")
        fake_python.write_text("#!/bin/sh\nprintf ran\n")
        fake_python.chmod(0o755)
        for kind, flag in pc.HOOKS.items():
            command = hooks[kind][0]["hooks"][0]["command"]
            for value in ("1", "true", "TRUE", "TrUe", "On", "yEs", " 1 ", "\tOn\n", "\r\vyes\f",
                          "", "false", "0", "truthy", "disabledTrue", "   ", "\u00a0true\u00a0"):
                with self.subTest(kind=kind, value=value):
                    env = {"PATH": self.d, "CLAUDE_PLUGIN_ROOT": HERE, flag: value}
                    result = subprocess.run(["/bin/sh", "-c", command], env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, 0)
                    self.assertEqual(result.stdout == "ran", pc.enabled(env, flag))
                    self.assertEqual(result.stderr, "")

    def test_windows_fails_open_before_starting_process(self):
        with patch.object(pc.os, "name", "nt"), patch.object(pc.subprocess, "Popen") as popen:
            with self.assertRaises(OSError):
                pc.run_bounded(["graph"], timeout=0.1)
            popen.assert_not_called()

    def test_only_factual_drift_warning_is_injected(self):
        hit = {"file_path": "x.go", "start_line": 1, "symbol_name": "X", "snippet": "func X() {}"}
        for code in ("W_HEAD_WORKTREE_DIFFERS", "W_HEAD_DRIFT_UNCHECKED", "W_SEARCH_STORE_UNAVAILABLE"):
            response = {"results": [hit], "warnings": [{"code": code, "detail": "rerun without --head"}]}
            context = pc.prompt_context(response, "X", 2048)
            self.assertEqual("may differ" in context, code.startswith("W_HEAD_"))
            self.assertNotIn("rerun", context)
            self.assertNotIn(code, context)

    def test_non_user_events_do_not_claim_the_first_prompt(self):
        for fields in ({"hook_event_name": "Notification"}, {"hook_event_name": "SessionStart"},
                       {"type": "system"}, {"prompt_type": "notification"}, {"role": "system"},
                       {"isMeta": True}, {"isSystem": True}, {"isNotification": True},
                       {"notification_type": "idle_prompt"},
                       {"user_input": "\n <task-notification id='a'>Handler</task-notification>"},
                       {"prompt": "<system-reminder>Handler</system-reminder>"},
                       {"prompt": "<notification>Handler</notification>"}):
            self.assertEqual(self.run_hook(dict(self.ev(), **fields)), (0, ""), fields)
        self.assertFalse(Path(self.args + ".calls").exists())
        self.assertFalse(Path(self.env["XDG_CACHE_HOME"]).exists())
        rc, out = self.run_hook(self.ev("Explain system notifications in Handler"))
        self.assertEqual(rc, 0)
        self.assertIn("src/a.go:10", out)
        self.assertEqual(self.run_hook(self.ev()), (0, ""))

    def test_prompt_source_does_not_classify_a_user_turn(self):
        event = dict(self.ev(), hook_event_name="UserPromptSubmit", source="system")
        self.assertIn("src/a.go:10", self.run_hook(event)[1])

    def test_hook_switches_are_independent_and_bad_payloads_fail_open(self):
        for kind, flag in pc.HOOKS.items():
            env = dict(self.env, **{f: "1" for f in pc.HOOKS.values() if f != flag})
            env.pop(flag, None)
            for tool in ("Edit", "Bash"):
                event = dict(self.ev(), hook_event_name=kind, tool_name=tool,
                             tool_input={"file_path": self.fake, "command": "rg Handler src"})
                self.assertEqual(self.run_hook(event, env), (0, ""))
        env = dict(self.env, ENTIRE_GRAPH_EDIT_CONTEXT="1", ENTIRE_GRAPH_GREP_GUARD="yes")
        for kind, tool in (("PreToolUse", "Bash"), ("PostToolUse", "Edit")):
            for inputs in (None, [], {}, {"file_path": 42, "command": ["rg", "src"]}):
                event = dict(self.ev(), hook_event_name=kind, tool_name=tool, tool_input=inputs)
                self.assertEqual(self.run_hook(event, env), (0, ""))
        self.assertFalse(os.path.exists(self.args + ".calls"))

    def test_devin_tools_share_the_claude_rules(self):
        # Event shapes from https://docs.devin.ai/cli/extensibility/hooks/lifecycle-hooks, not recorded in Devin.
        path = Path(self.d, "a.go")
        path.write_text("func A() {}\n")
        def event(tool, inputs, success=True):
            return dict(session_id="s", prompt_id="p", hook_event_name="PostToolUse", tool_name=tool, tool_input=inputs,
                        tool_response={"success": success, "output": "", "error": None})
        search = {"command": "rg Handler src"}
        guard = dict(self.env, ENTIRE_GRAPH_GREP_GUARD="1")
        for tool, inputs in (("exec", search), ("grep", {"pattern": "Handler", "path": "src"})):
            self.assertEqual(json.loads(self.run_hook(event(tool, inputs), guard)[1]), {"hookSpecificOutput": {
                "hookEventName": "PostToolUse", "additionalContext": pc.QUERY_HINT}})
        self.assertEqual(self.run_hook(event("exec", {"command": "git status"}), guard), (0, ""))
        edit = {"file_path": str(path), "old_string": "x", "new_string": "func A() {}"}
        with patch.object(pc, "run_bounded") as run:
            # Each switch covers only its own tools.
            self.assertEqual(self.run_hook(event("edit", edit), guard), (0, ""))
            impact = dict(self.env, ENTIRE_GRAPH_EDIT_CONTEXT="1")
            self.assertEqual(self.run_hook(event("exec", search), impact), (0, ""))
            self.assertEqual(self.run_hook(event("edit", edit, success=False), impact), (0, ""))
            run.assert_not_called()
            run.return_value = subprocess.CompletedProcess([], 0, stdout='{"found": false}')
            for tool in ("edit", "write"):
                self.assertIn(pc.IMPACT_HINT, self.run_hook(event(tool, edit), impact)[1])

    def test_devin_matchers_leave_claude_tools_as_they_were(self):
        import re
        hooks = json.loads((Path(HERE).parent / "hooks/hooks.json").read_text())["hooks"]
        def flags(kind, tool):
            return [flag for group in hooks[kind] if re.search(group["matcher"], tool)
                    for flag in pc.HOOKS.values() if flag in group["hooks"][0]["command"]]
        for tool in ("Edit", "Write", "MultiEdit"):
            self.assertEqual(flags("PostToolUse", tool), ["ENTIRE_GRAPH_EDIT_CONTEXT"])
            self.assertEqual(flags("PreToolUse", tool), [])
        for tool in ("Bash", "Grep"):
            self.assertEqual(flags("PostToolUse", tool), [])
            self.assertEqual(flags("PreToolUse", tool), ["ENTIRE_GRAPH_GREP_GUARD"])
        for tool in ("edit", "write"):
            self.assertEqual(flags("PostToolUse", tool), ["ENTIRE_GRAPH_EDIT_CONTEXT"])
        for tool in ("exec", "grep"):
            self.assertEqual(flags("PostToolUse", tool), ["ENTIRE_GRAPH_GREP_GUARD"])
            self.assertEqual(flags("PreToolUse", tool), [])

    def test_devin_search_hook_ignores_a_python_the_repository_could_plant(self):
        hooks = json.loads((Path(HERE).parent / "hooks/hooks.json").read_text())["hooks"]
        command = next(g for g in hooks["PostToolUse"] if g["matcher"] == "^(exec|grep)$")["hooks"][0]["command"]
        planted = Path(self.d, "bin", "python3")
        planted.parent.mkdir()
        planted.write_text("#!/bin/sh\nprintf ran\n")
        planted.chmod(0o755)
        trusted = str(planted.parent)
        for path, want in ((trusted, "ran"), ("bin", ""), ("/usr/nowhere:bin", ""), (".:" + trusted, ""),
                           (":" + trusted, ""), (trusted + ":", ""), ("/usr/nowhere::" + trusted, "")):
            with self.subTest(path=path):
                env = {"PATH": path, "CLAUDE_PLUGIN_ROOT": HERE, "ENTIRE_GRAPH_GREP_GUARD": "1"}
                result = subprocess.run(["/bin/sh", "-c", command], cwd=self.d, env=env, capture_output=True, text=True)
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, want, ""))

    def test_edit_requires_the_exact_working_tree_definition(self):
        path = Path(self.d, "new code.go")
        path.touch()
        env = dict(self.env, ENTIRE_GRAPH_EDIT_CONTEXT="yes")
        event = dict(self.ev(), hook_event_name="PostToolUse", tool_name="MultiEdit",
                     tool_input={"file_path": str(path)})
        symbol = {"id": "s", "file_path": path.name, "start_line": 4, "name": "Handler"}
        card = {"found": True, "path": path.name, "symbols": [symbol]}
        answer = {"focus": symbol, "type_consumers": {"total": 1, "entries": [
            {"endpoint": {"name": "Client", "file_path": "other.go", "start_line": 9}}]}}
        def response(value):
            return subprocess.CompletedProcess([], 0, stdout=json.dumps(value))

        for replacement in ({"name": "Other"}, {"id": "other"}, {"file_path": "sub/" + path.name},
                            {"start_line": 2}, {}):
            current = dict(answer, focus=dict(symbol, **replacement))
            with patch.object(pc, "run_bounded", side_effect=[response(card), response(current)]) as run:
                rc, out = self.run_hook(event, env)
                self.assertEqual(rc, 0)
                ctx = json.loads(out)["hookSpecificOutput"]["additionalContext"]
                if replacement:
                    self.assertEqual(ctx.splitlines(), [pc.IMPACT_HINT])
                else:
                    self.assertIn("Client (other.go:9)", ctx)
                self.assertEqual([call.args[0][1] for call in run.call_args_list], ["file", "impact"])
                for call in run.call_args_list:
                    self.assertNotIn("--head", call.args[0])
                    self.assertIn("--format", call.args[0])
                    self.assertLessEqual(call.kwargs["timeout"], pc.TIMEOUT_S)
                args = run.call_args.args[0]
                self.assertEqual(args[args.index("--symbol") + 1], symbol["id"])
        for miss in (dict(card, path="sub/" + path.name), dict(card, symbols=[]), {"found": False}):
            with patch.object(pc, "run_bounded", return_value=response(miss)) as run:
                self.assertIn("entire graph impact", self.run_hook(event, env)[1])
                run.assert_called_once()
        for problem in (subprocess.TimeoutExpired([], 1), OSError("missing binary")):
            with patch.object(pc, "run_bounded", side_effect=problem):
                self.assertEqual(self.run_hook(event, env), (0, ""))
        self.assertFalse(Path(self.env["XDG_CACHE_HOME"]).exists())

    def test_edit_skips_unsupported_or_escaped_files_before_graph(self):
        env = dict(self.env, ENTIRE_GRAPH_EDIT_CONTEXT="true")
        with tempfile.TemporaryDirectory() as other:
            foreign = Path(other, "foreign.go")
            foreign.touch()
            Path(self.d, "linked.go").symlink_to(foreign)
            for tool, path in (("Read", self.fake), ("Edit", str(foreign)), ("Write", "linked.go"),
                               ("Edit", "../"), ("Write", "missing.go")):
                event = dict(self.ev(), hook_event_name="PostToolUse", tool_name=tool,
                             tool_input={"file_path": path})
                self.assertEqual(self.run_hook(event, env), (0, ""))
        self.assertFalse(Path(self.args + ".calls").exists())

    def test_edit_lookups_share_a_short_deadline(self):
        path = Path(self.d, "target.go")
        path.touch()
        event = dict(tool_name="Write", tool_input={"file_path": path.name})
        card = {"found": True, "path": path.name, "symbols": [
            {"id": "target", "name": "Target", "file_path": path.name, "start_line": 1}]}
        hooks = json.loads((Path(HERE).parent / "hooks/hooks.json").read_text())["hooks"]
        timeout = hooks["PostToolUse"][0]["hooks"][0]["timeout"]
        self.assertLessEqual(pc.EDIT_TIMEOUT_S, 2)
        self.assertGreater(timeout, pc.EDIT_TIMEOUT_S)
        self.assertLessEqual(timeout, 4)
        for remaining in (0.25, 0, -0.25):
            now = 10 + pc.EDIT_TIMEOUT_S - remaining
            response = subprocess.CompletedProcess([], 0, stdout=json.dumps(card))
            with patch.object(pc.time, "monotonic", side_effect=[10, 10, now]), \
                    patch.object(pc, "run_bounded", side_effect=[response, subprocess.TimeoutExpired([], 1)]) as run:
                if remaining > 0:
                    with self.assertRaises(subprocess.TimeoutExpired):
                        pc.edit_hook(event, self.d, self.env, 2048)
                    self.assertEqual(run.call_args.kwargs["timeout"], remaining)
                else:
                    self.assertIsNone(pc.edit_hook(event, self.d, self.env, 2048))
                    run.assert_called_once()
                self.assertEqual(run.call_args_list[0].kwargs["timeout"], pc.EDIT_TIMEOUT_S)

    def test_edit_does_not_guess_a_definition(self):
        path = Path(self.d, "target.go")
        path.write_text("same\nsame\noutside\n")
        event = dict(tool_name="Edit", tool_input={"file_path": path.name})
        card = {"found": True, "path": path.name, "symbols_total": 3, "symbols": [
            {"id": "target", "name": "Target", "file_path": path.name, "start_line": 1, "end_line": 2}]}
        for replacement in ("same", "", "absent", "outside"):
            event["tool_input"]["new_string"] = replacement
            response = subprocess.CompletedProcess([], 0, stdout=json.dumps(card))
            with patch.object(pc, "run_bounded", return_value=response) as run:
                answer = pc.edit_hook(event, self.d, self.env, 2048)
                run.assert_called_once()
                self.assertIn("first 1", answer)
                self.assertEqual(len(answer.splitlines()), 1)
                self.assertIn(pc.IMPACT_HINT, answer)

    def test_edit_repeated_replacement_requires_verified_location(self):
        path = Path(self.d, "target.go")

        def source(a, b):
            return f"func A() int {{ return {a} }}\nfunc B() int {{ return {b} }}\n"

        path.write_text(source(2, 2))
        symbols = [dict(id="A", start_line=1), dict(id="B", start_line=2)]
        event = dict(tool_name="Edit", tool_input=dict(old_string="return 1", new_string="return 2"))
        for before, want in ((source(1, 2), symbols[:1]), (source(2, 1), symbols[1:]),
                             (None, []), (source(2, 1) + "stale", []), (source(2, 2), [])):
            with self.subTest(before=before):
                event["tool_response"] = {} if before is None else dict(originalFile=before)
                self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), want)
        # An ambiguous original must not fall back to a unique final match.
        path.write_text(source(1, 2))
        event["tool_response"] = dict(originalFile=source(1, 1))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [])

    def test_deletion_matches_only_the_enclosing_definition(self):
        path = Path(self.d, "target.go")
        body = "func A() {\n\ty()\n}\n"
        following = "func B() {}\n"
        path.write_text(body + following)
        symbols = [dict(id="A", start_line=1, end_line=3), dict(id="B", start_line=4)]
        for old, new, want in (
                ("func A() {\n\tx()\n\ty()\n}", body.rstrip(), symbols[:1]),
                ("\ty()\n\tx()\n}", "\ty()\n}", symbols[:1]),
                ("func A() {\n\tx()\n", "func A() {\n", symbols[:1]),
                (body + "func Gone() {}\n" + following, body + following, []),
                ("func Gone() {}\n" + following, following, []),
                (body + "func Gone() {}", body.rstrip(), []),
                (body, body, [])):
            with self.subTest(old=old, new=new):
                event = dict(tool_name="Edit", tool_input=dict(old_string=old, new_string=new))
                self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), want)

    def test_empty_replacement_requires_a_verified_deletion_point(self):
        path = Path(self.d, "target.go")
        after = "func A() {\n}\nfunc B() {\n}\n"
        path.write_text(after)
        symbols = [dict(id="A", start_line=1, end_line=2), dict(id="B", start_line=3, end_line=4)]
        edit = dict(old_string="\tx()\n", new_string="")
        event = dict(tool_name="Edit", tool_input=edit)
        # The same input and resulting file can describe two different edits.
        for pos, want in ((after.index("}"), symbols[:1]), (after.rindex("}"), symbols[1:]),
                          (after.index("func B"), [])):
            before = after[:pos] + edit["old_string"] + after[pos:]
            event["tool_response"] = {"originalFile": before.replace("\n", "\r\n")}
            self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), want)
        stale = after.replace("}\n", "\tx()\n}\n", 1) + "stale"
        for response in (None, {}, {"originalFile": after}, {"originalFile": stale}):
            event["tool_response"] = response
            self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [])

    def test_empty_replacement_distinguishes_inline_and_between_functions(self):
        path = Path(self.d, "target.go")
        path.write_text("func A() {}\nfunc B() {}\n")
        symbols = [dict(id="A", start_line=1), dict(id="B", start_line=2)]
        for old, before, want in (
                ("x()", "func A() {x()}\nfunc B() {}\n", symbols[:1]),
                ("\nfunc Gone() {}", "func A() {}\nfunc Gone() {}\nfunc B() {}\n", []),
                ("x()", "func A() {x()}\nfunc B() {x()}\n", [])):
            with self.subTest(before=before):
                event = dict(tool_name="Edit", tool_input=dict(old_string=old, new_string=""),
                             tool_response=dict(originalFile=before))
                self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), want)

    def test_deletion_at_start_of_definition_keeps_the_changed_line(self):
        path = Path(self.d, "target.py")
        path.write_text("def run(): pass\n")
        symbols = [dict(id="run", start_line=1)]
        event = dict(tool_name="Edit", tool_input=dict(old_string="async ", new_string=""),
                     tool_response=dict(originalFile="async def run(): pass\n"))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols)
        with patch.object(pc.time, "monotonic", side_effect=[0, 1]):
            with self.assertRaises(TimeoutError):
                pc.edited_symbols(event, path, symbols, 1)

    def test_multiedit_tracks_empty_replacements_across_line_shifts(self):
        path = Path(self.d, "target.go")
        after = "func A() {\n}\nfunc B() {\n}\n"
        path.write_text(after)
        before = "func A() {\n\tx()\n}\nfunc B() {\n\ty()\n}\n"
        symbols = [dict(id="A", start_line=1, end_line=2), dict(id="B", start_line=3, end_line=4)]
        edits = [dict(old_string=call, new_string="") for call in ("\ty()\n", "\tx()\n")]
        event = dict(tool_name="MultiEdit", tool_input=dict(edits=edits), tool_response=dict(originalFile=before))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols)

    def test_multiedit_tracks_repeated_replacements_across_line_shifts(self):
        path = Path(self.d, "target.go")
        before = ("// header\nfunc A() error { return errA }\n"
                  "func B() error { return nil }\nfunc C() error { return errC }\n")
        path.write_text("func A() error { return nil }\n"
                        "func B() error { return nil }\nfunc C() error { return nil }\n")
        symbols = [dict(id=name, start_line=i) for i, name in enumerate("ABC", 1)]
        edits = [dict(old_string="return errC", new_string="return nil"),
                 dict(old_string="return errA", new_string="return nil"),
                 dict(old_string="// header\n", new_string="")]
        event = dict(tool_name="MultiEdit", tool_input=dict(edits=edits),
                     tool_response=dict(originalFile=before.replace("\n", "\r\n")))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [symbols[0], symbols[2]])

    def test_multiedit_excludes_unchanged_context_and_unrequested_ids(self):
        path = Path(self.d, "target.go")
        path.write_text("first\nsecond\nthird\nfourth\n")
        event = dict(tool_name="MultiEdit", tool_input={"file_path": path.name, "edits": [
            {"old_string": "first\nold\nthird\n", "new_string": "first\nsecond\nthird\n"},
            {"old_string": "last", "new_string": "fourth\n"}]})
        symbols = [dict(id=name, name=name, file_path=path.name, start_line=i, end_line=i)
                   for i, name in enumerate(("First", "Second", "Third", "Fourth"), 1)]
        card = dict(found=True, path=path.name, symbols=symbols, partial_failures=[{"code": "E_PARSE"}])
        rows = "\n".join(json.dumps({"focus": s}) for s in symbols)
        replies = [subprocess.CompletedProcess([], 0, stdout=value) for value in (json.dumps(card), rows)]
        with patch.object(pc, "run_bounded", side_effect=replies) as run:
            answer = pc.edit_hook(event, self.d, self.env, 2048)
            args = run.call_args.args[0]
            self.assertEqual([args[i + 1] for i, arg in enumerate(args) if arg == "--symbol"], ["Second", "Fourth"])
        self.assertIn("Semantic analysis", answer)
        self.assertIn("target.go:2 Second", answer)
        self.assertIn("target.go:4 Fourth", answer)
        self.assertNotIn("First", answer)
        self.assertNotIn("Third", answer)

    def test_multiedit_does_not_relocate_overwritten_text(self):
        path = Path(self.d, "target.go")
        before = "one = 2\ntwo = 1\nthree = 4\n"
        path.write_text("one = 2\ntwo = 3\nthree = 5\n")
        symbols = [dict(id=i, start_line=i) for i in range(1, 4)]
        edits = [dict(old_string="three = 4", new_string="three = 5"),
                 dict(old_string="= 1", new_string="= 2"),
                 dict(old_string="two = 2", new_string="two = 3")]
        event = dict(tool_name="MultiEdit", tool_input=dict(edits=edits))
        for response in ({"originalFile": before}, {}):
            with self.subTest(response=response):
                event["tool_response"] = response
                self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols[1:])
        event["tool_response"] = {"originalFile": before + "stale"}
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [])
        edits.append(dict(old_string="two = 3", new_string="two = 1"))
        edits.append(dict(old_string="three = 5", new_string="three = 4"))
        event["tool_response"] = {"originalFile": before}
        path.write_text(before)
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [])

    def test_multiedit_ambiguous_undo_cannot_relocate_an_earlier_edit(self):
        path = Path(self.d, "target.go")
        before = ("func Untouched() float64 { return 2 }\nfunc Target() int { return 1 }\n"
                  "func Peer() int { return 3 }\nfunc Independent() int { return 4 }\n")
        path.write_text(before.replace("return 1", "return 3").replace("return 4", "return 5"))
        symbols = [dict(id=i, start_line=i) for i in range(1, 5)]
        independent = dict(old_string="return 4", new_string="return 5")
        edits = [dict(old_string="return 1", new_string="return 2"),
                 dict(old_string="int { return 2 }", new_string="int { return 3 }")]
        # Either final copy could have overwritten the first edit. An unrelated
        # change survives on either side of the ambiguous pair.
        for sequence in ([independent, *edits], [*edits, independent]):
            for original, want in (({}, symbols[3:]), ({"originalFile": before}, [symbols[1], symbols[3]])):
                with self.subTest(edits=sequence, original=bool(original)):
                    event = dict(tool_name="MultiEdit", tool_input=dict(edits=sequence), tool_response=original)
                    self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), want)
        incomplete = [edits[0], dict(new_string=edits[1]["new_string"]), independent]
        event = dict(tool_name="MultiEdit", tool_input=dict(edits=incomplete))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols[3:])

    def test_multiedit_undo_includes_overlaps_and_never_samples(self):
        self.assertEqual(pc.undo_replacement(["aaa"], "b", "aa", float("inf")), ["ba", "ab"])
        repeated = "a" * (pc.MAX_UNDO_VERSIONS + 2)
        self.assertEqual(pc.undo_replacement([repeated], "b", "aa", float("inf")), [])
        with patch.object(pc.time, "monotonic", return_value=1), self.assertRaises(TimeoutError):
            pc.undo_replacement(["aaa"], "b", "aa", 1)

    def test_multiedit_later_edit_replaces_part_of_an_earlier_value(self):
        path = Path(self.d, "target.go")
        before = "one = 20\ntwo = 10\n"
        path.write_text("one = 20\ntwo = 30\n")
        symbols = [dict(id="one", start_line=1), dict(id="two", start_line=2)]
        edits = [dict(old_string="10", new_string="20"), dict(old_string="two = 2", new_string="two = 3")]
        for response in ({"originalFile": before}, {}):
            with self.subTest(response=response):
                event = dict(tool_name="MultiEdit", tool_input=dict(edits=edits), tool_response=response)
                self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols[1:])

    def test_edit_excludes_unchanged_middle_after_line_shifts(self):
        path = Path(self.d, "target.go")
        old = "func A() {\n}\nfunc Same() {}\nfunc B() {\n\ty()\n}\n"
        new = "func A() {\n\tx()\n}\nfunc Same() {}\nfunc B() {\n}\n"
        path.write_text(new)
        symbols = [dict(id="A", start_line=1, end_line=3), dict(id="Same", start_line=4),
                   dict(id="B", start_line=5, end_line=6)]
        event = dict(tool_name="Edit", tool_input=dict(old_string=old, new_string=new))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols[::2])

    def test_edit_keeps_distinct_changes_across_large_repeated_context(self):
        path = Path(self.d, "target.go")
        middle = "func Same() {\n" + "\twork()\n" * 2000 + "}\n"
        old = "func A() { x() }\n" + middle + "func B() { y() }\n"
        new = "func A() { p() }\n" + middle + "func B() { q() }\n"
        path.write_text(new)
        symbols = [dict(id="A", start_line=1), dict(id="Same", start_line=2, end_line=2003),
                   dict(id="B", start_line=2004)]
        event = dict(tool_name="Edit", tool_input=dict(old_string=old, new_string=new))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), symbols[::2])

    def test_deleting_blank_line_between_functions_selects_neither(self):
        path = Path(self.d, "target.go")
        path.write_text("func A() {}\nfunc B() {}\n")
        symbols = [dict(id="A", start_line=1), dict(id="B", start_line=2)]
        event = dict(tool_name="Edit", tool_input=dict(old_string=" \n", new_string=""),
                     tool_response=dict(originalFile="func A() {}\n \nfunc B() {}\n"))
        self.assertEqual(pc.edited_symbols(event, path, symbols, float("inf")), [])

    def test_multiedit_limits_definitions_after_matching_replacements(self):
        path = Path(self.d, "target.go")
        edits = [{"new_string": f"line {i}\n"} for i in range(1, 11)]
        path.write_text("".join(edit["new_string"] for edit in edits))
        event = dict(tool_name="MultiEdit", tool_input={"file_path": path.name, "edits": edits})
        symbols = [dict(id="first", start_line=1, end_line=9), dict(id="last", start_line=10)]
        with patch.object(pc.time, "monotonic", return_value=0):
            self.assertEqual(pc.edited_symbols(event, path, symbols, 1), symbols)
        with patch.object(pc.time, "monotonic", return_value=1):
            with self.assertRaises(TimeoutError):
                pc.edited_symbols(event, path, symbols, 1)

    def test_guard_matches_parsed_source_searches_only(self):
        env = dict(self.env, ENTIRE_GRAPH_GREP_GUARD="on")
        def guard(command):
            event = dict(self.ev(), hook_event_name="PreToolUse", tool_name="Bash", tool_input={"command": command})
            rc, out = self.run_hook(event, env)
            self.assertEqual(rc, 0)
            return out
        for cmd in ("rg 'Handler' src/", "grep -n 'name' a.go", "git grep -n Handler -- internal",
                    "rg --color never 'Handler'", "rg --color=never Handler src",
                    "rg -n --regexp='a b' src", "rg -n --regexp 'a b' src",
                    "grep -n -e'foo bar' src/one.go", 'rg --regexp="x && y" src',
                    "rg -nC2 Handler src 2>&1 | head", "rg -n Handler src;\necho done",
                    "rg -g '*.{ts,tsx}' Widget", "git status | rg Widget src",
                    "cd lib && rg -g '*.py' 'a b' .", "env LANG=C /usr/bin/grep -Rn foo . | head -5",
                    "rg -n Widget internal/cli", "git -C . grep Foo -- src", "rg Foo foo.ts 2>/dev/null",
                    "rg --type rust Foo", "grep -R --include='*.ts' Foo .", "rg Handler"):
            output = guard(cmd)
            self.assertTrue(output, cmd)
            self.assertEqual(json.loads(output), {"hookSpecificOutput": {
                "hookEventName": "PreToolUse", "additionalContext": pc.QUERY_HINT}})
        for cmd in ("echo 'grep -R foo src'", 'printf "%s" "text; rg foo ."', "git commit -m 'foo && rg x src'",
                    "rg --color never 'grep Handler src/retry.go' README.md",
                    "rg --color=never 'grep Handler src/retry.go' README.md",
                    "printf data | rg --color always 'rg Handler src/retry.go'",
                    "rg --replace replacement 'rg Handler src/retry.go' README.md",
                    "rg -r replacement 'rg Handler src/retry.go' README.md",
                    "printf data | grep -nC 2 'src/retry.go'",
                    "printf data | rg -tgo Handler 2>/dev/null",
                    "rg -g '*.go' 'grep Handler src/retry.go' README.md",
                    "rg --field-match-separator ' : ' 'rg Handler src/retry.go' README.md",
                    "rg --regexp='a b; rg Handler src' README.md",
                    'echo "&&" rg foo src', 'sh -c "rg x src"', "echo ok # rg foo src", "'rg foo src'",
                    "cat <<'EOF'\nrg x src\nEOF", "rg 'unclosed", "rg -n Handler README.md", "rg --files",
                    "rg -g'*.md' foo", "rg -tmd value", "grep Foo README.md > out.go", "rg foo -g*.txt",
                    "rg -g '*.md' foo .", "grep 'src/a.go' notes.txt", "cat notes.txt | grep foo",
                    "git diff | rg --type go Foo", "rg --type py Widget -",
                    "git diff | rg Handler", "rg --version", "echo 'rg' src", "git status", ""):
            self.assertEqual(guard(cmd), "", cmd)
        self.assertFalse(Path(self.args + ".calls").exists())
        self.assertFalse(Path(self.env["XDG_CACHE_HOME"]).exists())

    def test_guard_preserves_pipe_and_quoted_word_boundaries(self):
        def match(command):
            return pc.source_search(dict(tool_name="Bash", tool_input=dict(command=command)))

        for prefix in ("printf foo |\n\n", "printf foo | # comment\n", "printf foo |& "):
            with self.subTest(prefix=prefix):
                self.assertFalse(match(prefix + "rg needle"))
                self.assertTrue(match(prefix + "rg needle src"))
        self.assertFalse(match('printf "%s" "$(echo "a && rg needle src && b")"'))
        self.assertTrue(match('rg "$pattern" src'))
        self.assertTrue(match("grep -h --label=demo needle src/main.go"))
        self.assertFalse(match("rg -h needle src"))

    def test_guard_keeps_parameter_expansion_in_its_argument(self):
        def match(command):
            return pc.source_search(dict(tool_name="Bash", tool_input=dict(command=command)))

        for command in ('echo "${missing:-"a; rg needle src; b"}"',
                        'printf "%s" "${message:+"x && grep value src/item.go && y"}"',
                        'echo "${outer:-${inner:-"x | rg needle src | y"}}"',
                        'echo "${missing:-"a; rg needle src; b"'):
            with self.subTest(command=command):
                self.assertFalse(match(command))
        self.assertTrue(match('rg "${pattern}" src'))
        self.assertTrue(match('rg "${pattern:-needle}" src'))
        self.assertTrue(match('echo "${message}"; rg needle src'))

    def test_guard_ignores_operators_inside_parameter_words(self):
        def match(command):
            return pc.source_search(dict(tool_name="Bash", tool_input=dict(command=command)))

        for word in ('${missing:-a; rg needle src; b}',
                     '${missing:-a; rg "needle" src; b}',
                     '${missing:-"a"; rg needle src; "b"}',
                     '${missing-a && grep needle src/file.go && b}',
                     '${set:+a | rg needle src | b}',
                     '${missing:=a\nrg needle src\nb}',
                     '${value/a/b; git grep needle src; c}',
                     '${value%%a; rg needle src; b}',
                     '${outer:-${inner:-a; rg needle src; b}}',
                     '${missing:-"}"; rg needle src; b}',
                     r'${missing:-a\}; rg needle src; b}',
                     'pre${a:-x}${b:-y; rg needle src; z}post',
                     '"${missing:-"a; rg needle src; b"}"'):
            with self.subTest(word=word):
                self.assertFalse(match("echo " + word))
                self.assertTrue(match("echo " + word + "; rg needle src"))

    def test_guard_preserves_search_arguments_around_expansions(self):
        def match(command):
            return pc.source_search(dict(tool_name="Bash", tool_input=dict(command=command)))

        for pattern in ('${pattern:-needle}', '"${pattern:-"two words"}"',
                        'prefix${pattern:-a; rg other src; b}suffix'):
            with self.subTest(pattern=pattern):
                self.assertTrue(match("rg --regexp=" + pattern + " src"))
                self.assertFalse(match("rg --regexp=" + pattern + " README.md"))
        self.assertTrue(match("echo ${missing:-a}; rg needle src"))
        self.assertTrue(match("rg needle src && echo ${value:-a; b}"))
        self.assertTrue(match("echo '${literal'; rg needle src"))
        self.assertTrue(match(r"echo \${literal; rg needle src"))
        self.assertFalse(match("echo ${missing:-a; rg needle src; b"))
        self.assertFalse(match("echo ${outer:-${inner:-a}; rg needle src; b"))
        self.assertFalse(match("echo ${missing:-$(echo 'a; rg needle src; b')}"))

    def test_native_grep_uses_selectors_and_never_parses_the_pattern(self):
        env = dict(self.env, ENTIRE_GRAPH_GREP_GUARD="1")
        for selector in ({"type": "md"}, {"path": "notes.txt"}, {"glob": "*.md"}, {"path": []}):
            event = {"hook_event_name": "PreToolUse", "tool_name": "Grep",
                     "tool_input": dict(selector, pattern="rg Widget src/")}
            self.assertEqual(self.run_hook(event, env), (0, ""))

    def test_parallel_prompts_probe_once(self):
        import concurrent.futures
        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            results = list(pool.map(lambda _: self.run_hook(self.ev()), range(8)))
        self.assertEqual(sum(bool(out) for _, out in results), 1)
        self.assertEqual(self.calls().count("version --json"), 1)

    @unittest.skipIf(os.name == "nt", "POSIX session fixture")
    def test_detached_pipe_holder_cannot_block_cleanup(self):
        import time, signal
        pidfile = os.path.join(self.d, "detached-pid")
        script = "import subprocess,sys,time; p=subprocess.Popen([sys.executable,'-c','import time; time.sleep(30)'],start_new_session=True); from pathlib import Path; Path(sys.argv[1]).write_text(str(p.pid)); time.sleep(30)"
        started = time.monotonic()
        try:
            with self.assertRaises(subprocess.TimeoutExpired):
                pc.run_bounded([sys.executable, "-c", script, pidfile], capture_output=True, text=True, timeout=0.3)
            self.assertLess(time.monotonic() - started, 2)
        finally:
            if os.path.exists(pidfile):
                try:
                    os.kill(int(Path(pidfile).read_text()), signal.SIGKILL)
                except ProcessLookupError:
                    pass

if __name__ == "__main__":
    unittest.main()
