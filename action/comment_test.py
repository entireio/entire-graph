"""Tests for comment.py against the local mock GitHub API.

Run: python3 -m unittest discover -s action -p '*_test.py'
"""

import json
import os
import sys
import tempfile
import unittest
import urllib.error
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "testdata"))

import comment  # noqa: E402
import mock_github  # noqa: E402


class UpsertTest(unittest.TestCase):
    def start(self, comments=None):
        self.state = mock_github.State("test-token", comments=comments)
        server, self.url = mock_github.serve(self.state)
        self.addCleanup(server.shutdown)
        return comment.GitHub(self.url, "test-token")

    def methods(self):
        return [r["method"] for r in self.state.requests]

    def test_first_run_creates_and_second_run_updates_in_place(self):
        github = self.start()
        action, first = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "first push")
        self.assertEqual(action, "created")
        action, second = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "second push")
        self.assertEqual((action, second), ("updated", first))
        self.assertEqual(len(self.state.comments), 1)
        self.assertEqual(self.state.comments[0]["body"], comment.marker("default") + "\nsecond push")
        self.assertEqual(self.methods(), ["GET", "POST", "GET", "GET", "PATCH"])

    def test_mock_keeps_previous_state_readable_during_save(self):
        with tempfile.TemporaryDirectory() as directory:
            state = mock_github.State("test-token", os.path.join(directory, "state.json"))
            state.save()
            state.requests.append({"method": "GET", "path": "/repos/o/r/issues/7/comments"})
            dump = json.dump
            observed = []

            # Read after the writer opens its destination, before it writes any JSON.
            def observe_write(*args, **kwargs):
                with open(state.path, encoding="utf-8") as reader:
                    observed.append(reader.read())
                dump(*args, **kwargs)

            with mock.patch.object(json, "dump", observe_write):
                state.save()
            self.assertEqual([json.loads(text) for text in observed], [{"comments": [], "requests": []}])
            with open(state.path, encoding="utf-8") as reader:
                self.assertEqual(json.load(reader), {"comments": [], "requests": state.requests})

    def test_mock_publishes_state_before_each_response(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        state = mock_github.State("test-token", os.path.join(directory.name, "state.json"))
        state.save()
        server, url = mock_github.serve(state)
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        published = []

        # Observe the file just before headers leave the server. Reading it
        # after the client returns would race a late save and usually pass.
        class ObserveReply(server.RequestHandlerClass):
            def end_headers(self):
                with open(state.path, encoding="utf-8") as handle:
                    published.append(json.load(handle))
                super().end_headers()

        server.RequestHandlerClass = ObserveReply
        github = comment.GitHub(url, "test-token")
        created = github.request("POST", "/repos/o/r/issues/7/comments", {"body": "first"})
        github.request("GET", "/repos/o/r/issues/7/comments")
        path = f"/repos/o/r/issues/comments/{created['id']}"
        github.request("PATCH", path, {"body": "second"})
        github.request("DELETE", path)
        self.assertEqual([s["requests"] for s in published], [state.requests[:i] for i in range(1, 5)])
        self.assertEqual([[c["body"] for c in s["comments"]] for s in published],
                         [["first"], ["first"], ["second"], []])

    def test_overlapping_runs_leave_one_comment(self):
        # Run B created a comment while run A was between its lookup and its
        # POST: A must move its summary to B's older comment and delete its own.
        github = self.start()
        real_post = github.request

        def racing(method, path, body=None):
            if method == "POST" and not self.state.comments:
                real_post("POST", path, {"body": comment.marker("default") + "\nrun B"})
            return real_post(method, path, body)

        github.request = racing
        action, comment_id = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "run A")
        self.assertEqual(len(self.state.comments), 1)
        self.assertEqual((action, comment_id), ("updated", self.state.comments[0]["id"]))
        self.assertEqual(self.state.comments[0]["body"], comment.marker("default") + "\nrun A")
        self.assertIn("DELETE", self.methods())

    def test_never_edits_a_marked_comment_by_someone_else(self):
        planted = {"id": 1, "issue": 7, "user": {"login": "someone"}, "body": comment.marker("default") + "\nplanted"}
        github = self.start([planted])
        action, _ = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "summary")
        self.assertEqual(action, "created")
        self.assertEqual(planted["body"], comment.marker("default") + "\nplanted")
        self.assertEqual(len(self.state.comments), 2)

    def test_marker_must_be_the_first_line_and_match_the_key(self):
        quoted = {"id": 1, "issue": 7, "user": {"login": "github-actions[bot]"}, "body": "> " + comment.marker("default")}
        other_key = {"id": 2, "issue": 7, "user": {"login": "github-actions[bot]"}, "body": comment.marker("lint") + "\nx"}
        other_pr = {"id": 3, "issue": 8, "user": {"login": "github-actions[bot]"}, "body": comment.marker("default") + "\nx"}
        github = self.start([quoted, other_key, other_pr])
        action, _ = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "summary")
        self.assertEqual(action, "created")
        self.assertEqual([c["body"] for c in (quoted, other_key, other_pr)], ["> " + comment.marker("default"), comment.marker("lint") + "\nx", comment.marker("default") + "\nx"])

    def test_finds_the_marked_comment_past_the_first_page(self):
        filler = [{"id": i, "issue": 7, "user": {"login": "reviewer"}, "body": "chatter"} for i in range(1, 151)]
        mine = {"id": 999, "issue": 7, "user": {"login": "github-actions[bot]"}, "body": comment.marker("default") + "\nold"}
        github = self.start(filler + [mine])
        action, comment_id = comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "new")
        self.assertEqual((action, comment_id), ("updated", 999))
        self.assertEqual(mine["body"], comment.marker("default") + "\nnew")

    def test_bad_token_fails(self):
        self.start()
        github = comment.GitHub(self.url, "wrong-token")
        with self.assertRaises(urllib.error.HTTPError) as caught:
            comment.upsert(github, "o/r", 7, "default", "github-actions[bot]", "summary")
        self.assertEqual(caught.exception.code, 401)
        caught.exception.close()
        self.assertEqual(self.state.comments, [])


class InputTest(unittest.TestCase):
    def test_refuses_clear_text_to_a_remote_host(self):
        for url in ("http://api.example.invalid", "ftp://127.0.0.1", "file:///etc/passwd", "https://"):
            with self.assertRaises(ValueError):
                comment.check_api_url(url)
        for url in ("https://api.github.com", "http://127.0.0.1:8080", "http://localhost:1", "http://[::1]:2"):
            comment.check_api_url(url)

    def test_main_rejects_unsafe_inputs(self):
        with tempfile.NamedTemporaryFile("w", suffix=".md", delete=False) as handle:
            handle.write("x")
        self.addCleanup(os.unlink, handle.name)
        base = {"GITHUB_TOKEN": "t", "INPUT_REPOSITORY": "o/r", "INPUT_PR_NUMBER": "7", "INPUT_COMMENT_KEY": "default", "SUMMARY_FILE": handle.name, "INPUT_API_URL": "http://127.0.0.1:9"}
        for override in ({"INPUT_COMMENT_KEY": "a -->"}, {"INPUT_REPOSITORY": "o/r/../x"}, {"INPUT_PR_NUMBER": "7;1"}):
            env = dict(base, **override)
            saved = dict(os.environ)
            os.environ.clear()
            os.environ.update(env)
            try:
                with self.assertRaises(ValueError):
                    comment.main()
            finally:
                os.environ.clear()
                os.environ.update(saved)


if __name__ == "__main__":
    unittest.main()
