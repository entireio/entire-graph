//go:build darwin || linux

package cli

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) {
	sem.SetCompanionDigestForTest(testenv.CompanionDigest)
	os.Exit(testenv.Run(m.Run, true))
}
