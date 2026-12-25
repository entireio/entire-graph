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
	}
	absent := []string{
		"shop/order.proto IMPORTS other/money.proto",
		"Order@shop/order.proto USES_TYPE Money@other/money.proto",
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
