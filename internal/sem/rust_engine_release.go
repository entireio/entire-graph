//go:build graph_release

package sem

import (
	_ "embed"
	"sync"
)

// The overlay supplies a compressed fallback and the digest of the original
// executable. The index installer may extract only the Go host.
//
//go:embed standalone-graph.bin.zst
var bundledZstd []byte

//go:embed standalone-graph.sha256
var bundledDigest []byte

func init() {
	releaseDigest = bundledDigest
	releaseCompanion = sync.OnceValues(func() (string, error) {
		sibling, err := companionSibling()
		if err != nil {
			return "", err
		}
		return installBundledCore(sibling, bundledZstd, bundledDigest)
	})
}
