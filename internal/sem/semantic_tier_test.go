package sem

import (
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// semanticTierEdges builds a snapshot of one testdata/semantic-tier fixture
// and lists its relations other than DEFINES and CONTAINS as
// "from TYPE to", naming files by path and symbols as "name@path".
func semanticTierEdges(t *testing.T, dir string, profile Profile) []string {
	t.Helper()
	repo := t.TempDir()
	root := filepath.Join("testdata", "semantic-tier", dir)
	err := filepath.WalkDir(root, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || entry.IsDir() {
			return err
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return err
		}
		rel, err := filepath.Rel(root, path)
		if err != nil {
			return err
		}
		writeFile(t, repo, filepath.ToSlash(rel), string(data))
		return nil
	})
	if err != nil {
		t.Fatal(err)
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
	if err != nil {
		t.Fatal(err)
	}
	names := map[string]string{}
	for _, file := range snap.Files {
		names[file.ID] = file.Path
	}
	for _, symbol := range snap.Symbols {
		names[symbol.ID] = symbol.QualifiedName + "@" + symbol.FilePath
	}
	var edges []string
	for _, edge := range snap.Relations {
		if edge.Type == "CONTAINS" || edge.Type == "DEFINES" {
			continue
		}
		to, ok := names[edge.ToID]
		if !ok {
			to = edge.ToID
		}
		edges = append(edges, names[edge.FromID]+" "+edge.Type+" "+to)
	}
	slices.Sort(edges)
	return edges
}

// The Protocol Buffers fixture gives the cross-file import and type edges.
// `Money unqualified` names shop.Money, which does not exist, and
// other/money.proto is not imported, so neither may resolve there.
func TestSemanticTierProtobufCrossFileEdges(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Protocol Buffers type references are provided by the Rust engine")
	}
	imports := []string{
		"shop/order.proto IMPORTS common/money.proto",
		// The external target stays beside the local file.
		"shop/order.proto IMPORTS external:import:common/money.proto",
	}
	types := []string{
		"Order@shop/order.proto USES_TYPE Money@common/money.proto",
		"Order@shop/order.proto USES_TYPE Currency@common/money.proto",
		"Order@shop/order.proto USES_TYPE Order.Line@shop/order.proto",
		"Order.Line@shop/order.proto USES_TYPE Order.Line.Kind@shop/order.proto",
		"Shop.Get@shop/order.proto PARAM_TYPE Order@shop/order.proto",
		"Shop.Get@shop/order.proto RETURNS_TYPE Money@common/money.proto",
		// The name is read as authored, not through the proto2 label mask.
		"M@compat/c.proto USES_TYPE T@compat/o.proto",
	}
	absent := []string{
		"shop/order.proto IMPORTS other/money.proto",
		"Order@shop/order.proto USES_TYPE Money@other/money.proto",
		"M@compat/c.proto USES_TYPE T@compat/r.proto",
	}
	for _, profile := range []Profile{ProfileFast, ProfileFull} {
		edges := semanticTierEdges(t, "protobuf", profile)
		for _, edge := range imports {
			if !slices.Contains(edges, edge) {
				t.Errorf("%s: missing %q in\n%s", profile, edge, strings.Join(edges, "\n"))
			}
		}
		for _, edge := range types {
			// Type relations belong to the full profile.
			if got := slices.Contains(edges, edge); got != (profile == ProfileFull) {
				t.Errorf("%s: %q present=%v in\n%s", profile, edge, got, strings.Join(edges, "\n"))
			}
		}
		for _, edge := range absent {
			if slices.Contains(edges, edge) {
				t.Errorf("%s: unexpected %q", profile, edge)
			}
		}
	}
}

// An import outside the workspace could declare any name that is not fully
// qualified, so only a leading-dot name gets a type edge beside it. Without
// that import, the same name resolves.
func TestSemanticTierProtobufUnresolvedImportIsFailSafe(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("Protocol Buffers type references are provided by the Rust engine")
	}
	edges := func(imports string) []string {
		repo := t.TempDir()
		writeFile(t, repo, "time.proto", "syntax = \"proto3\";\nmessage Timestamp {}\n")
		writeFile(t, repo, "api/event.proto", "syntax = \"proto3\";\npackage google.protobuf;\n"+imports+
			"import \"time.proto\";\nmessage Event { Timestamp at = 1; }\nmessage Rooted { .Timestamp at = 1; }\n")
		snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
		if err != nil {
			t.Fatal(err)
		}
		names := map[string]string{}
		for _, symbol := range snap.Symbols {
			names[symbol.ID] = symbol.QualifiedName + "@" + symbol.FilePath
		}
		var out []string
		for _, edge := range snap.Relations {
			if edge.Type == "USES_TYPE" {
				out = append(out, names[edge.FromID]+" USES_TYPE "+names[edge.ToID])
			}
		}
		return out
	}
	const event = "Event@api/event.proto USES_TYPE Timestamp@time.proto"
	const rooted = "Rooted@api/event.proto USES_TYPE Timestamp@time.proto"
	uncertain := edges("import \"google/protobuf/timestamp.proto\";\n")
	if slices.Contains(uncertain, event) || !slices.Contains(uncertain, rooted) {
		t.Errorf("with the unresolved import: got %q, want only %q", uncertain, rooted)
	}
	resolved := edges("")
	if !slices.Contains(resolved, event) || !slices.Contains(resolved, rooted) {
		t.Errorf("control: got %q, want %q and %q", resolved, event, rooted)
	}
}
