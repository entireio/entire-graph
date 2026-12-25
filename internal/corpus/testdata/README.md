# Fixture corpus

About 1,800 small fixtures (1,758 distinct), each a few files that exercise
one behaviour of the graph: a call shape, an import form, a declaration kind,
an ignore rule. `TestCorpus00` to `TestCorpus15` in `../shards_test.go` replay
every one of them in `go test`, and so in `mise run check` (inside the plain
suite, task `test`) and in CI, where `internal/corpus` is a heavy package
sharded on Linux, Windows and macOS. They skip under `-race` and with
`ENTIRE_GRAPH_SKIP_CORPUS=1`. A skip cannot drop the corpus silently in CI:
with `CI=true` it fails unless the job names who replays the corpus instead
(`ENTIRE_GRAPH_CORPUS_REPLAYED_BY`); each shard fails unless it replayed every
fixture assigned to it; and each target's required aggregate check runs
`tools/ci-bench/windows-production/corpus_replay.py`, which requires all 16
shards to have passed rather than skipped.

- `cases/NAME.fixture`: fixtures named for the behaviour they show.
- `corpus/case-NNNN.fixture`: fixtures without descriptions.

Each fixture is one archive (format in `../archive.go`), not a directory, so
that its own `.gitignore` and `.graphignore` files, file names Windows cannot
create and non-UTF-8 files neither affect this repository nor break a
checkout.

For every fixture the test writes the files into a temporary directory,
builds its snapshot with the full profile and renders it as text: totals,
warnings and partial failures, files, external endpoints, symbols and
relations, closed by a digest of every field of those records, so a change to
a field not spelled out line by line (a relation's reason or evidence) fails
too. That text must equal `NAME.golden`.

The goldens are the committed-tree output: the files committed as the one
commit of a new repository. Most fixtures are replayed faster, from the plain
directory with no repository, which costs one companion start instead of nine
Git commands as well; the output is the same apart from the worktree marker
warning, which is dropped. `TestPlainPathMatchesGitPath` replays every
`cases/` fixture and a fixed hash-chosen sample through both paths and
requires identical text. Fixtures with `.gitignore` or `.gitattributes`
files, or with a directory the working-tree walk skips when untracked
(`dist/`, `build/`, `.venv/` and the like), stay on the Git path. There,
fixtures with `.gitignore` ask Git once which files its rules leave and
commit those; any other is written straight to a single pack
(`TestWriteRepoMatchesGit` checks both against Git). To replay every fixture
on the Git path, set `ENTIRE_GRAPH_CORPUS_GIT_PATH=1`; the nightly workflow
does. `-update` always records on the Git path, and so does every fixture
when the temporary directory lies inside a Git repository. A plain-path
mismatch whose Git path still matches the golden fails with a message naming
the harness, and `TestUntrackedSkippedDirsCoverTheProvider` keeps the list of
directories that force the Git path in step with the provider.

## When a golden file differs

A golden file is the reviewed baseline, not a claim that the output is right.
When a change alters a fixture's output the test fails and prints the lines
that differ. Review them. If the new output is intended, regenerate with the
companion the change builds (`mise run build:rust`):

    ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" \
      go test ./internal/corpus -run 'TestCorpus[0-9]+/corpus/case-0042$' -update

Use `-run 'TestCorpus[0-9]+'` to regenerate every golden file, and commit the
goldens together with the change that moved them. The corpus is split into the
top-level tests `TestCorpus00` to `TestCorpus15`, one per CI shard, so a
fixture's test name is `TestCorpusNN/<fixture>`. In one process the shards run
in parallel and share one bound on concurrent builds.

## Aliases

`aliases.txt` lists fixtures of the corpus that are byte-identical to a
stored one, as `<alias> <stored fixture>`. They are stored and replayed once;
`TestStoredFixturesAreDistinct` refuses a second identical archive and
`TestCorpusInventory` checks that stored fixtures and aliases together name
the whole corpus.

## Known gaps

Where a fixture's recorded output is plainly wrong, `NAME.gap` beside the
golden says what is wrong and what correct output would show. The golden still
records the current, wrong output, so a change to it is noticed either way. A
change that fixes the gap updates the golden and deletes the `.gap` file.

Each note ends with check lines that tie it to the golden:

    check: shows CALLS Python:use.py:function:a -> Python:svc.py:function:helper
    check: lacks INHERITS Ruby:lib/a.rb:class:Kid -> Ruby:lib/a.rb:class:Base

`shows` needs a golden line starting with the prefix (the wrong output);
`lacks` needs none (the line a fix would add). `TestGapNotesStillHold` fails
when a check stops holding after `-update`, and a note without check lines
fails at once. A `shows` check notices any fix that removes the wrong line. A
`lacks` check notices a fix only if it adds the line as named; a fix that
spells it differently (another kind, name or signature suffix) leaves the
note in place, so review `.gap` notes of fixtures whose golden changed.

## Adding fixtures

Put each new fixture in its own directory under one parent and pack them:

    ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" \
      go test ./internal/corpus -run 'TestCorpus00/^$' -pack /path/to/parent -pack-into cases

then generate their golden files with `-update` as above. The test fails
rather than record anything when the companion is missing.
