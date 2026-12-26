Each worker-order test in `internal/sem` records its stream in its own
sorted expectation, `testdata/streams/<test name>/<profile>.ndjson`, without
the identity revision and the other header fields that describe the provider
build, so a revision bump changes no expectation. `mise run update:streams`
regenerates them. A passing run fails on an expectation that a test it ran in
full did not read, and on one whose test no test file declares; a test that
the platform does not build leaves its expectations alone.
