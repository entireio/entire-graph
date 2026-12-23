//go:build graph_release

package sem

import (
	_ "embed"
	"sync"
)

// The overlay supplies both files from the same native build. The index
// installer may extract only the Go host.
//
//go:embed standalone-graph.bin
var bundledCore []byte

//go:embed standalone-graph.sha256
var bundledDigest []byte

func init() {
	releaseDigest = bundledDigest
	releaseCompanion = sync.OnceValues(func() (string, error) {
		sibling, err := companionSibling()
		if err != nil {
			return "", err
		}
		return installBundledCore(sibling, bundledCore, bundledDigest)
	})
}
