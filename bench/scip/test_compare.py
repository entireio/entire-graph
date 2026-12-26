import unittest
from unittest.mock import patch

from compare import build_order, check_result, compare, response_hash, schedule, summary
import large
from sample_memory import memory


def sample(build, **changes):
    row = dict(name="warm_query", build=build, wall_ms=100, rss_bytes=100,
               response_bytes=100, response_hash="same", round=0)
    row.update(changes)
    return row


class PerformanceScreen(unittest.TestCase):
    def test_large_screen_schedule_and_clean_fallback(self):
        pairs = [(project, batch, i, name) for project, batch, i, focus in large.rounds()
                 for name in focus]
        self.assertEqual(len(pairs), 254)
        self.assertEqual(len(set(pairs)), 254)
        self.assertEqual(sum(batch == "screen" for _, batch, _, _ in pairs), 88)
        self.assertFalse(any(name == "scip" for _, _, _, name in pairs))
        smoke = list(large.rounds(smoke=True))
        self.assertEqual(smoke, [("prometheus", "screen", i, large.HEAD + large.WORKTREE)
                                 for i in (0, 1)])
        doc = dict(commit="pin", tree="tree", profile="full", stats={"index_cache_hit": False},
                   warnings=[{"code": "W_WORKTREE_SNAPSHOT"}], partial_failures=[{"code": "E_PARSE_ERROR"}],
                   results=[{"file_path": "x.go", "snippet": "old"}])
        args = (doc, "before", "pin", "tree", "x.go", "new")
        self.assertFalse(large.diagnostics("verified_query", *args)["hit"])
        for name in ("edited_query", "warm_query"):
            with self.assertRaises(ValueError):
                large.diagnostics(name, *args)

    @patch("sample_memory.subprocess.check_output")
    def test_sample_only_host_and_its_companion(self, ps):
        ps.return_value = (b" 42 1 5000 /bin/entire-graph\n"
                           b" 43 42 300 git\n 44 42 7000 /path with spaces/standalone-graph\n"
                           b" 45 1 9000 standalone-graph\n")
        self.assertEqual(memory(42), (5000, 7000))
        ps.return_value = (b"42 1 5000 entire-graph\n"
                           b"44 42 7000 standalone-grap\n45 1 9000 standalone-grap\n")
        self.assertEqual(memory(42), (5000, 7000))

    def test_balanced_order_for_every_workload(self):
        for medium, rounds in [(False, 12), (True, 4)]:
            orders = [build_order(i, medium) for i in range(rounds)]
            self.assertEqual(orders.count(("before", "after")), rounds // 2)
            self.assertEqual(orders.count(("after", "before")), rounds // 2)
            cold = orders if medium else orders[::2]
            self.assertEqual([order[0] for order in cold], ["before", "after"] * (len(cold) // 2))

    def test_focus_pairs_each_command_and_keeps_every_export(self):
        for i, order in enumerate([("before", "after"), ("after", "before")]):
            commands = ["warm_query", "scip"]
            self.assertEqual(list(schedule(i, False, commands)),
                             [(label, name) for name in commands for label in order])
        self.assertNotIn(("after", "scip"), list(schedule(1, False, None)))
        result = compare([sample("before", cpu_ms=50), sample("after", cpu_ms=100)])
        self.assertEqual(result["metrics"]["warm_query"]["cpu_ms"]["after"]["median"], 100)
        self.assertFalse(result["flags"])

    def test_only_candidate_requires_matching_position_counts(self):
        note = dict(emitted_definitions=1, emitted_references=2)
        check_result("scip", note, "before")
        with self.assertRaises(ValueError):
            check_result("scip", note, "after")
        note["reference_sites"] = {"by_language": {"Go": {"CALLS": {"emitted_references": 2}}}}
        check_result("scip", note, "after")
        with self.assertRaises(ValueError):
            check_result("scip", dict(note, emitted_references=3), "after")

    def test_noise_and_percentiles(self):
        self.assertEqual(summary(list(range(1, 21))), dict(n=20, median=10.5, mad=5, p95=19))
        before = [sample("before", round=i) for i in range(20)]
        after = [sample("after", round=i, wall_ms=120 if i < 2 else 100) for i in range(20)]
        self.assertEqual(compare(before + after)["flags"], ["warm_query p95 wall_ms needs repeat"])
        noisy = [sample("before", round=i, wall_ms=t) for i, t in enumerate((80, 100, 120))]
        self.assertFalse(compare(noisy + [sample("after", round=i, wall_ms=110)
                                          for i in range(3)])["flags"])

    def test_comparison(self):
        self.assertFalse(compare([sample("before"), sample("after", wall_ms=105)])["flags"])
        after = sample("after", response_hash="changed", wall_ms=110, rss_bytes=120)
        self.assertEqual(len(compare([sample("before"), after])["flags"]), 3)
        with self.assertRaises(ValueError):
            compare([sample("before"), sample("after", round=1)])
        self.assertFalse(compare([sample("before", name="scip"),
                                  sample("after", name="scip", wall_ms=200)])["flags"])

    def test_response_parity(self):
        one = {"stats": {"total_latency_ms": 10}, "results": [1]}
        two = {"stats": {"total_latency_ms": 20}, "results": [1]}
        self.assertEqual(response_hash(one), response_hash(two))
        self.assertNotEqual(response_hash(one), response_hash(dict(two, results=[2])))

    def test_edit_provenance_and_cache_hits(self):
        check_result("edited_query", {"stats": {"index_cache_hit": False},
                                      "warnings": [{"code": "W_WORKTREE_SNAPSHOT"}]}, "before")
        for name, doc in [
            ("cold_index", {"index_cache_hit": True}),
            ("warm_neighbors", {"index_cache_hit": False}),
            ("verified_query", {"stats": {"index_cache_hit": False}}),
            ("edited_query", {"stats": {"index_cache_hit": False}}),
            ("warm_context", {"symbols": []}),
            ("scip", {"partial_snapshot": True}),
        ]:
            with self.subTest(name=name), self.assertRaises(ValueError):
                check_result(name, doc, "after")


if __name__ == "__main__":
    unittest.main()
