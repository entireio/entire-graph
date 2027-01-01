package membudget

import (
	"context"
	"errors"
	"fmt"
	"os"
	"sync"
	"time"
)

// ErrExhausted is a command failure, not a result with a complete answer.
var ErrExhausted = errors.New("graph memory limit exceeded")

// A command can run multiple Rust parsers at once. Count only companions
// started for this invocation, never other Graph processes or system load.
type limit struct {
	mu       sync.Mutex
	children map[int]struct{}
}

type limitKey struct{}

// Track records a live companion until its owner waits for it.
func Track(ctx context.Context, pid int) func() {
	l, _ := ctx.Value(limitKey{}).(*limit)
	if l == nil {
		return func() {}
	}
	l.mu.Lock()
	l.children[pid] = struct{}{}
	l.mu.Unlock()
	return func() {
		l.mu.Lock()
		delete(l.children, pid)
		l.mu.Unlock()
	}
}

func (l *limit) usage(resident func(int) int64) int64 {
	n := resident(os.Getpid())
	if n <= 0 {
		n = readHeap().managed
	}
	l.mu.Lock()
	defer l.mu.Unlock()
	for pid := range l.children {
		n += resident(pid)
		// Each companion starts its own native parsers. Their resident
		// pages are absent from the companion's process counters.
		if pid > 0 {
			for _, child := range childPIDs(pid) {
				if _, tracked := l.children[child]; !tracked {
					n += resident(child)
				}
			}
		}
	}
	return n
}

// RunLimited samples at both boundaries so short commands cannot skip the
// check. Cancellation lets normal command cleanup reap workers and unlock
// caches. GC pacing and the user's GOMEMLIMIT remain independent.
func RunLimited(parent context.Context, bytes int64, run func(context.Context) error) error {
	return runLimited(parent, bytes, residentBytes, run)
}

func runLimited(parent context.Context, bytes int64, resident func(int) int64, run func(context.Context) error) error {
	l := &limit{children: make(map[int]struct{})}
	ctx, cancel := context.WithCancelCause(context.WithValue(parent, limitKey{}, l))
	defer cancel(nil)
	check := func() {
		if used := l.usage(resident); used > bytes {
			cancel(fmt.Errorf("%w: %d bytes used, limit %d bytes", ErrExhausted, used, bytes))
		}
	}
	check()
	if ctx.Err() != nil {
		return context.Cause(ctx)
	}

	done := make(chan struct{})
	go func() {
		defer close(done)
		ticker := time.NewTicker(25 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-ticker.C:
				check()
			}
		}
	}()
	err := run(ctx)
	if err == nil {
		check()
	}
	cancel(nil)
	<-done
	if cause := context.Cause(ctx); errors.Is(cause, ErrExhausted) {
		return cause
	}
	return err
}
