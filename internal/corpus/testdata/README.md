# Fixture corpus

About 1,800 small fixtures, each a few files that exercise one behaviour of
the graph: a call shape, an import form, a declaration kind, an ignore rule.
`TestCorpus` in `../corpus_test.go` replays every one of them in `go test`, and
so in `mise run check` and CI.

- `cases/NAME.fixture`: fixtures named for the behaviour they show.
- `corpus/case-NNNN.fixture`: fixtures without descriptions.

Each fixture is one archive (format in `../archive.go`), not a directory, so
that its own `.gitignore` and `.graphignore` files, file names Windows cannot
create and non-UTF-8 files neither affect this repository nor break a
checkout.

For every fixture the test writes the files into a temporary directory,
commits them to a new Git repository (so the fixture's `.gitignore` decides
what is committed), builds the committed-tree snapshot with the full profile
and renders it as text: totals, warnings and partial failures, files, symbols
and relations. That text must equal `NAME.golden`.

## When a golden file differs

A golden file is the reviewed baseline, not a claim that the output is right.
When a change alters a fixture's output the test fails and prints the lines
that differ. Review them. If the new output is intended, regenerate:

    go test ./internal/corpus -run 'TestCorpus/corpus/case-0042$' -update

Leave out the pattern after `TestCorpus` to regenerate every golden file, and
commit the goldens together with the change that moved them.

## Known gaps

Where a fixture's recorded output is plainly wrong, `NAME.gap` beside the
golden says what is wrong and what correct output would show. The golden still
records the current, wrong output, so a change to it is noticed either way. A
change that fixes the gap updates the golden and deletes the `.gap` file.

## Adding fixtures

Put each new fixture in its own directory under one parent and pack them:

    go test ./internal/corpus -run 'TestCorpus/^$' -pack /path/to/parent -pack-into cases

then generate their golden files with `-update` as above.
