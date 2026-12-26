//go:build race

package corpus_test

// raceEnabled reports a -race build. The corpus checks output, not
// concurrency, and under -race it takes several times longer, so its shards
// skip there; mise run check replays it in the plain suite (task test).
const raceEnabled = true
