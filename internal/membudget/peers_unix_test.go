//go:build darwin || linux

package membudget

import (
	"os"
	"os/exec"
	"path/filepath"
	"testing"

	"golang.org/x/sys/unix"
)

func TestConcurrentCommands(t *testing.T) {
	if os.Getenv("GRAPH_BUDGET_TEST_CHILD") == "1" {
		p := join()
		defer p.close()
		if got := p.count(); got != 2 {
			t.Fatalf("child detected %d jobs", got)
		}
		return
	}
	dir := t.TempDir()
	t.Setenv("TMPDIR", dir)
	p := join()
	defer p.close()
	if p.file == nil {
		t.Fatal("failed to register command")
	}
	cmd := exec.Command(os.Args[0], "-test.run=^TestConcurrentCommands$")
	cmd.Env = append(os.Environ(), "GRAPH_BUDGET_TEST_CHILD=1")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("peer: %v %s", err, out)
	}
	if got := p.count(); got != 1 {
		t.Fatalf("exited worker still counted: %d", got)
	}
	if info, err := os.Stat(filepath.Clean(p.file.Name())); err != nil || info.Size() != 0 {
		t.Fatal("expected an empty lock file")
	}
}

func TestUnorderedJobLocks(t *testing.T) {
	locks := []int64{45, 93, 26, 81, 1}
	n := countOtherLocks(func(q *unix.Flock_t) error {
		for _, pid := range locks {
			if q.Start <= pid && pid < q.Start+q.Len {
				q.Start = pid
				q.Len = 1
				return nil
			}
		}
		q.Type = unix.F_UNLCK
		return nil
	})
	if n != len(locks) {
		t.Fatalf("detected %d of %d active peers", n, len(locks))
	}
}
