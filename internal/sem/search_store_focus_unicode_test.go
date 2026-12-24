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

// Stored and typed names fold to one key in any Unicode normal form, even a
// name only partly decomposed, so the focused load finds every definition
// exact resolution would.
func TestFoldSymbolNameIgnoresUnicodeNormalForm(t *testing.T) {
	want := foldSymbolName("caf\u00e9_na\u00efve")
	for _, name := range []string{"cafe\u0301_nai\u0308ve", "cafe\u0301_na\u00efve", "CAF\u00c9_NA\u00cfVE"} {
		if got := foldSymbolName(name); got != want {
			t.Errorf("foldSymbolName(%q) = %q, want %q", name, got, want)
		}
	}
	if foldSymbolName("caf\u00e8_na\u00efve") == want {
		t.Error("another accent folded to the same key")
	}
}

// A capital whose accented form has no precomposed capital (J with caron)
// still folds with its precomposed lowercase, as exact resolution matches
// them; letters with case-folding singletons keep their orbit.
func TestFoldSymbolNameMatchesCaseAcrossDecomposition(t *testing.T) {
	for _, pair := range [][2]string{
		{"J\u030c_total", "\u01f0_total"},
		{"\u212bngstr\u00f6m", "\u00e5ngstro\u0308m"},
		{"\u212aelvin", "kelvin"},
	} {
		if foldSymbolName(pair[0]) != foldSymbolName(pair[1]) {
			t.Errorf("%q and %q fold apart", pair[0], pair[1])
		}
	}
}
