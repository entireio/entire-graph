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
// "from TYPE to", naming symbols by qualified name and files by path.
func semanticTierEdges(t *testing.T, dir string, profile Profile) []string {
	return semanticTierEdgesNamed(t, dir, profile, false)
}

// semanticTierEdgesNamed can also suffix each symbol with "@path".
func semanticTierEdgesNamed(t *testing.T, dir string, profile Profile, withFiles bool) []string {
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
		names[symbol.ID] = symbol.QualifiedName
		if withFiles {
			names[symbol.ID] += "@" + symbol.FilePath
		}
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

// Each fixture gives the cross-file edge its language could not resolve
// before: imports for all five languages, Clojure protocol methods and
// record constructors, F# inheritance and union cases, Haskell data
// constructors, R right-assigned functions and S4 classes, and Protocol
// Buffers field types. Each also holds a case that must stay unresolved.
func TestSemanticTierCrossFileEdges(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("the semantic tier for these languages is provided by the Rust engine")
	}
	for _, tc := range []struct {
		dir string
		// Required in both profiles.
		calls []string
		// Required in the full profile only.
		full []string
		// Never emitted.
		absent []string
	}{
		{
			dir: "clojure",
			calls: []string{
				"src/app/use.clj IMPORTS src/app/shapes.clj",
				"src/app/use.clj IMPORTS external:import:clojure.string",
				"src/app/square.clj IMPORTS src/app/shapes.clj",
				// Through the alias, a protocol method and a record's
				// positional and map constructors.
				"total CALLS Shape.area",
				"total CONSTRUCTS Circle",
				"from-map CONSTRUCTS Circle",
				// Through :refer.
				"referred CALLS unit",
				// An unqualified call keeps its edge beside a withheld
				// qualified one of the same name.
				"keeps CALLS unit",
				"Square.scale CONSTRUCTS Square",
			},
			full: []string{
				"Square IMPLEMENTS Shape",
				"Circle IMPLEMENTS Shape",
			},
			absent: []string{
				// The parameter shadows the protocol method.
				"shadowed CALLS Shape.area",
				// A record's own method definition is not a call.
				"Circle.area CALLS Shape.area",
				"Square.area CALLS Shape.area",
				// A parameter of each arity shadows the referred var, in
				// both profiles.
				"shadowed-arity CALLS unit",
				// The alias decides the namespace: b.other's area is not
				// the one called.
				"total CALLS area",
				// b.other declares no `missing`: app.shapes' is not it.
				"absent CALLS missing",
			},
		},
		{
			dir: "fsharp",
			calls: []string{
				"Use.fs IMPORTS Shapes.fs",
				"make CONSTRUCTS Shape.Circle",
				"makeSquare CONSTRUCTS Shape.Square",
			},
			full: []string{
				"Disc EXTENDS Base",
				"Disc INHERITS Base",
				"Disc IMPLEMENTS IDescribe",
			},
			absent: []string{
				// Patterns match a case; they do not construct one.
				"size CONSTRUCTS Shape.Circle",
				"size CONSTRUCTS Shape.Square",
				// Other.fs does not open Geo.
				"unopened CONSTRUCTS Shape.Circle",
			},
		},
		{
			dir: "haskell",
			calls: []string{
				"src/Geo/Use.hs IMPORTS src/Geo/Shapes.hs",
				"src/Other.hs IMPORTS src/Geo/Shapes.hs",
				"make CONSTRUCTS Shape.Circle",
				"makeSquare CONSTRUCTS Shape.Square",
			},
			absent: []string{
				"size CONSTRUCTS Shape.Circle",
				"area CONSTRUCTS Shape.Circle",
				// Other.hs imports only `area`.
				"unlisted CONSTRUCTS Shape.Circle",
				// S.Square is Geo.Shapes' constructor, not Extra's type.
				"makeSquare USES_TYPE Square",
				"makeSquare CONSTRUCTS Square",
			},
		},
		{
			dir: "r",
			calls: []string{
				"R/main.R IMPORTS R/classes.R",
				"R/main.R IMPORTS external:import:methods",
				"run CONSTRUCTS Circle",
				"run CALLS twice",
				"run CALLS area",
			},
			full: []string{
				"Circle EXTENDS Shape",
				"Circle INHERITS Shape",
			},
			absent: []string{
				// A function body extends over `->`: nothing is assigned.
				"run CALLS not_a_function",
			},
		},
		{
			dir: "protobuf",
			calls: []string{
				"shop/order.proto IMPORTS common/money.proto",
			},
			full: []string{
				"Order USES_TYPE Money",
				"Order USES_TYPE Currency",
				"Order USES_TYPE Order.Line",
				"Order.Line USES_TYPE Order.Line.Kind",
				"Shop.Get PARAM_TYPE Order",
				"Shop.Get RETURNS_TYPE Money",
			},
			absent: []string{
				"shop/order.proto IMPORTS external:import:common/money.proto",
			},
		},
	} {
		t.Run(tc.dir, func(t *testing.T) {
			for _, profile := range []Profile{ProfileFast, ProfileFull} {
				edges := semanticTierEdges(t, tc.dir, profile)
				want := tc.calls
				if profile == ProfileFull {
					want = append(slices.Clone(tc.calls), tc.full...)
				}
				for _, edge := range want {
					if !slices.Contains(edges, edge) {
						t.Errorf("%s: missing %q in\n%s", profile, edge, strings.Join(edges, "\n"))
					}
				}
				for _, edge := range tc.absent {
					if slices.Contains(edges, edge) {
						t.Errorf("%s: unexpected %q", profile, edge)
					}
				}
				if profile == ProfileFast {
					for _, edge := range tc.full {
						if slices.Contains(edges, edge) {
							t.Errorf("fast profile emitted the full-profile relation %q", edge)
						}
					}
				}
			}
		})
	}
}

