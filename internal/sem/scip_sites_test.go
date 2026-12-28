package sem

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"reflect"
	"strings"
	"testing"

	scippb "github.com/scip-code/scip/bindings/go/scip"
)

func TestSCIPSiteAcknowledgement(t *testing.T) {
	for _, header := range []string{"[2,0]", "[2,0,0]", "[2,0,0,0]", "[2,1,0,1]", "[2,0,1,1]", "[2,0,0,1]"} {
		for _, request := range []bool{false, true} {
			p := &rustProvider{full: true, decoder: json.NewDecoder(strings.NewReader(header))}
			acknowledged := false
			if request {
				p.scip = &scipSiteSink{begin: func() { acknowledged = true }}
			}
			wantOK := (request && header == "[2,0,0,1]") || (!request && header == "[2,0]")
			err := p.files(t.Context(), nil)
			if (err == nil) != wantOK || acknowledged != (request && wantOK) {
				t.Fatalf("requested=%v header=%s: %v", request, header, err)
			}
		}
	}
}

func TestSCIPSiteCancellation(t *testing.T) {
	p, encoder := siteProvider(t, siteFrame)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := p.decodeSCIPRelation(ctx, new(rustRelationRow)); err != context.Canceled || len(encoder.sites) != 0 {
		t.Fatalf("canceled site stream: %v, sites=%d", err, len(encoder.sites))
	}
}

func TestSCIPDiskEncoding(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	for _, tc := range []struct {
		name, extra string
		want        scippb.TextEncoding
		oversize    bool
	}{
		{"UTF-8", "// €\n", scippb.TextEncoding_UTF8, false},
		{"UTF-8 BOM", "\ufeff// €\n", scippb.TextEncoding_UTF8, false},
		{"mixed", "// \x80\n", scippb.TextEncoding_UnspecifiedTextEncoding, false},
		{"damaged", "// €€\xff\n", scippb.TextEncoding_UnspecifiedTextEncoding, false},
		{"oversize", "// " + strings.Repeat("a", 64), scippb.TextEncoding_UnspecifiedTextEncoding, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			writeFile(t, repo, "a.rs", tc.extra)
			writeFile(t, repo, "b.rs", "fn target() {}\n")
			opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull, MaxParseBytes: 32}
			var out bytes.Buffer
			encoder := NewSCIPSnapshotEncoder(&out, "")
			encoder.ConfigureSnapshot(&opts)
			if err := StreamSnapshot(t.Context(), repo, "test", opts, encoder.Encode); err != nil {
				t.Fatal(err)
			}
			index := decodeSCIPIndex(t, out.Bytes())
			if got := index.GetMetadata().GetTextDocumentEncoding(); got != tc.want || len(index.Documents) != 2 {
				t.Fatalf("disk encoding = %v for %d documents, want %v for both", got, len(index.Documents), tc.want)
			}
			if tc.oversize {
				failures := encoder.summary.PartialFailures
				if len(failures) != 1 || failures[0].Code != "E_FILE_TOO_LARGE" || failures[0].FilePath != "a.rs" {
					t.Errorf("expected only a.rs to exceed the size limit, got %v", failures)
				}
			}
			for _, doc := range index.Documents {
				if doc.Text != "" || doc.PositionEncoding != scippb.PositionEncoding_UTF8CodeUnitOffsetFromLineStart {
					t.Errorf("%s: embedded %d bytes, position encoding %v", doc.RelativePath, len(doc.Text), doc.PositionEncoding)
				}
			}
		})
	}
}

const siteFrame = `{"record_type":"scip_site","file_path":"a.go","from_id":"a","to_id":"b","type":"CALLS","sites":[[0,0,0,1]]}`

