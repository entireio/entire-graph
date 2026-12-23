//go:build darwin && cgo && !ios

package membudget

import "testing"

func TestDarwinHeadroom(t *testing.T) {
	for _, tt := range []struct {
		name                                  string
		free, speculative, inactive, external int64
		pressure                              bool
		want                                  int64
	}{
		{"inactive smaller", 20, 4, 24, 72, false, 21},
		{"file-backed smaller", 20, 4, 72, 24, false, 21},
		{"under pressure", 20, 4, 72, 24, true, 16},
		{"inconsistent counters", 2, 4, 2, 24, false, 0},
	} {
		t.Run(tt.name, func(t *testing.T) {
			if got := darwinHeadroom(tt.free, tt.speculative, tt.inactive, tt.external, tt.pressure); got != tt.want {
				t.Fatalf("available pages = %d, want %d", got, tt.want)
			}
		})
	}
}
