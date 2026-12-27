#!/usr/bin/env python3
"""A local stand-in for the GitHub issue-comment API, for testing comment.py
and the action end to end without touching a real pull request.

It serves GET (paginated) and POST on /repos/<owner>/<name>/issues/<n>/comments
and PATCH and DELETE on /repos/<owner>/<name>/issues/comments/<id>, answers 401 without
the expected token, and writes its state (comments and the request log) to a
JSON file before sending each response. Run as a script it listens on 127.0.0.1 and
writes its URL to --url-file.
"""

import argparse
import json
import os
import re
import threading
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LIST = re.compile(r"/repos/([^/]+/[^/]+)/issues/(\d+)/comments")
ONE = re.compile(r"/repos/([^/]+/[^/]+)/issues/comments/(\d+)")


class State:
    def __init__(self, token, path=None, comments=None):
        self.token = token
        self.path = path
        self.comments = list(comments or [])
        self.requests = []
        self.next_id = 1000 + len(self.comments)
        self.lock = threading.Lock()

    def save(self):
        if self.path:
            partial = f"{self.path}.partial"
            with open(partial, "w", encoding="utf-8") as handle:
                json.dump({"comments": self.comments, "requests": self.requests}, handle, indent=2)
            os.replace(partial, self.path)


def make_handler(state):
    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def reply(self, status, payload):
            # The workflow can read the file as soon as the client returns.
            state.save()
            data = json.dumps(payload).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def body(self):
            length = int(self.headers.get("Content-Length") or 0)
            return json.loads(self.rfile.read(length) or b"{}")

        def handle_any(self, method):
            url = urllib.parse.urlsplit(self.path)
            with state.lock:
                state.requests.append({"method": method, "path": url.path})
                try:
                    if self.headers.get("Authorization") != f"Bearer {state.token}":
                        return self.reply(401, {"message": "Bad credentials"})
                    match = LIST.fullmatch(url.path)
                    if match and method == "GET":
                        query = urllib.parse.parse_qs(url.query)
                        per_page = int(query.get("per_page", ["30"])[0])
                        page = int(query.get("page", ["1"])[0])
                        mine = [c for c in state.comments if c["issue"] == int(match.group(2))]
                        return self.reply(200, mine[(page - 1) * per_page:page * per_page])
                    if match and method == "POST":
                        comment = {"id": state.next_id, "issue": int(match.group(2)), "user": {"login": "github-actions[bot]"}, "body": self.body()["body"]}
                        state.next_id += 1
                        state.comments.append(comment)
                        return self.reply(201, comment)
                    match = ONE.fullmatch(url.path)
                    if match and method == "DELETE":
                        kept = [c for c in state.comments if c["id"] != int(match.group(2))]
                        if len(kept) == len(state.comments):
                            return self.reply(404, {"message": "Not Found"})
                        state.comments = kept
                        state.save()
                        self.send_response(204)
                        self.send_header("Content-Length", "0")
                        self.end_headers()
                        return None
                    if match and method == "PATCH":
                        for comment in state.comments:
                            if comment["id"] == int(match.group(2)):
                                comment["body"] = self.body()["body"]
                                return self.reply(200, comment)
                        return self.reply(404, {"message": "Not Found"})
                    return self.reply(404, {"message": "Not Found"})
                except Exception:
                    state.save()
                    raise

        def do_GET(self):
            self.handle_any("GET")

        def do_POST(self):
            self.handle_any("POST")

        def do_PATCH(self):
            self.handle_any("PATCH")

        def do_DELETE(self):
            self.handle_any("DELETE")

    return Handler


def serve(state):
    """Start a server on a free loopback port; returns (server, url)."""
    server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(state))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--state", required=True)
    parser.add_argument("--url-file", required=True)
    parser.add_argument("--token", required=True)
    args = parser.parse_args()
    state = State(args.token, args.state)
    state.save()
    server = ThreadingHTTPServer(("127.0.0.1", 0), make_handler(state))
    # Write then rename, so a reader never sees a partial URL.
    partial = args.url_file + ".partial"
    with open(partial, "w", encoding="utf-8") as handle:
        handle.write(f"http://127.0.0.1:{server.server_address[1]}")
    os.replace(partial, args.url_file)
    server.serve_forever()


if __name__ == "__main__":
    main()
