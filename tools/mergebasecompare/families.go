package main

import (
	"bytes"
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"

	"github.com/entireio/entire-graph/internal/corpus"
	"github.com/entireio/entire-graph/internal/identity"
)

// Compare two routes of one binary on the same inputs. Unlike a merge-base
// review, any difference in the public stream (including order) matters.
func familiesCommand(args []string) (int, error) {
	fs := flag.NewFlagSet("families", flag.ContinueOnError)
	jobs := fs.Int("jobs", min(12, runtime.GOMAXPROCS(0)), "concurrent fixtures")
	next := fs.String("next", "all", "all or comma-separated family names")
	if err := fs.Parse(args); err != nil {
		return 2, err
	}
	route, err := identity.FamilyRoute(*next)
	if err != nil {
		return 2, err
	}
	if route == "" || *jobs < 1 {
		return 2, fmt.Errorf("select at least one family and a positive job count")
	}
	root, err := os.Getwd()
	if err != nil {
		return 2, err
	}
	inputs, err := loadFixtures(root)
	if err != nil {
		return 2, err
	}
	fixtures := corpusUnion(nil, inputs)
	if fs.NArg() > 0 {
		fixtures = nil
		for _, name := range fs.Args() {
			files, ok := inputs[name]
			if !ok {
				return 2, fmt.Errorf("unknown fixture %q", name)
			}
			fixtures = append(fixtures, fixture{Name: name, Files: files})
		}
	}
	work, cleanup, err := scratchDir("")
	if err != nil {
		return 2, err
	}
	defer cleanup()
	ctx := context.Background()
	engine := func(label, selection string) build {
		return build{
			Label: label, Next: selection,
			Graph: filepath.Join(root, "entire-graph"),
			Core:  filepath.Join(root, "standalone-graph"),
			Data:  filepath.Join(work, label),
		}
	}
	base, head := engine("production", "off"), engine("families", route)
	// An older host silently ignores ENTIRE_GRAPH_NEXT. Its two identical
	// production streams must not count as evidence for the family engine.
	guard := engine("guard", "invalid-route")
	dir := filepath.Join(work, "guard-input", fixtureName)
	if err := corpus.WriteDir(dir, []corpus.File{{Path: "guard.py", Data: []byte("pass\n")}}); err != nil {
		return 2, err
	}
	if _, refusal, err := guard.snapshot(ctx, dir, "fast", true, 0); err != nil {
		return 2, err
	} else if !strings.Contains(refusal, `ENTIRE_GRAPH_NEXT: unknown graph family "invalid-route"`) {
		return 2, fmt.Errorf("host did not reject an invalid family route (got %q), rebuild the host and companion", refusal)
	}
	for _, b := range []build{base, head} {
		if err := probe(ctx, b, b.Label, work); err != nil {
			return 2, err
		}
	}
	fmt.Fprintf(os.Stderr, "comparing off and %s on %d fixtures in %v\n", route, len(fixtures), profiles)
	result, err := collect(ctx, collectOptions{
		Base: base, Head: head, Fixtures: fixtures, Total: len(fixtures),
		Shards: 1, Jobs: *jobs, Work: work, Ordered: true,
		Progress: func(done, total int) {
			if done%100 == 0 {
				fmt.Fprintf(os.Stderr, "%d/%d fixtures\n", done, total)
			}
		},
	})
	if err != nil {
		return 2, err
	}
	for _, d := range result.Changes {
		fmt.Printf("%s %s %s\n", d.Fixture, d.Profile, d.Record)
	}
	fmt.Printf("%d fixtures, %d profiles, %d production rows, %d family rows, %d differing streams (%.1fs)\n", result.Fixtures, len(profiles), result.BaseRecords, result.HeadRecords, len(result.Changes), result.Seconds)
	if len(result.Changes) > 0 {
		return 1, nil
	}
	return 0, nil
}

func compareOrdered(ctx context.Context, opt collectOptions, name, dir string, plain bool, worker int) ([]change, int, int, error) {
	var changes []change
	var baseN, headN int
	for _, profile := range profiles {
		read := func(s snapshotter, label string) ([]byte, error) {
			data, refusal, err := s.snapshot(ctx, dir, profile, plain, worker)
			if err != nil {
				return nil, err
			}
			// Match the corpus harness's whole-input refusal rule. A partial
			// stream followed by an error is never a valid refusal.
			if len(data) == 0 && strings.HasPrefix(refusal, "exit 1: read ignore file ") {
				return []byte(refusal + "\n"), nil
			}
			if refusal != "" {
				return nil, fmt.Errorf("%s %s: %s", profile, label, refusal)
			}
			// Fail closed on empty or truncated streams, even if both match.
			if !completeSnapshot(data) {
				return nil, fmt.Errorf("%s %s: missing snapshot summary", profile, label)
			}
			return data, nil
		}
		a, err := read(opt.Base, "production")
		if err != nil {
			return nil, 0, 0, err
		}
		b, err := read(opt.Head, "families")
		if err != nil {
			return nil, 0, 0, err
		}
		baseN += bytes.Count(a, []byte("\n"))
		headN += bytes.Count(b, []byte("\n"))
		if !bytes.Equal(a, b) {
			changes = append(changes, change{Fixture: name, Profile: profile, Kind: "ordered", Change: "changed", Record: orderedDifference(a, b)})
		}
	}
	return changes, baseN, headN, nil
}

func orderedDifference(a, b []byte) string {
	offset := 0
	for offset < len(a) && offset < len(b) && a[offset] == b[offset] {
		offset++
	}
	row := bytes.Count(a[:offset], []byte("\n")) + 1
	excerpt := func(data []byte) []byte { return data[max(0, offset-60):min(len(data), offset+120)] }
	return fmt.Sprintf("row %d at byte %d: production %q, families %q", row, offset, excerpt(a), excerpt(b))
}

func completeSnapshot(data []byte) bool {
	tail := bytes.TrimSuffix(data, []byte("\n"))
	last := bytes.LastIndexByte(tail, '\n')
	var row struct {
		Kind string `json:"record_type"`
	}
	return len(tail) < len(data) && last >= 0 && json.Unmarshal(tail[last+1:], &row) == nil && row.Kind == "summary"
}
