package membudget

import (
	"io/fs"
	"math"
	"os"
	"path"
	"strconv"
	"strings"
)

func sampleSystem() systemSample {
	return linuxSample(os.DirFS("/"), int64(os.Getpagesize()))
}

func linuxSample(root fs.FS, page int64) systemSample {
	mem := readStat(root, "proc/meminfo")
	total, okTotal := counter(mem, "MemTotal:")
	available, okAvail := counter(mem, "MemAvailable:")
	if !okTotal || !okAvail || total <= 0 || total > math.MaxInt64/1024 {
		return systemSample{}
	}
	s := systemSample{
		capacity:  total * 1024,
		available: min(available, total) * 1024,
		pressured: memoryStalls(readStat(root, "proc/pressure/memory")),
	}
	if pages, ok := counter(readStat(root, "proc/vmstat"), "pswpout"); ok && pages <= math.MaxInt64/page {
		s.swapOut = pages * page
	}
	// Re-read membership and limits. A running job can be moved to a
	// different group or have its budget changed by the orchestrator.
	for line := range strings.Lines(readStat(root, "proc/self/cgroup")) {
		id, rest, _ := strings.Cut(line, ":")
		controllers, group, ok := strings.Cut(rest, ":")
		if !ok || !strings.HasPrefix(group, "/") {
			continue
		}
		group = strings.TrimSuffix(group, "\n")
		switch {
		case id == "0" && controllers == "":
			applyMemoryLimits(&s, root, "sys/fs/cgroup", group, true)
		case strings.Contains(","+controllers+",", ",memory,"):
			applyMemoryLimits(&s, root, "sys/fs/cgroup/memory", group, false)
		}
	}
	return s
}

// Walk visible ancestors on the standard cgroup mounts. A sibling's usage
// can leave less headroom than the leaf's own limit would suggest. Include
// the mount root itself for containers with a private cgroup namespace.
func applyMemoryLimits(s *systemSample, root fs.FS, mount, group string, unified bool) {
	limitFile, usageFile := "memory.limit_in_bytes", "memory.usage_in_bytes"
	if unified {
		limitFile, usageFile = "memory.max", "memory.current"
	}
	for dir := path.Join(mount, path.Clean(group)); ; dir = path.Dir(dir) {
		limit, limited := nonNegative(readStat(root, dir+"/"+limitFile))
		if unified {
			s.pressured = s.pressured || memoryStalls(readStat(root, dir+"/memory.pressure"))
			// Treat the throttle boundary as a growth constraint too.
			high, ok := nonNegative(readStat(root, dir+"/memory.high"))
			if ok && (!limited || high < limit) {
				limit, limited = high, true
			}
		}
		if limited {
			// Keep capacity positive even if memory.high is explicitly
			// zero, so an exhausted budget is distinguishable from unknown.
			s.capacity = min(s.capacity, max(1, limit))
			s.available = min(s.available, limit)
			if used, ok := nonNegative(readStat(root, dir+"/"+usageFile)); ok {
				s.available = min(s.available, max(0, limit-used))
				s.pressured = s.pressured || used >= limit
			}
		}
		if dir == mount {
			return
		}
	}
}

// PSI's full avg10 measures recent stalls of all non-idle tasks. Ignore
// historical totals, which stay elevated after the pressure subsides.
func memoryStalls(psi string) bool {
	for line := range strings.Lines(psi) {
		if rest, ok := strings.CutPrefix(line, "full avg10="); ok {
			raw, _, _ := strings.Cut(rest, " ")
			avg, err := strconv.ParseFloat(raw, 64)
			return err == nil && avg > 0
		}
	}
	return false
}

func readStat(root fs.FS, name string) string {
	data, _ := fs.ReadFile(root, name)
	return string(data)
}

func counter(stats, key string) (int64, bool) {
	for line := range strings.Lines(stats) {
		if strings.HasPrefix(line, key) {
			fields := strings.Fields(line)
			if len(fields) >= 2 && fields[0] == key {
				return nonNegative(fields[1])
			}
		}
	}
	return 0, false
}

func nonNegative(raw string) (int64, bool) {
	n, err := strconv.ParseInt(strings.TrimSpace(raw), 10, 64)
	return n, err == nil && n >= 0
}

func residentBytes(pid int) int64 {
	fields := strings.Fields(readStat(os.DirFS("/"), "proc/"+strconv.Itoa(pid)+"/statm"))
	if len(fields) < 2 {
		return 0
	}
	pages, ok := nonNegative(fields[1])
	page := int64(os.Getpagesize())
	if !ok || pages > math.MaxInt64/page {
		return 0
	}
	return pages * page
}

// The children list belongs to the spawning thread, which may be any
// extraction thread. A thread or child can exit during a sample.
func childPIDs(pid int) []int {
	return taskChildren(os.DirFS("/"), pid)
}

func taskChildren(root fs.FS, pid int) []int {
	dir := "proc/" + strconv.Itoa(pid) + "/task"
	threads, _ := fs.ReadDir(root, dir)
	var children []int
	for _, thread := range threads {
		for _, field := range strings.Fields(readStat(root, dir+"/"+thread.Name()+"/children")) {
			if child, err := strconv.Atoi(field); err == nil && child > 0 {
				children = append(children, child)
			}
		}
	}
	return children
}
