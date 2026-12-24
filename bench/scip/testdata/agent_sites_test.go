// Injected only by bench/scip/agent_sites.py. Exercise the actual CLI annotators
// without adding an experimental lookup path to the release binary.
package cli

import (
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
	scip "github.com/scip-code/scip/bindings/go/scip"
	_ "modernc.org/sqlite"
)

const siteProgram = `package p
func Target() {}
func guarded(ok bool) {
    // Target()
    if ok {
        @Target()
    }
}
func shadowed(local bool) {
    if local {
        Target := func() {}
        Target()
    }
    @Target()
}
`

// The fixture has exactly one file, target, and non-overlapping caller
// declarations. We can partition its measured occurrences by evidence span.
// A general implementation would need the native edge keys.
type positions [][4]int32

func collectPositions(t *testing.T, repo string) positions {
	index, note := exportSCIPSites(t, repo, "--profile", "full", "--worktree")
	if len(index.Documents) != 1 || note.ReferenceSites == nil || note.PartialFailureCount != 0 {
		t.Fatalf("bad fixture export: %+v", note)
	}
	doc := index.Documents[0]
	var target string
	for _, sym := range doc.Symbols {
		if sym.DisplayName == "Target" {
			if target != "" {
				t.Fatal("ambiguous target")
			}
			target = sym.Symbol
		}
	}
	if target == "" {
		t.Fatal("missing target")
	}
	var raw positions
	for _, occ := range doc.Occurrences {
		if occ.Symbol == target && occ.SymbolRoles&int32(scip.SymbolRole_Definition) == 0 {
			r, ok := occ.SourceRange()
			if !ok {
				t.Fatal("missing site")
			}
			raw = append(raw, [4]int32{r.Start.Line, r.Start.Character, r.End.Line, r.End.Character})
		}
	}
	return raw
}

