package corpus_test

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/testenv"
)

func TestMain(m *testing.M) { os.Exit(testenv.Run(m.Run, false)) }
