package sem_test

import (
	"os"
	"testing"

	"github.com/entireio/entire-graph/internal/cli"
	"github.com/entireio/entire-graph/internal/sem"
)

// TestExecuteRecordsBuildVersion: the entry point (cmd/entire-graph calls
// cli.Execute with its stamped version) records that version, which decides
// whether the caches are keyed as a release's. Without it every release keys
// on its companion's bytes again, which fails safe and so shows nowhere else.
func TestExecuteRecordsBuildVersion(t *testing.T) {
	old := sem.BuildVersionForTest()
	t.Cleanup(func() { sem.SetBuildVersion(old) })
	devNull, err := os.OpenFile(os.DevNull, os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	defer devNull.Close()
	stdout := os.Stdout
	os.Stdout = devNull
	defer func() { os.Stdout = stdout }()
	for _, version := range []string{"v9.0.1", "dev"} {
		if err := cli.Execute(version, []string{"version"}); err != nil {
			t.Fatalf("version %s: %v", version, err)
		}
		if got := sem.BuildVersionForTest(); got != version {
			t.Fatalf("cli.Execute(%q) recorded build version %q", version, got)
		}
	}
}