func siteProvider(t *testing.T, frames string) (*rustProvider, *SCIPSnapshotEncoder) {
	t.Helper()
	encoder := NewSCIPSnapshotEncoder(io.Discard, "")
	var options ProviderSnapshotOptions
	encoder.ConfigureSnapshot(&options)
	p := &rustProvider{full: true, scip: options.scip, decoder: json.NewDecoder(strings.NewReader("[2,0,0,1]\n" + frames + `{"record_type":"done"}`))}
	if err := p.files(t.Context(), nil); err != nil {
		t.Fatal(err)
	}
	for _, record := range []any{
		SnapshotHeader{RepoKey: "local/demo"},
		FileRecord{ID: "file", Path: "a.go", Language: "Go", Bytes: 120, Lines: 5},
		SymbolRecord{ID: "a", Name: "A", FilePath: "a.go", Language: "Go", StartLine: 1, EndLine: 4, Kind: "function"},
		SymbolRecord{ID: "b", Name: "B", FilePath: "a.go", Language: "Go", StartLine: 5, EndLine: 5, Kind: "function"},
	} {
		if err := encoder.Encode(record); err != nil {
			t.Fatal(err)
		}
	}
	return p, encoder
}

func TestSCIPSiteProtocolRejectsMalformedFrames(t *testing.T) {
	for name, bad := range map[string]string{
		"wrong owner":        strings.Replace(siteFrame, `"a"`, `"other"`, 1),
		"wrong document":     strings.Replace(siteFrame, "a.go", "b.go", 1),
		"unsupported family": strings.Replace(siteFrame, "CALLS", "DATA_FLOWS", 1),
		"missing range":      strings.Replace(siteFrame, "[0,0,0,1]", "", 1),
		"short":              strings.Replace(siteFrame, "[0,0,0,1]", "[0,0,1]", 1),
		"long":               strings.Replace(siteFrame, "[0,0,0,1]", "[0,0,0,1,0]", 1),
		"null":               strings.Replace(siteFrame, "[0,0,0,1]", "[null,0,0,1]", 1),
		"negative":           strings.Replace(siteFrame, "[0,0,0,1]", "[0,-1,0,1]", 1),
		"empty":              strings.Replace(siteFrame, "[0,0,0,1]", "[0,1,0,1]", 1),
		"wide":               strings.Replace(siteFrame, "[0,0,0,1]", "[0,0,2,1]", 1),
		"past last line":     strings.Replace(siteFrame, "[0,0,0,1]", "[5,0,5,1]", 1),
		"past end":           strings.Replace(siteFrame, "[0,0,0,1]", "[0,0,0,121]", 1),
		"overflow":           strings.Replace(siteFrame, "[0,0,0,1]", "[0,0,0,2147483648]", 1),
		"oversized batch":    strings.Replace(siteFrame, "[0,0,0,1]", strings.Repeat("[0,0,0,1],", 4096)+"[0,0,0,1]", 1),
		"truncated":          siteFrame[:len(siteFrame)-1],
	} {
		t.Run(name, func(t *testing.T) {
			p, _ := siteProvider(t, bad)
			if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err == nil {
				t.Fatal("accepted bad site")
			}
		})
	}
}

func TestSCIPUnmatchedBatchIsOmitted(t *testing.T) {
	p, encoder := siteProvider(t, siteFrame)
	if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
		t.Fatal(err)
	}
	if err := encoder.Encode(SnapshotSummary{}); err != nil {
		t.Fatal(err)
	}
	if note := encoder.OmissionNote(); note.ReferenceSites.OmittedSites != 1 || note.EmittedReferences != 0 || note.EmittedDefinitions != 2 {
		t.Fatalf("orphan accounting: %+v %+v", note, note.ReferenceSites)
	}
}

