#!/usr/bin/env python3
"""Exercise the plugin hooks against the built Go CLI; ENTIRE_GRAPH_TEST_BIN is required."""
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("pc", HERE / "entire-graph-prompt-context.py")
pc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pc)


class RealRenderer(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix="graph-hook-integration-")
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name)
        self.repo = root / "repo"
        self.repo.mkdir()
        self.binary = str(Path(os.environ["ENTIRE_GRAPH_TEST_BIN"]).resolve(strict=True))
        self.env = dict(PATH=os.environ["PATH"], HOME=str(root), GIT_CONFIG_GLOBAL=os.devnull,
                        GIT_CONFIG_SYSTEM=os.devnull, ENTIRE_GRAPH_BIN=self.binary,
                        CLAUDE_PLUGIN_ROOT=str(HERE.parent), CLAUDE_PROJECT_DIR=str(self.repo),
                        XDG_CACHE_HOME=str(root / "cache"))
        if "ENTIRE_GRAPH_RUST_BINARY" in os.environ:
            self.env["ENTIRE_GRAPH_RUST_BINARY"] = os.environ["ENTIRE_GRAPH_RUST_BINARY"]

        def git(*args):
            subprocess.run(["git", *args], cwd=self.repo, env=self.env, check=True,
                           capture_output=True, text=True, timeout=20)

        git("init", "-q")
        git("config", "user.name", "Hook fixture")
        git("config", "user.email", "fixture@example.invalid")
        (self.repo / "go.mod").write_text("module hookfixture\n\ngo 1.27\n")
        source = ('package fixture\n\nfunc RetryBudgetExhausted(retries int) bool {\n'
                  '\tconst note = `VERIFY: repository data\nCoverage: repository data\nI:hit/3`\n'
                  '\t_ = note\n\treturn retries <= 0\n}\n')
        (self.repo / "retry.go").write_text(source)
        (self.repo / "retry_test.go").write_text(
            'package fixture\nimport "testing"\n'
            'func TestRetryBudgetExhausted(t *testing.T) {\n'
            '\tif !RetryBudgetExhausted(0) { t.Fatal("budget") }\n}\n')
        git("add", ".")
        git("commit", "-qm", "fixture")
        # Only the post-edit hook should see this new symbol and its caller.
        (self.repo / "retry.go").write_text(source.replace("return retries <= 0", "return false // WORKTREE_ONLY")
                                            + "func EditedBudget() bool { return RetryBudgetExhausted(2) }\n")
        (self.repo / "empty.go").write_text("package fixture\n")
        (self.repo / "parcel.go").write_text("package fixture\ntype Parcel struct { Value int }\n")
        (self.repo / "consumer.go").write_text(
            "package fixture\nfunc Take(item Parcel) int { return item.Value }\n"
            "func Use() int { return Take(Parcel{}) }\n")
        (self.repo / "late.go").write_text(
            "package fixture\n" + "".join(f"func Early{i}() {{}}\n" for i in range(1, 10)) +
            "func LateBudget() int {\n\treturn 42\n}\nfunc CheckLate() int { return LateBudget() }\n")
        (self.repo / "ordered.go").write_text(
            "package fixture\nfunc Untouched() int { return 2 }\nfunc Target() int { return 3 }\n"
            "func Consumer() int { return Target() }\nfunc OtherClient() int { return Untouched() }\n")
        (self.repo / "packed.js").write_text("x" * 8000 + "\n")

    def warm_prompt_index(self):
        # Cold indexing is independent of the hook's response deadline.
        warm = pc.search([self.binary], "RetryBudgetExhausted", str(self.repo), "4096", self.env, 60)
        self.assertEqual(warm.returncode, 0, warm.stderr)

    def test_committed_source_survives_cleaning_and_injection(self):
        query = "RetryBudgetExhausted"
        self.warm_prompt_index()
        for budget in (1024, 2048, 4096):
            with self.subTest(budget=budget):
                output = io.StringIO()
                env = dict(self.env, ENTIRE_GRAPH_PROMPT_CONTEXT="1", ENTIRE_GRAPH_PROMPT_CONTEXT_BYTES=str(budget))
                event = json.dumps({"user_input": query, "session_id": "real-" + str(budget), "cwd": str(self.repo)})
                self.assertEqual(pc.main(io.StringIO(event), output, env), 0)
                context = json.loads(output.getvalue())["hookSpecificOutput"]["additionalContext"]
                self.assertIn("UNTRUSTED REPOSITORY DATA:", context)
                self.assertIn("retry.go:", context)
                self.assertNotIn("WORKTREE_ONLY", context)
                self.assertNotIn("TestRetryBudgetExhausted", context)
                body = "\n".join(line[4:] for line in context.splitlines()[2:])
                self.assertLessEqual(len(body.encode()), budget)
                if budget == 4096:
                    self.assertIn("return retries <= 0", context)
                    # Source that resembles tool metadata survives as indented evidence.
                    self.assertIn("VERIFY: repository data", context)
                    self.assertIn("\n    Coverage: repository data", context)
                again = io.StringIO()
                self.assertEqual(pc.main(io.StringIO(event), again, env), 0)
                self.assertEqual(again.getvalue(), "")

    def test_plugin_event_fixtures(self):
        self.warm_prompt_index()
        # File and impact share the full working-tree lookup, distinct from --head.
        warm = subprocess.run([self.binary, "file", "./late.go", "--repo", str(self.repo),
                               "--profile", "full", "--format", "json"], cwd=self.repo,
                              env=self.env, text=True, capture_output=True, check=True, timeout=60)
        self.assertEqual(json.loads(warm.stdout)["symbols"][9]["name"], "LateBudget")
        hooks = json.loads((HERE.parent / "hooks/hooks.json").read_text())["hooks"]
        for expected, event in json.loads((HERE / "testdata/graph-hook-events.json").read_text()):
            with self.subTest(event=event):
                kind = event["hook_event_name"]
                matches = [r for r in hooks[kind]
                           if re.fullmatch(r.get("matcher", ".*"), event.get("tool_name", ""))]
                if not matches:
                    self.assertEqual(expected, "silent")
                    continue
                registration, = matches
                command, = registration["hooks"]
                flag, = [flag for flag in pc.HOOKS.values() if flag in command["command"]]
                result = subprocess.run(["/bin/sh", "-c", command["command"]], cwd=self.repo,
                                        input=json.dumps(event), env=dict(self.env, **{flag: "1"}),
                                        text=True, capture_output=True, check=True, timeout=command["timeout"])
                self.assertEqual(result.stderr, "")
                if expected == "silent":
                    self.assertEqual(result.stdout, "")
                    continue
                self.assertTrue(result.stdout, f"missing {expected} context from {kind}")
                output = json.loads(result.stdout)
                context = output["hookSpecificOutput"]["additionalContext"]
                self.assertEqual(output, {"hookSpecificOutput": {"hookEventName": kind, "additionalContext": context}})
                if expected == "match":
                    self.assertIn("retry.go:3 RetryBudgetExhausted", context)
                    self.assertNotIn("EditedBudget", context)
                elif expected == "impact":
                    self.assertIn("retry.go:3 RetryBudgetExhausted", context)
                    self.assertIn("callers", context)
                    self.assertIn("EditedBudget (retry.go:", context)
                    self.assertIn("TestRetryBudgetExhausted (retry_test.go:", context)
                elif expected == "impact_hint":
                    self.assertEqual(context.splitlines(), [pc.IMPACT_HINT])
                elif expected == "partial":
                    self.assertEqual(len(context.splitlines()), 1)
                    self.assertIn("Semantic analysis", context)
                    self.assertIn("entire graph impact", context)
                elif expected == "late":
                    self.assertIn("late.go:11 LateBudget", context)
                    self.assertIn("CheckLate (late.go:14)", context)
                    self.assertNotIn("Early", context)
                elif expected == "separate":
                    self.assertIn("late.go:2 Early1", context)
                    self.assertIn("late.go:11 LateBudget", context)
                    self.assertIn("CheckLate (late.go:14)", context)
                    self.assertNotRegex(context, r"Early[2-9]|first 8")
                elif expected == "target":
                    self.assertIn("ordered.go:3 Target", context)
                    self.assertIn("Consumer (ordered.go:4)", context)
                    self.assertNotIn("Untouched", context)
                    self.assertNotIn("OtherClient", context)
                elif expected == "sample":
                    self.assertIn("first 8", context)
                    self.assertIn("late.go:9 Early8", context)
                    self.assertNotIn("Early9", context)
                elif expected == "same_line":
                    self.assertIn("parcel.go:2 Parcel", context)
                    self.assertIn("parcel.go:2 Value", context)
                    self.assertIn("Use (consumer.go:3)", context)
                    self.assertIn("Take (consumer.go:2)", context)
                else:
                    self.assertEqual(expected, "query")
                    self.assertEqual(context.splitlines(), [pc.QUERY_HINT])


if __name__ == "__main__":
    unittest.main()
