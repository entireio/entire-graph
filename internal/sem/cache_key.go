package sem

import (
	"crypto/sha256"
	"encoding/binary"
	"fmt"
	"io"
	"os"
	"strings"
)

var companionDigestForTest func(string) []byte

// SetCompanionDigestForTest lets the CLI and sem test binaries recognize
// their own read-only copy. Only call it in TestMain before starting tests.
// Production builds leave the hook nil and never import the test harness.
func SetCompanionDigestForTest(lookup func(string) []byte) {
	companionDigestForTest = lookup
}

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

// The engine terms of every cache key (search snapshot and everything derived
// from it, provider records, extraction pack, status-line head key) follow ONE
// rule:
//
//	A released engine's output for a language may change only together with
//	that language's identity revision or the core revision
//	(internal/identity/revisions). Development builds are isolated by their
//	binary.
//
// So every key names the engine that wrote the entry (a Rust key carries
// "engine: rust"; the frozen Go engine's keys carry no engine term, as they
// always have), and the two never share an entry. A release keys on that name alone:
// the identity revisions in the keys separate its output from another
// release's, and a bump of one language moves only what that language
// produced. Any other Rust engine (a development or CI build of the host, or
// an ENTIRE_GRAPH_RUST_BINARY override) also keys on the companion's bytes, so
// iterating on the engine without bumping a revision is never served a stale
// entry. A change to how the host stores what the engine wrote (an extraction
// frame's layout, a snapshot's encoding) bumps that cache's layout version,
// which names its directory. See releaseEngine for what counts as a release.
//
// Why a release leaves the companion's bytes out: with them in the key, every
// release would discard every cache, and a bump of one language could not
// keep the other languages' caches for any real build. The accepted cost is
// that a release whose engine output for a language changed without a bump of
// that language or of core serves users who upgrade the previous release's
// entries for that language's files. What guards the rule today: the
// merge-base comparison on every pull request (merge-base compare, mise run
// compare:merge-base) lists every corpus record a change adds, removes or
// alters, so reviewers see an output change and require the bump; nightlies
// and every other build of main key on their binary (isReleaseVersion), so
// only a release depends on the rule; and release scoping
// (tools/releasescoping) proves with real release builds that the keys move
// as stated.
func writeCacheEngine(writer io.Writer, digest func() ([]byte, error)) error {
	if err := writeNextRoute(writer); err != nil {
		return err
	}
	return writeEngineIdentity(writer, digest)
}

func writeEngineIdentity(writer io.Writer, digest func() ([]byte, error)) error {
	if err := writeExtensionAliasesKey(writer); err != nil {
		return err
	}
	if digest == nil {
		digest = cacheEngineDigest
	}
	value, err := digest()
	if err != nil {
		return err
	}
	// The frozen Go engine's term is its absence, which keeps its keys byte
	// for byte; every Rust key names its engine.
	if selectedGraphEngine() == "rust" {
		writeCacheKeyString(writer, "engine", "rust")
	}
	if value != nil {
		writeCacheKeyField(writer, "rust-engine-sha256", value)
	}
	return nil
}

func writeExtensionAliasesKey(w io.Writer) error {
	aliases := configuredAliases(RustEngineEnabled)
	if aliases.key != "" {
		writeCacheKeyString(w, "extension-aliases", aliases.key)
	}
	return aliases.err
}

// buildVersion is the version stamped into this host (main.version), recorded
// by SetBuildVersion. Only the entry point records it; tests and library use
// leave it empty, which is a development build.
var buildVersion string

// SetBuildVersion records the version stamped into this executable. Call it
// once, before any command runs.
func SetBuildVersion(version string) { buildVersion = version }

// releaseEngine reports whether the caches are keyed by the engine's name
// alone (see writeCacheEngine). That holds for a release host running the
// companion it bundles: the host's version is a release version, and the
// companion is the bundled one whose digest the host carries
// (pinnedCompanionDigest: Rust engine, no ENTIRE_GRAPH_RUST_BINARY override).
func releaseEngine() bool {
	// The experimental core is never release-scoped. Its identity follows
	// the exact companion, even when bundled by a stamped release host.
	return pinnedCompanionDigest() != nil && isReleaseVersion(buildVersion) && !nextRequested()
}

// isReleaseVersion reports whether version is one the release workflow stamps
// from a release tag: v<major>.<minor>.<patch>, optionally followed by a
// pre-release of dot-separated alphanumeric identifiers (v2.3.4-rc.1).
// Everything else is a development version: "dev" (unstamped), v0.0.0-ci (a
// CI build of a branch), what git describe gives off a tag
// (<tag>-<n>-g<commit>, with -dirty for local edits), which the hyphens in it
// rule out, and a nightly (v0.6.1-nightly.202612250610.6b8702750).
//
// A nightly is built by the same release workflow, but the nightly workflow
// tags whatever main holds each day, and main takes engine changes most days,
// most of them without a revision bump. The rule in
// writeCacheEngine binds releases, which are cut deliberately; a nightly keys
// on its companion's bytes like any other build of main, so a day's engine
// change is never served the previous day's caches.
func isReleaseVersion(version string) bool {
	rest, ok := strings.CutPrefix(version, "v")
	if !ok {
		return false
	}
	core, pre, hasPre := strings.Cut(rest, "-")
	numbers := strings.Split(core, ".")
	if len(numbers) != 3 || core == "0.0.0" {
		return false
	}
	for _, number := range numbers {
		if !decimalIdentifier(number) {
			return false
		}
	}
	if !hasPre {
		return true
	}
	if pre == "dirty" {
		// git describe --dirty at a tag, with local edits.
		return false
	}
	identifiers := strings.Split(pre, ".")
	if identifiers[0] == "nightly" {
		return false
	}
	for _, identifier := range identifiers {
		if identifier == "" || strings.IndexFunc(identifier, func(r rune) bool {
			return !('0' <= r && r <= '9' || 'a' <= r && r <= 'z' || 'A' <= r && r <= 'Z')
		}) >= 0 {
			return false
		}
	}
	return true
}

func decimalIdentifier(value string) bool {
	if value == "" || len(value) > 1 && value[0] == '0' {
		return false
	}
	for _, r := range value {
		if r < '0' || r > '9' {
			return false
		}
	}
	return true
}

// cacheEngineDigest is the companion term of a development build's keys (nil
// for a release and for the Go engine). Use the selected companion's bytes so
// replacing it in place invalidates its caches even if its size and
// timestamps are unchanged.
func cacheEngineDigest() ([]byte, error) {
	if digest := pinnedCompanionDigest(); digest != nil {
		if releaseEngine() {
			return nil, nil
		}
		return digest, nil
	}
	path, err := rustEnginePath()
	if err != nil || path == "" {
		return nil, err
	}
	// Only TestMain can register a private copy. The original path and
	// every explicit replacement still take the full hashing path.
	if companionDigestForTest != nil {
		if digest := companionDigestForTest(path); digest != nil {
			return digest, nil
		}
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