func TestSCIPSiteProjectionAccounting(t *testing.T) {
	// Cover an origin at byte zero, a dropped site, an omitted mapping,
	// a duplicate, an absent target and two kinds of unmeasured relation.
	p, encoder := siteProvider(t, siteFrame+
		strings.Replace(siteFrame, `"b"`, `"unknown"`, 1)+
		strings.Replace(siteFrame, `[[0,0,0,1]]`, `[],"sites_dropped":2,"sites_omitted":3`, 1)+
		strings.Replace(siteFrame, "CALLS", "ASYNC_CALLS", 1))
	var row rustRelationRow
	if err := p.decodeSCIPRelation(t.Context(), &row); err != nil || row.RecordType != "done" {
		t.Fatalf("trailer: %+v, %v", row, err)
	}
	for _, r := range []RelationRecord{
		{FromID: "a", ToID: "b", Type: "CALLS"},
		{FromID: "a", ToID: "b", Type: "ASYNC_CALLS"},
		{FromID: "a", ToID: "unknown", Type: "CALLS"},
		{FromID: "a", ToID: "b", Type: "IMPLEMENTS"},
		{FromID: "file", ToID: "b", Type: "CALLS"},
		{FromID: "a", ToID: "b", Type: "DATA_FLOWS"},
	} {
		// Even one line of real native evidence is not a token range.
		r.Evidence = []Evidence{{FilePath: "a.go", StartLine: 2, EndLine: 2}}
		if err := encoder.Encode(r); err != nil {
			t.Fatal(err)
		}
	}
	data, err := encoder.marshalIndex()
	if err != nil {
		t.Fatal(err)
	}
	index := decodeSCIPIndex(t, data)
	note := encoder.OmissionNote()
	requireSCIPRelationAccounting(t, note, 0, 1, 2, map[string]int{"DATA_FLOWS": 1})
	report := note.ReferenceSites
	if note.EmittedDefinitions != 2 || note.EmittedReferences != 1 || note.EmittedImplementations != 1 ||
		report == nil || report.DuplicateSites != 1 || report.OmittedSites != 4 || report.TruncatedSites != 2 {
		t.Fatalf("accounting: %+v %+v", note, report)
	}
	want := map[string]*SCIPReferenceCoverage{
		"CALLS":       {Relations: 3, MissingTarget: 1, MissingEvidence: 1, Emitted: 1},
		"ASYNC_CALLS": {Relations: 1},
		"IMPLEMENTS":  {Relations: 1, MissingEvidence: 1},
	}
	if !reflect.DeepEqual(report.ByLanguage["Go"], want) {
		t.Fatalf("language coverage = %+v", report.ByLanguage)
	}
	doc := index.Documents[0]
	if len(doc.Occurrences) != 3 || len(doc.Symbols[0].Relationships) != 1 || !doc.Symbols[0].Relationships[0].IsImplementation {
		t.Fatalf("expected definitions, one reference and one implementation: %v", doc)
	}
	for _, occ := range doc.Occurrences {
		if occ.SymbolRoles&int32(scippb.SymbolRole_Definition) == 0 {
			span, ok := occ.SourceRange()
			if !ok || span != (scippb.Range{End: scippb.Position{Character: 1}}) || occ.Symbol != doc.Symbols[1].Symbol {
				t.Errorf("bad origin occurrence: %v", occ)
			}
		}
	}
	again, err := encoder.marshalIndex()
	if err != nil || !bytes.Equal(data, again) || !reflect.DeepEqual(note, encoder.OmissionNote()) {
		t.Fatalf("projection changed on second marshal: %v", err)
	}
	detached := encoder.OmissionNote()
	detached.ReferenceSites.ByLanguage["Go"]["CALLS"].Relations++
	if !reflect.DeepEqual(note, encoder.OmissionNote()) {
		t.Fatal("returned note aliases encoder state")
	}
}

func TestSCIPSitesPreserveNativeRecords(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	writeFile(t, repo, "a.go", "package p\nfunc work() {}\nfunc run() { work(); go work() }\n")
	writeFile(t, repo, "b.rs", "fn task() {}\nfn run() { task(); task() }\n")
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	var wantNative bytes.Buffer
	if err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, 1, json.NewEncoder(&wantNative).Encode); err != nil {
		t.Fatal(err)
	}
	var wantIndex []byte
	var wantNote SCIPOmissionNote
	for _, workers := range []int{1, 4} {
		var native, index bytes.Buffer
		stream := json.NewEncoder(&native)
		encoder := NewSCIPSnapshotEncoder(&index, "")
		encoder.ConfigureSnapshot(&opts)
		err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, workers, func(record any) error {
			if err := stream.Encode(record); err != nil {
				return err
			}
			return encoder.Encode(record)
		})
		if err != nil {
			t.Fatal(err)
		}
		if !bytes.Equal(native.Bytes(), wantNative.Bytes()) {
			t.Errorf("%d workers: native records changed", workers)
		}
		note := encoder.OmissionNote()
		if note.ReferenceSites == nil || note.EmittedReferences != 4 {
			t.Fatalf("unexpected note: %+v", note)
		}
		if workers == 1 {
			wantIndex, wantNote = index.Bytes(), note
		} else if !bytes.Equal(index.Bytes(), wantIndex) || !reflect.DeepEqual(note, wantNote) {
			t.Error("parallel SCIP export changed")
		}
	}
}

