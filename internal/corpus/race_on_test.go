//go:build race

package corpus_test

// raceEnabled reports a -race build. The corpus shards skip the slower
// race build. Both test:local and the plain suite (test) replay them.
const raceEnabled = true
