//go:build darwin || linux

package membudget

import (
	"math"
	"os"
	"path/filepath"
	"strconv"

	"golang.org/x/sys/unix"
)

// Each running command holds a nonblocking, one-byte advisory lock at its
// PID in an empty file. No PIDs or repo information are written. The kernel
// releases locks even on SIGKILL. A missing or unwritable temp directory
// only disables coordination, never the system sampler.
type peers struct{ file *os.File }

func join() peers {
	path := filepath.Join(os.TempDir(), "entire-graph-memory-"+strconv.Itoa(os.Geteuid())+".lock")
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR|unix.O_NOFOLLOW|unix.O_NONBLOCK, 0600)
	if err != nil {
		return peers{}
	}
	var stat unix.Stat_t
	lock := unix.Flock_t{Type: unix.F_WRLCK, Whence: 0, Start: int64(os.Getpid()), Len: 1}
	if unix.Fstat(int(f.Fd()), &stat) != nil || stat.Mode&unix.S_IFMT != unix.S_IFREG ||
		int(stat.Uid) != os.Geteuid() || stat.Mode&0077 != 0 || stat.Nlink != 1 || stat.Size != 0 ||
		unix.FcntlFlock(f.Fd(), unix.F_SETLK, &lock) != nil {
		f.Close()
		return peers{}
	}
	return peers{file: f}
}

func (p peers) count() int {
	if p.file == nil {
		return 1
	}
	return 1 + countOtherLocks(func(lock *unix.Flock_t) error {
		return unix.FcntlFlock(p.file.Fd(), unix.F_GETLK, lock)
	})
}

// F_GETLK can report any conflict in a range, not necessarily the lowest.
// Look on both sides of each PID. The kernel omits our own lock.
func countOtherLocks(lookup func(*unix.Flock_t) error) int {
	type interval struct{ lo, hi int64 }
	todo := []interval{{1, math.MaxInt32}}
	count := 0
	for len(todo) > 0 {
		r := todo[len(todo)-1]
		todo = todo[:len(todo)-1]
		lock := unix.Flock_t{Type: unix.F_WRLCK, Start: r.lo, Len: r.hi - r.lo + 1}
		if lookup(&lock) != nil || lock.Type == unix.F_UNLCK || lock.Len != 1 || lock.Start < r.lo || lock.Start > r.hi {
			continue
		}
		count++
		if lock.Start > r.lo {
			todo = append(todo, interval{r.lo, lock.Start - 1})
		}
		if lock.Start < r.hi {
			todo = append(todo, interval{lock.Start + 1, r.hi})
		}
	}
	return count
}

func (p peers) close() {
	if p.file != nil {
		p.file.Close()
	}
}