// Test every family independently: at one position imports and field uses
// carry roles, while construction and invocation use the plain reference role.
func TestSCIPSiteReferenceFamilies(t *testing.T) {
	for _, family := range []string{
		"IMPORTS", "CALLS", "CONSTRUCTS", "ASYNC_CALLS", "EXTENDS", "INHERITS",
		"IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE",
		"READS_FIELD", "WRITES_FIELD", "ACCESSES", "X-ENTIRE:REFERENCES",
	} {
		t.Run(family, func(t *testing.T) {
			wire := strings.Replace(siteFrame, "CALLS", family, 1)
			p, encoder := siteProvider(t, wire)
			if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
				t.Fatal(err)
			}
			if err := encoder.Encode(RelationRecord{FromID: "a", ToID: "b", Type: family}); err != nil {
				t.Fatal(err)
			}
			data, err := encoder.marshalIndex()
			if err != nil {
				t.Fatal(err)
			}
			doc := decodeSCIPIndex(t, data).Documents[0]
			note := encoder.OmissionNote()
			role := map[string]scippb.SymbolRole{
				"IMPORTS":      scippb.SymbolRole_Import,
				"READS_FIELD":  scippb.SymbolRole_ReadAccess,
				"WRITES_FIELD": scippb.SymbolRole_WriteAccess,
			}[family]
			c := note.ReferenceSites.ByLanguage["Go"][family]
			if c == nil || *c != (SCIPReferenceCoverage{Relations: 1, Emitted: 1}) || note.EmittedReferences != 1 {
				t.Fatalf("unexpected %s coverage %+v", family, c)
			}
			for _, occ := range doc.Occurrences {
				if occ.SymbolRoles&int32(scippb.SymbolRole_Definition) == 0 && occ.Symbol == doc.Symbols[1].Symbol && occ.SymbolRoles == int32(role) {
					return
				}
			}
			t.Errorf("missing %s occurrence with role %v", family, role)
		})
	}
}

// Two independent producers can exceed the edge budget together. Deliver
// the earliest site in the last frame and repeat a boundary site to check
// that the budget applies to distinct ranges in source order.
func TestSCIPSiteBudgetAcrossFrames(t *testing.T) {
	const limit = 4096
	var rows []string
	for i := 1; i <= limit; i++ {
		rows = append(rows, fmt.Sprintf("[0,%d,0,%d]", i, i+1))
	}
	full := strings.Replace(siteFrame, "[0,0,0,1]", strings.Join(rows, ","), 1)
	early := strings.Replace(siteFrame, "[[0,0,0,1]]", `[[0,0,0,1],[0,1,0,2]],"sites_dropped":5`, 1)
	provider := func(frames string) (*rustProvider, *SCIPSnapshotEncoder) {
		p, encoder := siteProvider(t, frames)
		file := encoder.files["a.go"]
		file.Bytes = limit + 1
		encoder.files[file.Path] = file
		return p, encoder
	}
	bad := strings.Replace(siteFrame, "[0,0,0,1]", "[5,0,5,1]", 1)
	if p, _ := provider(full + bad); p.decodeSCIPRelation(t.Context(), new(rustRelationRow)) == nil {
		t.Fatal("accepted an out-of-file range after exhausting the budget")
	}
	var first []byte
	for _, frames := range []string{full + early, early + full} {
		p, encoder := provider(frames)
		if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
			t.Fatal(err)
		}
		if err := encoder.Encode(RelationRecord{FromID: "a", ToID: "b", Type: "CALLS"}); err != nil {
			t.Fatal(err)
		}
		data, err := encoder.marshalIndex()
		if err != nil {
			t.Fatal(err)
		}
		note := encoder.OmissionNote()
		if note.EmittedReferences != limit || note.ReferenceSites.TruncatedSites != 6 || note.ReferenceSites.DuplicateSites != 1 {
			t.Fatalf("references=%d sites=%+v", note.EmittedReferences, note.ReferenceSites)
		}
		if first != nil && !bytes.Equal(first, data) {
			t.Error("frame order changed the index")
		}
		first = data
		var n int32
		for _, occ := range decodeSCIPIndex(t, data).Documents[0].Occurrences {
			if occ.SymbolRoles&int32(scippb.SymbolRole_Definition) != 0 {
				continue
			}
			site, ok := occ.SourceRange()
			if !ok || site.Start.Character != n || site.End.Character != n+1 {
				t.Fatalf("site %d = %v", n, site)
			}
			n++
		}
		if n != limit {
			t.Fatalf("decoded %d references", n)
		}
	}
}