// Two Protocol Buffers messages share a short name in different packages;
// an unqualified reference resolves in its own package only, and a file
// that is not imported is not searched.
func TestSemanticTierProtobufScopes(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("the semantic tier for these languages is provided by the Rust engine")
	}
	var money []string
	for _, edge := range semanticTierEdgesNamed(t, "protobuf", ProfileFull, true) {
		if strings.HasPrefix(edge, "Order@shop/order.proto USES_TYPE Money@") {
			money = append(money, edge)
		}
	}
	// `common.Money total` resolves; `Money unqualified` names shop.Money,
	// which does not exist, and other.Money is not imported.
	if want := []string{"Order@shop/order.proto USES_TYPE Money@common/money.proto"}; !slices.Equal(money, want) {
		t.Fatalf("got %q, want %q", money, want)
	}
}

// A decision the tree-based passes make bounds the ordinary name-only scans
// only for the same kind of reference: a union-case construction does not
// stand for a type annotation of the same name, and a qualifier through a
// module that re-exports another module decides nothing.
func TestSemanticTierDecisionsKeepIndependentReferences(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("the semantic tier for these languages is provided by the Rust engine")
	}
	edges := func(files map[string]string) []string {
		repo := t.TempDir()
		for path, content := range files {
			writeFile(t, repo, path, content)
		}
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
			out = append(out, names[edge.FromID]+" "+edge.Type+" "+names[edge.ToID])
		}
		return out
	}
	fsharp := edges(map[string]string{
		"Types.fs":  "module Types\ntype Circle = { R: int }\n",
		"Shapes.fs": "module Shapes\ntype Shape =\n    | Circle of int\n",
		"Use.fs":    "module Use\nopen Types\nlet make (c: Circle) = Shapes.Circle c.R\n",
	})
	for _, want := range []string{
		"make@Use.fs CONSTRUCTS Shape.Circle@Shapes.fs",
		"make@Use.fs USES_TYPE Circle@Types.fs",
		"make@Use.fs PARAM_TYPE Circle@Types.fs",
	} {
		if !slices.Contains(fsharp, want) {
			t.Errorf("missing %q in\n%s", want, strings.Join(fsharp, "\n"))
		}
	}
	haskell := edges(map[string]string{
		"src/Geo/Types.hs": "module Geo.Types where\ndata Point = Point Int Int\n",
		"src/Geo.hs":       "module Geo (module Geo.Types) where\nimport Geo.Types\n",
		"src/Shapes.hs":    "module Shapes where\ndata Shape = Circle Double\n",
		"src/Extra.hs":     "module Extra where\ndata Nope = Nope Int\n",
		"src/Use.hs":       "module Use where\nimport qualified Geo as G\nimport qualified Shapes as S\nfacade = G.Point 1 2\nmissing = S.Nope 3\n",
	})
	if want := "facade@src/Use.hs USES_TYPE Point@src/Geo/Types.hs"; !slices.Contains(haskell, want) {
		t.Errorf("missing %q in\n%s", want, strings.Join(haskell, "\n"))
	}
	// A facade that re-exports single items is not closed either.
	items := edges(map[string]string{
		"src/Geo/Types.hs": "module Geo.Types where\ndata Point = Point Int Int\n",
		"src/Geo.hs":       "module Geo (Point(..)) where\nimport Geo.Types\n",
		"src/Use.hs":       "module Use where\nimport qualified Geo as G\nfacade = G.Point 1 2\n",
	})
	if want := "facade@src/Use.hs USES_TYPE Point@src/Geo/Types.hs"; !slices.Contains(items, want) {
		t.Errorf("missing %q in\n%s", want, strings.Join(items, "\n"))
	}
	for _, edge := range haskell {
		// Shapes declares no Nope and re-exports nothing.
		if strings.HasPrefix(edge, "missing@") && strings.Contains(edge, "Nope") {
			t.Errorf("unexpected %q", edge)
		}
	}
}
