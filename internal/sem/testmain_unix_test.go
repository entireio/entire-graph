//go:build darwin || linux

package sem

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) {
	SetCompanionDigestForTest(testenv.CompanionDigest)
	os.Exit(testenv.Run(func() int { return checkStreamExpectationsSeen(m.Run()) }, true))
}
