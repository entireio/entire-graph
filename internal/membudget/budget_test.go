package membudget

import (
	"context"
	"errors"
	"math"
	"os"
	"runtime/debug"
	"testing"
	"time"
)

func TestBudgetFollowsPressureAndRecovery(t *testing.T) {
	c := controller{ceiling: math.MaxInt64}
	now := time.Now()
	s := systemSample{capacity: 12000, available: 6000, swapOut: 300}
	h := heapSample{managed: 1500, objects: 1300, live: 900}
	if got := c.update(now, s, h, 1); got != 2000 || c.target != 3100 {
		t.Fatalf("startup growth %d, target %d", got, c.target)
	}
	if got := c.update(now, s, h, 2); got != 1000 || c.target != 2100 {
		t.Fatalf("concurrent growth %d, target %d", got, c.target)
	}
	s.swapOut++
	if got := c.update(now, s, h, 2); got != 500 {
		t.Fatalf("swap growth %d", got)
	}
	if got := c.update(now.Add(time.Second), s, h, 2); got != 500 {
		t.Fatalf("early recovery %d", got)
	}
	if got := c.update(now.Add(5*time.Second), s, h, 2); got != 1000 {
		t.Fatalf("recovered growth %d", got)
	}
	s.pressured = true
	if got := c.update(now.Add(6*time.Second), s, h, 1); got != 1000 {
		t.Fatalf("warning growth %d", got)
	}
	s.available = 0
	if got := c.update(now.Add(7*time.Second), s, h, 1); got != 1 || c.target != 1400 {
		t.Fatalf("exhausted growth %d, target %d", got, c.target)
	}
	if got := c.update(now, systemSample{}, h, 1); got != 0 || c.target != math.MaxInt64 {
		t.Fatalf("missing sample growth %d, target %d", got, c.target)
	}
}

func TestBudgetRespectsExplicitLimit(t *testing.T) {
	c := controller{ceiling: 2000}
	now := time.Now()
	h := heapSample{managed: 1700, objects: 1600, live: 1200}
	s := systemSample{capacity: 10000, available: 9000}
	if got := c.update(now, s, h, 1); got != 300 || c.target != 2000 {
		t.Fatalf("growth %d, target %d", got, c.target)
	}
	h.managed, h.live = 2200, 1600
	if got := c.update(now, s, h, 1); got != 1 || c.target != 2000 {
		t.Fatalf("overshoot growth %d, target %d", got, c.target)
	}
}

func TestBudgetRestoresRuntime(t *testing.T) {
	limit := debug.SetMemoryLimit(-1)
	t.Setenv("TMPDIR", t.TempDir())
	stop := Start()
	active := debug.SetMemoryLimit(-1)
	stop()
	if active > limit || debug.SetMemoryLimit(-1) != limit || Growth() != 0 {
		t.Fatalf("limit %d -> %d, restored %d, growth %d", limit, active, debug.SetMemoryLimit(-1), Growth())
	}
}

func TestMemoryLimitOutcomes(t *testing.T) {
	ordinary := errors.New("unrelated failure")
	err := RunLimited(t.Context(), math.MaxInt64, func(ctx context.Context) error {
		stop := Track(ctx, os.Getpid())
		stop()
		return ordinary
	})
	if err != ordinary {
		t.Fatalf("ordinary error changed: %v", err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	err = RunLimited(ctx, 1, func(context.Context) error {
		t.Fatal("started an already canceled command")
		return nil
	})
	if !errors.Is(err, context.Canceled) {
		t.Fatalf("caller cancellation changed: %v", err)
	}
}

// A synthetic resident count exercises the live monitor with no large inputs
// or dependence on how much memory the test runner happens to hold.
func TestMemoryLimitTracksActiveCompanions(t *testing.T) {
	read := func(pid int) int64 {
		if pid == os.Getpid() {
			return 7
		}
		return 2
	}
	err := runLimited(t.Context(), 9, read, func(ctx context.Context) error {
		stop := Track(ctx, -1)
		l := ctx.Value(limitKey{}).(*limit)
		if got := l.usage(read); got != 9 {
			t.Fatalf("host plus companion = %d", got)
		}
		stop()
		if got := l.usage(read); got != 7 {
			t.Fatalf("after wait = %d", got)
		}
		defer Track(ctx, -2)()
		defer Track(ctx, -3)()
		<-ctx.Done()
		return ctx.Err()
	})
	if !errors.Is(err, ErrExhausted) {
		t.Fatalf("want exhaustion after the second worker starts, got %v", err)
	}
	if err := runLimited(t.Context(), 7, read, func(context.Context) error { return nil }); err != nil {
		t.Fatalf("exact limit failed: %v", err)
	}
}
