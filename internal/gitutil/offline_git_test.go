//go:build !darwin && !windows

package gitutil

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) { os.Exit(testenv.OfflineGit(m.Run)) }
