package sem

import (
	"crypto/sha256"
	"encoding/binary"
	"fmt"
	"io"
	"os"

	"github.com/entireio/entire-graph/internal/testenv"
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
func writeCacheEngine(writer io.Writer, digest func() ([]byte, error)) error {
	if digest == nil {
		digest = cacheEngineDigest
	}
	value, err := digest()
	if err != nil {
		return err
	}
	if value != nil {
		writeCacheKeyField(writer, "rust-engine-sha256", value)
	}
	return nil
}

// Use the selected companion's bytes so replacing it in place invalidates
// its caches even if its size and timestamps are unchanged.
func cacheEngineDigest() ([]byte, error) {
	if digest := pinnedCompanionDigest(); digest != nil {
		return digest, nil
	}
	path, err := rustEnginePath()
	if err != nil || path == "" {
		return nil, err
	}
	// Only TestMain can register a private copy. The original path and
	// every explicit replacement still take the full hashing path.
	if digest := testenv.CompanionDigest(path); digest != nil {
		return digest, nil
	}
	file, err := os.Open(path)
	if err != nil {
		return nil, fmt.Errorf("open Rust graph engine for cache key: %w", err)
	}
	defer file.Close()
	digest := sha256.New()
	if _, err := io.Copy(digest, file); err != nil {
		return nil, fmt.Errorf("hash Rust graph engine for cache key: %w", err)
	}
	return digest.Sum(nil), nil
}
