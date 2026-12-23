// Package membudget estimates how much additional memory a Graph command can
// use. It never limits the files, symbols or relations in the result.
package membudget

import (
	"runtime/debug"
	"runtime/metrics"
	"sync/atomic"
	"time"
)

type systemSample struct {
	capacity, available, swapOut int64
	pressured                    bool
}

var growth atomic.Int64

// Growth is the current allowance in bytes for additional work. Zero means
// there is no controller. An exhausted budget returns one, so callers can
// still make progress with a single item or spill to disk.
func Growth() int64 { return growth.Load() }

type controller struct {
	previous  systemSample
	holdUntil time.Time
	ceiling   int64
	target    int64
}

type heapSample struct {
	managed, objects, live int64
}

func readHeap() heapSample {
	samples := []metrics.Sample{
		{Name: "/memory/classes/total:bytes"},
		{Name: "/memory/classes/heap/released:bytes"},
		{Name: "/memory/classes/heap/objects:bytes"},
		{Name: "/gc/heap/live:bytes"},
	}
	metrics.Read(samples)
	return heapSample{
		managed: int64(samples[0].Value.Uint64() - samples[1].Value.Uint64()),
		objects: int64(samples[2].Value.Uint64()),
		live:    int64(samples[3].Value.Uint64()),
	}
}

// Sampled headroom already reflects resident pages held by Git, Rust and
// native code. Divide only future growth among concurrent commands. Leave
// most headroom for those children, other applications and sampling lag.
func (c *controller) update(now time.Time, s systemSample, heap heapSample, jobs int) int64 {
	if s.capacity <= 0 {
		c.target = c.ceiling
		c.previous = systemSample{}
		return 0
	}
	if s.pressured || (c.previous.capacity > 0 && s.swapOut > c.previous.swapOut) {
		c.holdUntil = now.Add(4 * time.Second)
	}
	c.previous = s
	allowance := min(s.capacity, s.available) / int64(max(1, jobs)) / 3
	if now.Before(c.holdUntil) {
		allowance /= 2
	}
	// A limit below retained objects would constantly trigger futile GCs.
	// Estimate the minimum from the last collection and non-object overhead.
	// The explicit GOMEMLIMIT always wins, even below this estimate.
	retained := max(0, heap.managed-heap.objects) + heap.live
	proposed := min(c.ceiling, retained+max(heap.live/3, allowance))
	if c.target == 0 || proposed < c.target-c.target/10 || proposed-c.target > c.target/10 || c.target < retained {
		c.target = proposed
	}
	return max(1, min(allowance, c.ceiling-heap.managed))
}

// Start installs adaptive GC pacing for one standalone CLI invocation. Keep
// runtime-wide changes out of library callers and restore the caller's limit
// when the command exits.
func Start() func() {
	first := sampleSystem()
	if first.capacity <= 0 {
		return func() {}
	}
	peers := join()
	c := controller{ceiling: debug.SetMemoryLimit(-1)}
	refresh := func(s systemSample) {
		last := c.target
		growth.Store(c.update(time.Now(), s, readHeap(), peers.count()))
		if c.target != last {
			debug.SetMemoryLimit(c.target)
		}
	}
	refresh(first)
	stop, done := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(done)
		ticker := time.NewTicker(250 * time.Millisecond)
		defer ticker.Stop()
		for {
			select {
			case <-stop:
				return
			case <-ticker.C:
				refresh(sampleSystem())
			}
		}
	}()
	return func() {
		close(stop)
		<-done
		peers.close()
		growth.Store(0)
		debug.SetMemoryLimit(c.ceiling)
	}
}
