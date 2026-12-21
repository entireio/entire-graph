package sem

import "testing"

func TestIndexSymbolCountsIndependentFields(t *testing.T) {
	var counts *IndexSymbolCounts
	counts.Add("ignored", "ignored")
	counts = &IndexSymbolCounts{}
	counts.Add("function", "a.go")
	counts.Add("function", "")
	counts.Add("", "a.go")
	counts.Add("type", "b.go")
	if len(counts.Kinds) != 2 || counts.Kinds["function"] != 2 || counts.Kinds["type"] != 1 {
		t.Fatalf("symbol kinds = %v", counts.Kinds)
	}
	if len(counts.Files) != 2 || counts.Files["a.go"] != 2 || counts.Files["b.go"] != 1 {
		t.Fatalf("files = %v", counts.Files)
	}
}
