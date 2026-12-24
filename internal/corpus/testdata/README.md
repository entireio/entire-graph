# Fixture corpus

About 1,800 small fixtures (1,753 distinct), each a few files that exercise
one behaviour of the graph: a call shape, an import form, a declaration kind,
an ignore rule. `TestCorpus00` to `TestCorpus15` in `../shards_test.go` replay
every one of them in `go test`, and so in `mise run check` and CI.

- `cases/NAME.fixture`: fixtures named for the behaviour they show.
- `corpus/case-NNNN.fixture`: fixtures without descriptions.

Each fixture is one archive (format in `../archive.go`), not a directory, so
that its own `.gitignore` and `.graphignore` files, file names Windows cannot
create and non-UTF-8 files neither affect this repository nor break a
checkout.

For every fixture the test writes the files into a temporary directory,
commits them as the one commit of a new Git repository, builds the
committed-tree snapshot with the full profile and renders it as text: totals,
warnings and partial failures, files, external endpoints, symbols and
relations, closed by a digest of every field of those records, so a change to
a field not spelled out line by line (a relation's reason or evidence) fails
too. That text must equal `NAME.golden`. A fixture with its own
`.gitignore` or `.gitattributes` is committed by Git, so those rules decide
what the commit holds; any other is written straight to the object store,
which `TestWriteRepoMatchesGit` checks yields the tree Git would commit.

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
fixture's test name is `TestCorpusNN/<fixture>`.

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

## Adding fixtures

Put each new fixture in its own directory under one parent and pack them:

    ENTIRE_GRAPH_RUST_BINARY="$PWD/standalone-graph" \
      go test ./internal/corpus -run 'TestCorpus00/^$' -pack /path/to/parent -pack-into cases

then generate their golden files with `-update` as above. The test fails
rather than record anything when the companion is missing.
