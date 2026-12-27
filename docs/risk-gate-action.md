# Risk gate: fail a pull request on change impact

`entire graph risk` can act as a CI gate. Two flags set thresholds, an exit
status reports the verdict, and `--format markdown` writes a summary for a
pull-request comment. The GitHub Action in this repository (`action.yml`) runs
the gate from a prebuilt release binary and keeps one summary comment up to
date on every push.

## The command

```sh
entire graph risk --base "$BASE" --head HEAD --fail-on high --max-dependents 20 --format markdown
```

| Flag | Fails the gate when |
| --- | --- |
| `--fail-on low\|medium\|high` | The overall risk is at or above the level. Levels order `low` < `medium` < `high`. |
| `--max-dependents N` | An analyzed entity has more than `N` graph dependents: the production direct callers plus the distinct production symbols that use it as a type (JSON `incoming_type_consumers`), as the graph resolved them. Types the entity itself uses and test code are not counted, including test helpers that only scope marks as tests, such as a function in a Rust `#[cfg(test)]` module. The Markdown table shows this count as "Used as a type by". Each entity's evidence also gives the two-way type-relation count that its inference and level use. This is not the diff's short-name `dependents_count`, which collides on common names. |

The command always writes the whole report first, then exits:

| Exit | Meaning |
| --- | --- |
| 0 | No threshold was exceeded (or no gate flag was given). |
| 1 | Error: bad arguments, an unknown revision, a failed build. |
| 5 | Threshold exceeded. stderr names the first reason. |

The full table, shared with the other commands, is in
[Exit status](commands.md#exit-status).

The gate judges only what the report measured. It does not guess, and it
names what it left out as gate notes (JSON `gate.notes`):

- A change reported as `NOT ASSESSED` (nothing the graph can judge, such as an
  empty range or a change only in inventory-only languages) never meets
  `--fail-on`.
- An entity the graph did not resolve in the current snapshot, such as a
  removal, has no dependent count for `--max-dependents`; JSON marks it
  `graph_resolved: false`, so a missing count is not read as zero. Its level still
  counts toward `--fail-on`, and a removal or signature change is at least
  `medium`.
- Entities beyond `--max-entities` (default 5 for the command, 20 for the
  action) are not judged. Raise the cap for a large change.

Graph evidence is read from the checked-out commit, so `--head` must be the
commit that is checked out. Otherwise the report omits callers and type
consumers and says so.

`--repo` must name the checkout root; subdirectories are rejected with exit 1
before building a snapshot. When `--repo` is omitted inside a subdirectory, the
CLI analyzes the whole checkout with root-relative paths.

With a gate flag, JSON output carries a `gate` object: `fail_on`,
`max_dependents`, `failed`, `reasons` and `notes`. Without one, the JSON is
unchanged.

`--format markdown` escapes every value read from the repository, so a symbol
name cannot inject Markdown, HTML or an @mention. It keeps the body under
60,000 bytes, below GitHub's comment limit, and cuts only between sections.

## The GitHub Action

```yaml
on: pull_request

permissions:
  contents: read
  pull-requests: write   # to write the summary comment

# One run per pull request at a time, so two pushes in quick succession do
# not race on the comment. (If runs overlap anyway, the action keeps the
# oldest marked comment and deletes the duplicate it created.)
concurrency:
  group: risk-gate-${{ github.event.pull_request.number }}
  cancel-in-progress: true

jobs:
  risk:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v5
        with:
          fetch-depth: 2
      - uses: entireio/entire-graph@v0.7.0   # a release tag picks the matching binary
        with:
          fail-on: high
          max-dependents: "20"
```

On a `pull_request` event, `actions/checkout` checks out the merge of the pull
request into its base. The action compares that commit with the pull
request's base commit, so the gate sees exactly the pull request's change, and
graph evidence comes from the checked-out tree. If the base commit is missing
from a shallow clone, the action fetches that one commit. To check out the
pull request's own head instead, use `fetch-depth: 0`, `head` set to the head
commit and `merge-base: "true"`.

The action:

1. Downloads the release archive for the runner from this repository's
   GitHub releases and verifies it against the release's `checksums.txt`. By
   default it uses the tag the action was referenced at, when that is a
   release tag. Pinned to a commit or a branch, the action needs `version`
   and fails without it rather than download a moving latest release:

   ```yaml
   - uses: entireio/entire-graph@<commit-sha>
     with:
       version: v0.7.0
   ```

   `binary` uses a binary already on the runner instead. Linux and macOS
   runners are supported. A release without `risk --fail-on` is refused with
   a message that names the `version` input.
2. Runs `entire graph risk --format markdown` with the thresholds and appends
   the summary to the job summary.
3. Creates or updates one comment on the pull request. The comment starts
   with the marker `<!-- entire-graph-risk-gate:<comment-key> -->`. On the
   next push the action edits that comment in place, and it edits only a
   comment by `comment-author` (default `github-actions[bot]`). When two runs
   overlap and both create one, each keeps the oldest marked comment and
   deletes the newer one it created. A pull request
   from a fork gets a read-only token, so the comment fails with a warning and
   the summary stays in the job summary.
4. Fails the job when the gate failed (exit 5) or the command failed.

| Input | Default | Purpose |
| --- | --- | --- |
| `fail-on` | `high` | Level gate; empty turns it off |
| `max-dependents` | empty (off) | Dependent gate |
| `max-entities` | `20` | Entities to analyze |
| `base` | the pull request's base commit | Base revision |
| `head` | `HEAD` | Head revision; must be the checked-out commit |
| `merge-base` | `false` | Compare with the merge base of base and head |
| `repo` | `.` | Checkout root path (subdirectories are rejected with exit 1 before building a snapshot) |
| `version` | the action's tag when it is a release tag; required otherwise | Release to download |
| `binary` | empty | Use this `entire-graph` (with `standalone-graph` beside it) instead of downloading |
| `comment` | `true` | Write the pull-request comment |
| `comment-key` | `default` | Separates the comments of several gates |
| `comment-author` | `github-actions[bot]` | Only this author's marked comment is edited |
| `pr-number` | the triggering pull request | Pull request to comment on |
| `github-token` | `github.token` | Download and comment token |
| `api-url` | `github.api_url` | REST API URL (https, or http to a loopback host for tests) |

Outputs: `exit-code`, `result` (`passed`, `failed` or `error`),
`summary-file` and `comment-id`.

Graph analysis itself stays local and sends nothing. The network traffic
comes from the action: the release download and the comment, both to the
GitHub API with the token you pass.

## How it is tested

`.github/workflows/risk-gate.yml` runs the action on Linux and macOS against a
fixture pull request built on disk by `action/testdata/make-fixture.sh`. It
uses this commit's binaries instead of a release download, and a local mock
of the GitHub API (`action/testdata/mock_github.py`):

- Push 1 re-signs a function with six production callers. The gate must
  report HIGH, exit 5, fail the step and create one comment.
- Push 2 restores it and edits an uncalled function. The gate must report
  LOW, pass, and update the same comment in place: still one comment, and the
  same ID.
- As a control, an unresolvable base must fail the step as an error and leave
  the comment alone.

A separate job installs the newest published release through the action's
download and checksum path. `action/comment_test.py` covers the comment
lookup: pagination, the marker on the first line, the comment key, other
authors' comments, overlapping runs, a bad token, and refusing to send the
token in clear text.
