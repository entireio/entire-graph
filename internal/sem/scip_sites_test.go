package sem

import (
	"bytes"
	"context"
	"encoding/json"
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
			if request {
				p.scip = NewSCIPSnapshotEncoder(io.Discard, "")
			}
			wantOK := (request && header == "[2,0,0,1]") || (!request && header == "[2,0]")
			err := p.files(t.Context(), nil)
			if (err == nil) != wantOK || (request && (p.scip.sites != nil) != wantOK) {
				t.Fatalf("requested=%v header=%s: %v", request, header, err)
			}
		}
	}
}

func TestSCIPSiteCancellation(t *testing.T) {
	p := siteProvider(t, siteFrame)
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := p.decodeSCIPRelation(ctx, new(rustRelationRow)); err != context.Canceled || len(p.scip.sites) != 0 {
		t.Fatalf("canceled site stream: %v, sites=%d", err, len(p.scip.sites))
	}
}

const siteFrame = `{"record_type":"scip_site","file_path":"a.go","from_id":"a","to_id":"b","type":"CALLS","sites":[[0,0,0,1]]}`

func siteProvider(t *testing.T, frames string) *rustProvider {
	t.Helper()
	p := &rustProvider{full: true, scip: NewSCIPSnapshotEncoder(io.Discard, ""), decoder: json.NewDecoder(strings.NewReader("[2,0,0,1]\n" + frames + `{"record_type":"done"}`))}
	if err := p.files(t.Context(), nil); err != nil {
		t.Fatal(err)
	}
	for _, record := range []any{
		SnapshotHeader{RepoKey: "local/demo"},
		FileRecord{ID: "file", Path: "a.go", Language: "Go", Bytes: 120, Lines: 5},
		SymbolRecord{ID: "a", Name: "A", FilePath: "a.go", Language: "Go", StartLine: 1, EndLine: 4, Kind: "function"},
		SymbolRecord{ID: "b", Name: "B", FilePath: "a.go", Language: "Go", StartLine: 5, EndLine: 5, Kind: "function"},
	} {
		if err := p.scip.Encode(record); err != nil {
			t.Fatal(err)
		}
	}
	return p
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
		"oversized total":    siteFrame + strings.Replace(siteFrame, "[0,0,0,1]", strings.Repeat("[0,0,0,1],", 4095)+"[0,0,0,1]", 1),
		"truncated":          siteFrame[:len(siteFrame)-1],
	} {
		t.Run(name, func(t *testing.T) {
			p := siteProvider(t, bad)
			if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err == nil {
				t.Fatal("accepted bad site")
			}
		})
	}
	p := siteProvider(t, siteFrame)
	if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
		t.Fatal(err)
	}
	if err := p.scip.Encode(SnapshotSummary{}); err == nil {
		t.Fatal("accepted orphan site")
	}
}

func TestSCIPSiteProjectionAccounting(t *testing.T) {
	// Cover an origin at byte zero, a dropped site, an omitted mapping,
	// a duplicate, an absent target and two kinds of unmeasured relation.
	p := siteProvider(t, siteFrame+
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
		if err := p.scip.Encode(r); err != nil {
			t.Fatal(err)
		}
	}
	data, err := p.scip.marshalIndex()
	if err != nil {
		t.Fatal(err)
	}
	index := decodeSCIPIndex(t, data)
	note := p.scip.OmissionNote()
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
	again, err := p.scip.marshalIndex()
	if err != nil || !bytes.Equal(data, again) || !reflect.DeepEqual(note, p.scip.OmissionNote()) {
		t.Fatalf("projection changed on second marshal: %v", err)
	}
	detached := p.scip.OmissionNote()
	detached.ReferenceSites.ByLanguage["Go"]["CALLS"].Relations++
	if !reflect.DeepEqual(note, p.scip.OmissionNote()) {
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
			p := siteProvider(t, wire)
			if err := p.decodeSCIPRelation(t.Context(), new(rustRelationRow)); err != nil {
				t.Fatal(err)
			}
			if err := p.scip.Encode(RelationRecord{FromID: "a", ToID: "b", Type: family}); err != nil {
				t.Fatal(err)
			}
			data, err := p.scip.marshalIndex()
			if err != nil {
				t.Fatal(err)
			}
			doc := decodeSCIPIndex(t, data).Documents[0]
			note := p.scip.OmissionNote()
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
