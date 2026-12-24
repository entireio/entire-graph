package sem

import "testing"

// The focused load narrows by --file with the comparison exact resolution
// makes, so a path typed in the other Unicode normal form keeps the fast
// path instead of falling back to the full snapshot.
func TestFocusedSymbolRowMeetsFileInEitherNormalForm(t *testing.T) {
	row := focusedSymbolRow{filePath: "caf\u00e9/a.py", kind: "function"}
	for _, file := range []string{"caf\u00e9/a.py", "cafe\u0301/a.py", "CAF\u00c9/A.PY"} {
		if !row.meets(SnapshotFocus{File: file, Kind: "Function"}) {
			t.Errorf("--file %q does not select %q", file, row.filePath)
		}
	}
	if row.meets(SnapshotFocus{File: "caf\u00e8/a.py"}) {
		t.Error("another accent selected the file")
	}
}
