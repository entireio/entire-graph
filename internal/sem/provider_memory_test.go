package sem

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// BenchmarkProviderTypeResolution includes extraction and companion transport.
// Every signature references the final type in the file.
func BenchmarkProviderTypeResolution(b *testing.B) {
	const functions = 1024
	repo := b.TempDir()
	var src strings.Builder
	for i := range functions {
		fmt.Fprintf(&src, "function F%d(x: Zzz): Zzz {return x}\n", i)
	}
	src.WriteString("interface Zzz { value: string }\n")
	if err := os.WriteFile(filepath.Join(repo, "a.ts"), []byte(src.String()), 0600); err != nil {
		b.Fatal(err)
	}
	b.ReportAllocs()
	for b.Loop() {
		snap, err := BuildProviderSnapshotWithOptions(b.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, Workers: 1})
		if err != nil {
			b.Fatal(err)
		}
		counts := map[string]int{}
		for _, r := range snap.Relations {
			counts[r.Type]++
		}
		for _, kind := range []string{"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"} {
			if counts[kind] != functions {
				b.Fatalf("%s: %d, want %d", kind, counts[kind], functions)
			}
		}
	}
}
