package membudget

import (
	"encoding/json"
	"os"
	"testing"
	"testing/fstest"
)

func TestLinuxSample(t *testing.T) {
	const proc = "MemTotal: 8192 kB\nMemFree: 3 kB\nMemAvailable: 4096 kB\n"
	const mib = 1024 * 1024
	for _, tt := range []struct {
		name                string
		files               map[string]string
		capacity, available int64
		pressured           bool
	}{
		{"unlimited", map[string]string{
			"proc/pressure/memory":      "some avg10=1.00 avg60=2.00 avg300=3.00 total=123\nfull avg10=0.00 avg60=2.00 avg300=3.00 total=123\n",
			"proc/self/cgroup":          "0::/\n",
			"sys/fs/cgroup/memory.max":  "max\n",
			"sys/fs/cgroup/memory.high": "max\n",
		}, 8 * mib, 4 * mib, false},
		{"unreadable usage", map[string]string{
			"proc/self/cgroup":             "0::/\n",
			"sys/fs/cgroup/memory.max":     "1048576",
			"sys/fs/cgroup/memory.current": "-5",
		}, mib, mib, false},
		{"host pressure stalls", map[string]string{
			"proc/pressure/memory": "full avg10=1.27 avg60=0.84 avg300=0.01 total=1124\n",
		}, 8 * mib, 4 * mib, true},
		{"local pressure stalls", map[string]string{
			"proc/self/cgroup":                  "0::/job\n",
			"sys/fs/cgroup/job/memory.pressure": "full avg10=1.27 avg60=0.84 avg300=0.01 total=1124\n",
		}, 8 * mib, 4 * mib, true},
		{"parent sibling usage", map[string]string{
			"proc/self/cgroup":                        "0::/parent/job\n",
			"sys/fs/cgroup/parent/job/memory.max":     "2097152\n",
			"sys/fs/cgroup/parent/job/memory.current": "524288\n",
			"sys/fs/cgroup/parent/memory.max":         "4194304\n",
			"sys/fs/cgroup/parent/memory.current":     "3932160\n",
		}, 2 * mib, mib / 4, false},
		{"private namespace at throttle", map[string]string{
			"proc/self/cgroup":             "0::/\n",
			"sys/fs/cgroup/memory.max":     "4194304\n",
			"sys/fs/cgroup/memory.high":    "2097152\n",
			"sys/fs/cgroup/memory.current": "2097152\n",
		}, 2 * mib, 0, true},
		{"zero high", map[string]string{
			"proc/self/cgroup":             "0::/\n",
			"sys/fs/cgroup/memory.high":    "0\n",
			"sys/fs/cgroup/memory.current": "123\n",
		}, 1, 0, true},
		{"v1 only memory controller", map[string]string{
			"proc/self/cgroup": "9:cpu:/cpu\n2:memory:/job\n",
			"sys/fs/cgroup/memory/cpu/memory.limit_in_bytes": "10",
			"sys/fs/cgroup/memory/job/memory.limit_in_bytes": "3145728\n",
			"sys/fs/cgroup/memory/job/memory.usage_in_bytes": "1048576\n",
		}, 3 * mib, 2 * mib, false},
		{"host pressure dominates", map[string]string{
			"proc/meminfo":                 "MemTotal: 8192 kB\nMemAvailable: 0 kB\n",
			"proc/self/cgroup":             "0::/\n",
			"sys/fs/cgroup/memory.max":     "4194304",
			"sys/fs/cgroup/memory.current": "0",
		}, 4 * mib, 0, false},
	} {
		t.Run(tt.name, func(t *testing.T) {
			root := fstest.MapFS{
				"proc/meminfo": {Data: []byte(proc)},
				"proc/vmstat":  {Data: []byte("pswpin 89\npswpout 42\n")},
			}
			for key, data := range tt.files {
				root[key] = &fstest.MapFile{Data: []byte(data)}
			}
			got := linuxSample(root, 16384)
			want := systemSample{capacity: tt.capacity, available: tt.available, swapOut: 42 * 16384, pressured: tt.pressured}
			if got != want {
				t.Fatalf("got %+v, want %+v", got, want)
			}
		})
	}
}

func TestLinuxUnavailable(t *testing.T) {
	for _, raw := range []string{"", "MemTotal: 8192 kB\n", "MemTotal: 8192 kB\nMemAvailable: -7 kB\n"} {
		root := fstest.MapFS{"proc/meminfo": {Data: []byte(raw)}}
		if got := linuxSample(root, 4096); got != (systemSample{}) {
			t.Fatalf("unexpected sample for %q: %+v", raw, got)
		}
	}
}

// The standalone companion's C probe (rust/graph-core/worker_memory.c) must
// reach the same headroom from the same files. Its Rust test reads this
// table too, so the two rules cannot drift apart. A null headroom means
// there is no estimate.
func TestLinuxHeadroomTable(t *testing.T) {
	data, err := os.ReadFile("testdata/linux_headroom.json")
	if err != nil {
		t.Fatal(err)
	}
	var rows []struct {
		Name     string
		Files    map[string]string
		Headroom *int64
	}
	if err := json.Unmarshal(data, &rows); err != nil {
		t.Fatal(err)
	}
	for _, row := range rows {
		t.Run(row.Name, func(t *testing.T) {
			root := fstest.MapFS{}
			for name, text := range row.Files {
				root[name] = &fstest.MapFile{Data: []byte(text)}
			}
			s := linuxSample(root, 4096)
			switch {
			case row.Headroom == nil && s.capacity > 0:
				t.Fatalf("got headroom %d, want none", s.available)
			case row.Headroom != nil && s.capacity <= 0:
				t.Fatalf("got no headroom, want %d", *row.Headroom)
			case row.Headroom != nil && s.available != *row.Headroom:
				t.Fatalf("got headroom %d, want %d", s.available, *row.Headroom)
			}
		})
	}
}

func TestLinuxResidentBytesSelf(t *testing.T) {
	// A page count accidentally returned as bytes must fail too.
	page := int64(os.Getpagesize())
	if got := residentBytes(os.Getpid()); got < 1<<20 || got%page != 0 {
		t.Fatalf("resident size = %d bytes, want at least 1 MiB in pages of %d", got, page)
	}
}

func TestParserChildrenAcrossThreads(t *testing.T) {
	root := fstest.MapFS{
		"proc/17/task/17/children": {Data: []byte("18 ")},
		"proc/17/task/19/children": {Data: []byte("20 21 ")},
		"proc/99/task/99/children": {Data: []byte("100 ")},
	}
	if got := taskChildren(root, 17); len(got) != 3 || got[0] != 18 || got[1] != 20 || got[2] != 21 {
		t.Fatalf("tracked children %v", got)
	}
}
