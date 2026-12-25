package sem

import (
	"bufio"
	"io"
	"reflect"
	"strings"
	"testing"
)

func TestIndexRelationTransport(t *testing.T) {
	const relation = "\x000\x00from\x00to\x00CALLS\x000.75\x00reason\x00scope\x00exact\x00symbol"
	const evidence = "\x00call\x00caller.go\x002\x003\x00α"
	want := RelationRecord{RecordType: "relation", FromID: "from", ToID: "to", Type: "CALLS", Confidence: 0.75, Reason: "reason", RelationScope: "scope", Resolution: "exact", TargetKind: "symbol", WarningCodes: []string{}}
	d := indexDecoder{bufio.NewReaderSize(strings.NewReader(relation+"\n"+relation+evidence+"\n"+`{"record_type":"done"}`+"\n"), 16)}
	for i := range 2 {
		if i == 1 {
			want.Evidence = []Evidence{{Kind: "call", FilePath: "caller.go", StartLine: 2, EndLine: 3, Detail: "α"}}
		}
		var r providerRelation
		if err := d.Decode(&r); err != nil || !reflect.DeepEqual(r.RelationRecord, want) {
			t.Fatalf("row %d: %+v %v", i, r, err)
		}
	}
	var done providerRelation
	if err := d.Decode(&done); err != nil || done.RecordType != "done" || d.Decode(&done) != io.EOF {
		t.Fatalf("trailer %+v: %v", done, err)
	}
	for _, bad := range []string{relation, relation + "\x00\n", "\x00\n", strings.Replace(relation, "0.75", "NaN", 1) + "\n", relation + evidence + "\x00more\n"} {
		r := indexDecoder{bufio.NewReader(strings.NewReader(bad))}
		if r.Decode(new(providerRelation)) == nil {
			t.Fatalf("accepted %q", bad)
		}
	}
}