func TestSCIPRepeatedRelationCannotMaskAnOrphan(t *testing.T) {
	orphan := strings.Replace(siteFrame, `"b"`, `"other"`, 1)
	orphan = strings.Replace(orphan, "[[0,0,0,1]]", `[[0,0,0,1]],"sites_dropped":2,"sites_omitted":3`, 1)
	p, encoder := siteProvider(t, siteFrame+orphan)
	if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
		t.Fatal(err)
	}
	for range 3 {
		if err := encoder.Encode(RelationRecord{FromID: "a", ToID: "b", Type: "CALLS"}); err != nil {
			t.Fatal(err)
		}
		if _, err := encoder.marshalIndex(); err != nil {
			t.Fatal(err)
		}
		note := encoder.OmissionNote()
		sites := note.ReferenceSites
		if note.EmittedReferences != 1 || sites.TruncatedSites != 2 || sites.OmittedSites != 4 || sites.DuplicateSites != 0 || sites.ByLanguage["Go"]["CALLS"].Relations != 1 {
			t.Fatalf("reference accounting: %+v %+v", note, sites)
		}
	}
}

// Local numbering restarts in each document. A cross-file target must not
// silently bind to a different closure just because both are "local 0".
func TestSCIPLocalTargetsStayInTheirDocument(t *testing.T) {
	for _, mode := range []string{"legacy", "measured"} {
		t.Run(mode, func(t *testing.T) {
			var out bytes.Buffer
			encoder := NewSCIPSnapshotEncoder(&out, "")
			measured := mode == "measured"
			if measured {
				encoder.beginSCIPSites()
			}
			emit := func(record any) {
				t.Helper()
				if err := encoder.Encode(record); err != nil {
					t.Fatal(err)
				}
			}
			emit(SnapshotHeader{RepoKey: "local/demo"})
			for _, name := range []string{"a", "b"} {
				emit(FileRecord{ID: "file-" + name, Path: name, Language: "Python", Lines: 5, Bytes: 100})
				emit(SymbolRecord{ID: name, Name: "nested", FilePath: name, Kind: "function", StartLine: 1, Local: true})
			}
			emit(SymbolRecord{ID: "caller", Name: "caller", FilePath: "a", Language: "Python", ContainerID: "b", StartLine: 2})
			emit(RelationRecord{Type: "CONTAINS", FromID: "b", ToID: "caller"})
			for i, edge := range []scipEdge{
				{"caller", "b", "CALLS"}, {"caller", "b", "OVERRIDES"},
				{"caller", "a", "CALLS"}, {"file-a", "a", "CALLS"},
			} {
				line := int32(i + 1)
				if measured {
					if err := encoder.addSCIPSites(edge, "a", scipWireSites{{line, 0, line, 1}}, 0, 0); err != nil {
						t.Fatal(err)
					}
				}
				emit(RelationRecord{Type: edge.kind, FromID: edge.from, ToID: edge.to,
					Evidence: []Evidence{{FilePath: "a", StartLine: int(line) + 1}}})
			}
			if !measured {
				// Neither an unknown source nor out-of-document evidence can
				// manufacture a reference in a different document.
				emit(RelationRecord{Type: "CALLS", ToID: "a", Evidence: []Evidence{{FilePath: "b", StartLine: 2}}})
				emit(RelationRecord{Type: "CALLS", FromID: "caller", ToID: "a", Evidence: []Evidence{{FilePath: "b", StartLine: 2}}})
			}
			emit(SnapshotSummary{})
			note := encoder.OmissionNote()
			if measured {
				requireSCIPRelationAccounting(t, note, 1, 2, 0, map[string]int{})
				if note.ReferenceSites.OmittedSites != 2 || note.ReferenceSites.ByLanguage["Python"]["CALLS"].MissingTarget != 1 {
					t.Fatalf("unexpected omitted site counts: %+v", note.ReferenceSites)
				}
			} else {
				requireSCIPRelationAccounting(t, note, 1, 3, 1, map[string]int{})
			}
			if note.EmittedReferences != 2 || note.EmittedImplementations != 0 {
				t.Fatalf("unexpected reference or implementation count: %+v", note)
			}
			index := decodeSCIPIndex(t, out.Bytes())
			for _, doc := range index.Documents {
				for _, info := range doc.Symbols {
					if info.EnclosingSymbol != "" || len(info.Relationships) != 0 {
						t.Fatalf("cross-document local metadata: %v", info)
					}
				}
				for _, occ := range doc.Occurrences {
					if scippb.SymbolRole_Definition.Matches(occ) {
						continue
					}
					r, ok := occ.SourceRange()
					if !ok || doc.RelativePath != "a" || occ.Symbol != "local 0" || r.Start.Line < 3 {
						t.Fatalf("unexpected reference in %s: %v", doc.RelativePath, occ)
					}
				}
			}
		})
	}
}

