package sem

import (
	"encoding/binary"
	"io"
)

// writeCacheKeyField writes an unambiguous typed field. Both the tag and value
// are length-prefixed, so attacker-controlled bytes (including NULs and bytes
// that look like later fields) cannot cross a serialization boundary.
func writeCacheKeyField(writer io.Writer, tag string, value []byte) {
	var length [8]byte
	binary.BigEndian.PutUint64(length[:], uint64(len(tag)))
	_, _ = writer.Write(length[:])
	_, _ = io.WriteString(writer, tag)
	binary.BigEndian.PutUint64(length[:], uint64(len(value)))
	_, _ = writer.Write(length[:])
	_, _ = writer.Write(value)
}

func writeCacheKeyString(writer io.Writer, tag, value string) {
	writeCacheKeyField(writer, tag, []byte(value))
}

// Keep the existing Go key byte-for-byte. During the Rust rollout, a hit
// must exercise the selected producer's data, including derived snapshots,
// SQLite sidecars and the status line's memoized paths to those entries.
// Bump the Rust revision when only the companion's semantics change.
func writeCacheEngine(writer io.Writer) error {
	path, err := rustEnginePath()
	if err != nil {
		return err
	}
	if path != "" {
		// v3 includes wrapper spans, Vue scripts and merged flow evidence.
		writeCacheKeyString(writer, "engine", "rust-provider-v3")
	}
	return nil
}