func checkStudyErr(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

// Store one target's ordered positions in a disposable DB. Never touch a
// Graph store. Close and reopen on each read, as in a fresh process.
func siteStore(t *testing.T, path, id string, build positions) positions {
	db, err := sql.Open("sqlite", path)
	checkStudyErr(t, err)
	defer func() { checkStudyErr(t, db.Close()) }()
	var data []byte
	if build != nil {
		data, err = json.Marshal(build)
		checkStudyErr(t, err)
		_, err = db.Exec("CREATE TABLE sites(id TEXT PRIMARY KEY, data BLOB) WITHOUT ROWID")
		checkStudyErr(t, err)
		_, err = db.Exec("INSERT INTO sites VALUES (?, ?)", id, data)
		checkStudyErr(t, err)

		return nil
	}
	checkStudyErr(t, db.QueryRow("SELECT data FROM sites WHERE id=?", id).Scan(&data))
	var raw positions
	checkStudyErr(t, json.Unmarshal(data, &raw))
	return raw
}

func (p positions) recover(read lineReader, file, token string, start, end int, context bool) *callSite {
	index, _ := slices.BinarySearchFunc(p, int32(start-1), func(r [4]int32, line int32) int {
		return int(r[0] - line)
	})
	var site callSite
	for _, r := range p[index:] {
		if int(r[0]) >= end {
			break
		}
		if site.Line == 0 {
			site.FilePath, site.Line = file, int(r[0])+1
		} else {
			site.AdditionalSites++
		}
	}
	if site.Line == 0 {
		var ok bool
		site, ok = resolveCallSite(read, file, token, start, end)
		if !ok {
			return nil
		}
		if !context {
			site.Window, site.WindowStart, site.WindowEnd, site.Guards = nil, 0, 0, nil
		}
	} else if context {
		if lines, ok := read(file); ok {
			masked := maskedSourceLines(lines, maskingRules(file))
			site.Guards, site.GuardsOmitted = enclosingGuardLines(masked, lines, start, site.Line, bracedLanguage(file))
			site.Window, site.WindowStart, site.WindowEnd = callWindow(lines, start, end, site.Line)
		}
	}
	return &site
}

func TestAgentSitesStudy(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	src := siteProgram
	for n := 0; n < 64; n++ {
		src += fmt.Sprintf("func repeat%02d() {\n%s}\n", n, strings.Repeat("    @Target(); @Target()\n", 4))
	}
	src, labels := scipMarkedSource(src, "Target")
	write(t, repo, "sites.go", src)
	fmt.Println("bytes.source", len(src))
	snapshot, _, err := loadLookupSnapshot(t.Context(), repo, "study", sem.ProviderSnapshotOptions{
		NoNetwork: true, Profile: sem.ProfileFull, Worktree: true,
	}, "", true, lookupFocus{}, false, os.Stderr)
	checkStudyErr(t, err)
	neighbors := buildNeighborResponseFromReader(snapshot, neighborFlags{Symbol: "Target", Direction: "in", Relation: "CALLS", Limit: 100, Depth: 1}, nil)
	impact := buildImpactResponseFromReader(snapshot, impactFlags{Symbol: "Target", Limit: 100, Depth: 1}, nil)
	if len(neighbors.Matches) != 1 || len(neighbors.Matches[0].Incoming) != 66 || len(impact.Callers.Entries) != 66 {
		t.Fatalf("unexpected caller set: %d matches, %d callers", len(neighbors.Matches), len(impact.Callers.Entries))
	}

	db := filepath.Join(t.TempDir(), "positions.db")
	id := neighbors.Matches[0].Symbol.ID
	start := time.Now()
	raw := collectPositions(t, repo)
	collected := time.Now()
	siteStore(t, db, id, raw)
	finished := time.Now()
	fmt.Println("ns.collect", collected.Sub(start).Nanoseconds())
	fmt.Println("ns.write", finished.Sub(collected).Nanoseconds())
	fmt.Println("ns.build", finished.Sub(start).Nanoseconds())
	payload, err := json.Marshal(raw)
	checkStudyErr(t, err)
	fmt.Println("bytes.payload", len(payload))
	info, err := os.Stat(db)
	checkStudyErr(t, err)
	fmt.Println("bytes.db", info.Size())
	var want positions
	for _, r := range labels {
		want = append(want, [4]int32{r.Start.Line, r.Start.Character, r.End.Line, r.End.Character})
	}
	if !slices.Equal(raw, want) {
		t.Fatalf("measured %d occurrences, want %d; first 5 %v vs %v", len(raw), len(want), raw[:min(len(raw), 5)], want[:5])
	}

	// Check legacy source fallback and preserve guards and context.
	legacy := newRepoLineReader(repo)
	annotateNeighborCallSites(&neighbors, legacy)
	annotateImpactCallSites(&impact, legacy)
	for _, e := range impact.Callers.Entries {
		if e.CallSite == nil || !reflect.DeepEqual(e.CallSite, positions(nil).recover(legacy, e.callFile, e.callToken, e.callStart, e.callEnd, false)) {
			t.Fatalf("legacy impact mismatch: %+v", e)
		}
	}
	for _, edge := range neighbors.Matches[0].Incoming {
		file, lo, hi, detail, ok := callEvidenceSpan(edge.Evidence)
		token := callTokenFromDetail(detail, "Target")
		if !ok || edge.CallSite == nil || !reflect.DeepEqual(edge.CallSite, positions(nil).recover(legacy, file, token, lo, hi, true)) {
			t.Fatalf("legacy fallback mismatch: %+v", edge)
		}
		if edge.Endpoint.Name == "guarded" {
			if len(edge.CallSite.Guards) == 0 || len(edge.CallSite.Window) == 0 || !reflect.DeepEqual(edge.CallSite, raw.recover(legacy, file, token, lo, hi, true)) {
				t.Fatalf("lost guard/window: %+v", edge.CallSite)
			}
		}
	}

	order := strings.Fields(os.Getenv("STUDY_ORDER"))
	if len(order) != 3 {
		t.Fatal("run with bench/scip/agent_sites.py")
	}
	for _, verb := range []string{"neighbors", "impact"} {
		for _, mode := range order {
			key := verb + "." + mode
			start = time.Now()
			source := newRepoLineReader(repo)
			reads := 0
			read := func(file string) ([]string, bool) {
				reads++
				return source(file)
			}
			var p positions
			switch mode {
			case "current":
				if verb == "neighbors" {
					annotateNeighborCallSites(&neighbors, read)
				} else {
					annotateImpactCallSites(&impact, read)
				}
			case "on-demand":
				p = collectPositions(t, repo)
			case "persisted":
				p = siteStore(t, db, id, nil)
			}
			if mode != "current" {
				if verb == "neighbors" {
					for i := range neighbors.Matches[0].Incoming {
						e := &neighbors.Matches[0].Incoming[i]
						file, lo, hi, detail, _ := callEvidenceSpan(e.Evidence)
						e.CallSite = p.recover(read, file, callTokenFromDetail(detail, "Target"), lo, hi, true)
					}
				} else {
					for i := range impact.Callers.Entries {
						e := &impact.Callers.Entries[i]
						e.CallSite = p.recover(read, e.callFile, e.callToken, e.callStart, e.callEnd, false)
					}
				}
			}
			fmt.Println("ns."+key, time.Since(start).Nanoseconds())
			fmt.Println("reads."+key, reads)
			if mode != "current" && !slices.Equal(p, want) {
				t.Fatal("positions changed")
			}
			var sites []*callSite
			correct, total := 0, 0
			count := func(site *callSite, caller neighborEndpoint) {
				if site == nil {
					t.Fatalf("no site for %s", caller.Name)
				}
				sites = append(sites, site)
				total += site.AdditionalSites + 1
				for _, r := range want {
					if int(r[0])+1 >= caller.StartLine && int(r[0])+1 <= caller.EndLine {
						if int(r[0])+1 == site.Line {
							correct++
						}
						break
					}
				}
			}
			if verb == "neighbors" {
				for _, e := range neighbors.Matches[0].Incoming {
					count(e.CallSite, e.Endpoint)
				}
			} else {
				for _, e := range impact.Callers.Entries {
					count(e.CallSite, e.Endpoint)
				}
			}
			encoded, err := json.Marshal(sites)
			checkStudyErr(t, err)
			fmt.Println("bytes."+key, len(encoded))
			fmt.Println("lines."+key, correct)
			fmt.Println("sites."+key, total)
			if mode != "current" && (correct != 66 || total != len(labels)) {
				t.Fatal("measured navigation mismatch")
			}
		}
	}
}