func TestSCIPLegacyCoincidentEvidence(t *testing.T) {
	records := []any{
		SnapshotHeader{RepoKey: "local/demo"},
		FileRecord{ID: "file", Path: "main.go", Language: "Go"},
		SymbolRecord{ID: "f", Name: "fire", FilePath: "main.go", StartLine: 1},
		SymbolRecord{ID: "g", Name: "other", FilePath: "main.go", StartLine: 1},
	}
	// Duplicate and asynchronous evidence should collapse, but the same
	// line can still refer to a different symbol or use a different role.
	for _, edge := range []scipEdge{
		{"file", "f", "CALLS"}, {"file", "g", "CALLS"}, {"file", "f", "ASYNC_CALLS"},
		{"file", "f", "READS_FIELD"}, {"file", "f", "WRITES_FIELD"},
	} {
		records = append(records, RelationRecord{Type: edge.kind, FromID: edge.from, ToID: edge.to,
			Evidence: []Evidence{{FilePath: "main.go", StartLine: 1}, {FilePath: "main.go", StartLine: 1}}})
	}
	index, note := encodeSCIP(t, append(records, SnapshotSummary{})...)
	requireSCIPRelationAccounting(t, note, 0, 0, 0, map[string]int{})
	if note.EmittedDefinitions != 2 || note.EmittedReferences != 4 || len(index.Documents[0].Occurrences) != 6 {
		t.Fatalf("unexpected occurrence counts: %+v", note)
	}
}

// Exercise the wire consumer as well as the resolver. A Rust lookup path in
// a site frame can invalidate an otherwise correct snapshot at this boundary.
func TestSCIPRattleSourcePath(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := t.TempDir()
	writeFile(t, repo, "src/lib.rt", "fn target() {}\nfn run() { target(); }\n")
	var out bytes.Buffer
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	encoder := NewSCIPSnapshotEncoder(&out, "")
	encoder.ConfigureSnapshot(&opts)
	if err := StreamSnapshot(t.Context(), repo, "test", opts, encoder.Encode); err != nil {
		t.Fatal(err)
	}
	idx := decodeSCIPIndex(t, out.Bytes())
	if len(idx.Documents) != 1 || idx.Documents[0].RelativePath != "src/lib.rt" {
		t.Fatalf("unexpected documents: %v", idx.Documents)
	}
	for _, site := range idx.Documents[0].Occurrences {
		span, ok := site.SourceRange()
		if ok && span.Start.Line == 1 && span.Start.Character == 11 && span.End.Character == 17 && !scippb.SymbolRole_Definition.Matches(site) && site.Symbol != "" {
			return
		}
	}
	t.Fatalf("missing call to target: %v", idx.Documents[0].Occurrences)
}
