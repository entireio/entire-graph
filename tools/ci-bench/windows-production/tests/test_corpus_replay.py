import json
from pathlib import Path
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))

import corpus_replay  # noqa: E402

PKG = corpus_replay.PACKAGE


def complete(skip=(), empty=(), missing=(), fail=()):
    stream = []
    for name in corpus_replay.SHARDS:
        if name in missing:
            continue
        stream.append({"Package": PKG, "Test": name, "Action": "run"})
        if name not in empty and name not in skip:
            stream.append({"Package": PKG, "Test": f"{name}/corpus/case-0001", "Action": "pass"})
        outcome = "skip" if name in skip else "fail" if name in fail else "pass"
        stream.append({"Package": PKG, "Test": name, "Action": outcome})
    return stream


class CorpusReplayTests(unittest.TestCase):
    def test_complete_replay_passes(self):
        self.assertEqual(corpus_replay.check(complete()), [])

    def test_a_skipped_shard_fails(self):
        failures = corpus_replay.check(complete(skip={"TestCorpus03"}))
        self.assertEqual(len(failures), 1)
        self.assertIn("TestCorpus03", failures[0])

    def test_a_missing_shard_fails(self):
        self.assertIn("TestCorpus15", corpus_replay.check(complete(missing={"TestCorpus15"}))[0])

    def test_a_failed_shard_fails(self):
        self.assertTrue(corpus_replay.check(complete(fail={"TestCorpus00"})))

    def test_a_shard_that_replayed_nothing_fails(self):
        self.assertIn("without replaying", corpus_replay.check(complete(empty={"TestCorpus07"}))[0])

    def test_no_events_fail_every_shard(self):
        self.assertEqual(len(corpus_replay.check([])), len(corpus_replay.SHARDS))

    def test_other_packages_and_other_roots_are_ignored(self):
        stream = complete() + [
            {"Package": "example/other", "Test": "TestCorpus01", "Action": "skip"},
            {"Package": PKG, "Test": "TestCorpusInventory", "Action": "skip"},
        ]
        self.assertEqual(corpus_replay.check(stream), [])

    def test_main_reads_shard_and_other_event_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            shards, other = Path(tmp, "shards"), Path(tmp, "other")
            (shards / "linux-test-shard-0").mkdir(parents=True)
            other.mkdir()
            events = complete()
            half = len(events) // 2
            Path(shards, "linux-test-shard-0", "shard-events.jsonl").write_text(
                "".join(json.dumps(e) + "\n" for e in events[:half]) + "not json\n"
            )
            # A per-package copy of the same events is not read twice.
            Path(shards, "linux-test-shard-0", "01-corpus.jsonl").write_text(
                "".join(json.dumps(e) + "\n" for e in events[:half])
            )
            Path(other, "other-events.jsonl").write_text("".join(json.dumps(e) + "\n" for e in events[half:]))
            self.assertEqual(corpus_replay.main(["--shard-results", str(shards), "--other-results", str(other)]), 0)
            Path(other, "other-events.jsonl").write_text("")
            self.assertEqual(corpus_replay.main(["--shard-results", str(shards), "--other-results", str(other)]), 1)


if __name__ == "__main__":
    unittest.main()
