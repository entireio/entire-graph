package cli

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
)

// defFixtureSnapshot is the shape the reported defect had: a type `Edit` whose
// associated functions live in a separate `impl` block, and a DIFFERENT type
// `Fix` whose field and method are both spelled `edits` — a name-substring
// lookup for "Edit" returns Fix's members and none of Edit's impl block.
func defFixtureSnapshot() sem.ProviderSnapshot {
	symbol := func(id, kind, name, qualified, file string, line int, container, signature string) sem.SymbolRecord {
		return sem.SymbolRecord{
			ID: id, Kind: kind, Name: name, QualifiedName: qualified, FilePath: file,
			StartLine: line, EndLine: line + 2, ContainerID: container,
			Signature: signature, Language: "Rust",
		}
	}
	symbols := []sem.SymbolRecord{
		symbol("ranged", "trait", "Ranged", "Ranged", "src/traits.rs", 1, "", "pub trait Ranged"),
		symbol("ranged.range", "method", "range", "Ranged.range", "src/traits.rs", 2, "ranged", "fn range(&self) -> TextRange"),
		symbol("edit", "struct", "Edit", "Edit", "src/edit.rs", 12, "", "pub struct Edit"),
		symbol("edit.range", "field", "range", "Edit.range", "src/edit.rs", 14, "edit", "range TextRange"),
		symbol("edit.content_field", "field", "content", "Edit.content", "src/edit.rs", 16, "edit", "content Option<Box<str>>"),
		symbol("edit.deletion", "method", "deletion", "Edit.deletion", "src/edit.rs", 22, "edit",
			"pub const fn deletion(start: TextSize, end: TextSize) -> Self"),
		symbol("edit.range_method", "method", "range", "Edit.range", "src/edit.rs", 114, "edit", "fn range(&self) -> TextRange"),
		symbol("fix", "struct", "Fix", "Fix", "src/fix.rs", 20, "", "pub struct Fix"),
		symbol("fix.edits_field", "field", "edits", "Fix.edits", "src/fix.rs", 48, "fix", "edits Box<[Edit]>"),
		symbol("fix.edits_method", "method", "edits", "Fix.edits", "src/fix.rs", 146, "fix", "pub fn edits(&self) -> &[Edit]"),
	}
	relation := func(from, to, kind, scope string) sem.RelationRecord {
		return sem.RelationRecord{RecordType: "relation", FromID: from, ToID: to, Type: kind, RelationScope: scope}
	}
	relations := []sem.RelationRecord{
		relation("edit", "edit.range", "CONTAINS", "file"),
		relation("edit", "edit.content_field", "CONTAINS", "file"),
		relation("edit", "edit.deletion", "CONTAINS", "file"),
		relation("edit", "edit.range_method", "CONTAINS", "file"),
		relation("fix", "fix.edits_field", "CONTAINS", "file"),
		relation("fix", "fix.edits_method", "CONTAINS", "file"),
		relation("ranged", "ranged.range", "CONTAINS", "file"),
		relation("edit", "ranged", "IMPLEMENTS", "file"),
		relation("edit.range_method", "ranged.range", "OVERRIDES", "file"),
	}
	return sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{RepoRoot: "/repo", Profile: "full"},
		Files: []sem.FileRecord{
			{Path: "src/edit.rs"}, {Path: "src/fix.rs"}, {Path: "src/traits.rs"},
		},
		Symbols:   symbols,
		Relations: relations,
	}
}

func defOne(t *testing.T, query string) defDeclaration {
	t.Helper()
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: query, MemberLimit: defaultDefMemberLimit})
	if len(response.Declarations) == 0 {
		t.Fatalf("def %q returned no declarations", query)
	}
	return response.Declarations[0]
}

func defMemberNames(members []defMember) []string {
	names := make([]string, 0, len(members))
	for _, member := range members {
		names = append(names, member.QualifiedName)
	}
	return names
}

func TestDefTypeReturnsItsOwnMembersOnly(t *testing.T) {
	t.Parallel()
	declaration := defOne(t, "Edit")
	if declaration.Kind != "struct" || declaration.FilePath != "src/edit.rs" || declaration.StartLine != 12 {
		t.Fatalf("declaration = %#v", declaration)
	}
	wantFields := []string{"Edit.range", "Edit.content"}
	if got := defMemberNames(declaration.Fields); strings.Join(got, ",") != strings.Join(wantFields, ",") {
		t.Errorf("fields = %v, want %v", got, wantFields)
	}
	// The associated function that lives in the separate impl block is the whole
	// point: it was missing before, and it is the member a caller needs.
	wantMethods := []string{"Edit.deletion", "Edit.range"}
	if got := defMemberNames(declaration.Methods); strings.Join(got, ",") != strings.Join(wantMethods, ",") {
		t.Errorf("methods = %v, want %v", got, wantMethods)
	}
	for _, member := range append(defMemberNames(declaration.Fields), defMemberNames(declaration.Methods)...) {
		if strings.HasPrefix(member, "Fix.") {
			t.Errorf("Edit reported Fix's member %q", member)
		}
	}
}

func TestDefMethodReportsItsOwningType(t *testing.T) {
	t.Parallel()
	declaration := defOne(t, "deletion")
	if declaration.Owner == nil || declaration.Owner.Name != "Edit" {
		t.Fatalf("owner = %#v", declaration.Owner)
	}
	if got := defDisplayName(declaration); got != "Edit::deletion" {
		t.Errorf("display name = %q, want %q", got, "Edit::deletion")
	}
	var buffer bytes.Buffer
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: "deletion", MemberLimit: defaultDefMemberLimit})
	if err := writeDefText(&buffer, response, defaultDefContextBytes); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(buffer.String(), "Edit::deletion") {
		t.Errorf("rendered card does not name the owning type:\n%s", buffer.String())
	}
}

func TestDefTraitReportsItsImplementors(t *testing.T) {
	t.Parallel()
	declaration := defOne(t, "Ranged")
	if len(declaration.Implementors) != 1 || declaration.Implementors[0].Name != "Edit" {
		t.Fatalf("implementors = %#v", declaration.Implementors)
	}
	if declaration.Implementors[0].FilePath != "src/edit.rs" || declaration.Implementors[0].StartLine != 12 {
		t.Errorf("implementor location = %#v", declaration.Implementors[0])
	}
}

func TestDefLabelsTraitImplementationsOnTheType(t *testing.T) {
	t.Parallel()
	declaration := defOne(t, "Edit")
	origins := map[string]string{}
	for _, member := range declaration.Methods {
		origins[member.Name] = member.Origin
	}
	if origins["deletion"] != "declared" {
		t.Errorf("inherent impl member origin = %q, want declared", origins["deletion"])
	}
	if origins["range"] != "impl:Ranged" {
		t.Errorf("trait impl member origin = %q, want impl:Ranged", origins["range"])
	}
	// The trait's own declaration of the same member must not be listed a second
	// time as inherited: the type overrides it.
	seen := 0
	for _, member := range declaration.Methods {
		if member.Name == "range" {
			seen++
		}
	}
	if seen != 1 {
		t.Errorf("member `range` listed %d times, want 1", seen)
	}
}

func TestDefAcceptsLanguageSeparators(t *testing.T) {
	t.Parallel()
	for _, query := range []string{"Edit.deletion", "Edit::deletion", "Edit#deletion", "Edit->deletion"} {
		response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: query, MemberLimit: defaultDefMemberLimit})
		if len(response.Declarations) != 1 || response.Declarations[0].Name != "deletion" {
			t.Errorf("def %q resolved to %#v", query, response.Declarations)
		}
	}
}

func TestDefCSharpNestedTypeNamesakes(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := newRiskScopeRepo(t, map[string]string{
		"Owners.cs": `namespace Shop {
    class Outer { public class Nested { public static void Ping() {} } }
    class Other { public class Nested { public static void Ping() {} } }
}`,
	})
	lookup := func(query string, exit int) defResponse {
		t.Helper()
		var got defResponse
		out := runAnswerCLIWithExit(t, repo, exit, "def", "--symbol", query, "--format", "json")
		decodeAnswer(t, out, &got)
		return got
	}
	for query, kind := range map[string]string{"Outer.Nested": "class", "Other.Nested.Ping": "method"} {
		got := lookup(query, 0)
		if got.FuzzyMatchKind != "" || len(got.Declarations) != 1 ||
			got.Declarations[0].QualifiedName != query || got.Declarations[0].Kind != kind {
			t.Errorf("def %q = %+v", query, got)
		}
	}
	leaf := lookup("Nested", ExitAmbiguous)
	var names []string
	for _, d := range leaf.Declarations {
		names = append(names, d.QualifiedName)
	}
	slices.Sort(names)
	if leaf.FuzzyMatchKind != "" || !slices.Equal(names, []string{"Other.Nested", "Outer.Nested"}) {
		t.Errorf("leaf lookup = %+v", leaf)
	}
	// Omitting the outer type gives suggestions, never an exact answer.
	short := lookup("Nested.Ping", ExitNoMatch)
	if short.FuzzyMatchKind != "identifier-token" || len(short.Declarations) == 0 {
		t.Errorf("short member lookup = %+v", short)
	}
}

func TestDefNamespaceOwnership(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "shop.php", `<?php namespace Shop\Billing; class Invoice { function amount() {} }`)
	write(t, repo, "stock.php", `<?php namespace Stock\Billing; class Invoice { function items() {} }`)
	write(t, repo, "global.php", `<?php class Invoice {}`)
	write(t, repo, "global.cpp", `class Invoice {};`)
	write(t, repo, "case.php", `<?php namespace Shop; class invoice {}`)
	write(t, repo, "sales.cpp", `namespace sales { class Invoice { int net() { return 1; } }; }
namespace returns { class Invoice { int tax() { return 1; } }; }
namespace store { class Bill { public: ~Bill(); }; Bill::~Bill() {} }`)
	snapshot, err := sem.BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	lookup := func(query string, count int) []defDeclaration {
		t.Helper()
		got := buildDefResponse(snapshot, defFlags{Symbol: query})
		if got.FuzzyMatchKind != "" || got.DeclarationTotal != count || len(got.Declarations) != min(count, defDeclarationLimit) || got.Truncated != (count > defDeclarationLimit) {
			t.Fatalf("def %q expected %d exact declarations, got %+v", query, count, got)
		}
		return got.Declarations
	}
	lookup("Invoice", 6)
	if got := lookup("store::Bill", 1)[0]; got.Kind != "class" || got.QualifiedName != "store.Bill" {
		t.Errorf("class lookup matched its destructor: %+v", got)
	}
	for query, want := range map[string]string{
		`Shop\Billing\Invoice`:   "Shop.Billing.Invoice.amount",
		`\Stock\Billing\Invoice`: "Stock.Billing.Invoice.items",
		"Shop.Billing.Invoice":   "Shop.Billing.Invoice.amount",
		"sales::Invoice":         "sales.Invoice.net",
		"::sales::Invoice":       "sales.Invoice.net",
		"returns.Invoice":        "returns.Invoice.tax",
	} {
		d := lookup(query, 1)[0]
		if len(d.Methods) != 1 || d.Methods[0].QualifiedName != want || len(d.Parts) != 0 {
			t.Errorf("def %q should own only %q, got %+v", query, want, d)
		}
	}
	for query, lang := range map[string]string{`\Invoice`: "PHP", "::Invoice": "C++"} {
		if got := lookup(query, 1)[0]; got.QualifiedName != "Invoice" || got.Language != lang {
			t.Errorf("global lookup %q returned %+v", query, got)
		}
	}
	for query, lang := range map[string]string{`\invoice`: "PHP", "::invoice": "C++"} {
		got := buildDefResponse(snapshot, defFlags{Symbol: query})
		if got.FuzzyMatchKind != "case-insensitive" || len(got.Declarations) != 1 ||
			got.Declarations[0].QualifiedName != "Invoice" || got.Declarations[0].Language != lang {
			t.Errorf("folded global lookup %q returned %+v", query, got)
		}
	}
	if got := lookup(`Shop\Billing`, 1)[0]; got.Kind != "namespace" || len(got.NestedTypes) != 1 || got.NestedTypes[0].QualifiedName != "Shop.Billing.Invoice" {
		t.Errorf("namespace surface = %+v", got)
	}
	if got := defDisplayName(lookup(`Shop\Billing\Invoice->amount`, 1)[0]); got != `Shop\Billing\Invoice::amount` {
		t.Errorf("method lost namespace in %q", got)
	}
}

func TestDefCppNestedTypeSpelling(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	repo := newRiskScopeRepo(t, map[string]string{
		"store.cpp": `class Store {
public:
    void record() {}
    class Record { public: void m() {} };
};`,
	})
	for _, tc := range []struct {
		query, want, match string
		exit               int
	}{
		{"Store.Record", "Store.Record", "", 0},
		{"Record", "Store.Record", "", 0},
		{"Store::Record::m", "Store.Record.m", "", 0},
		{"store.record", "Store.record", "case-insensitive", ExitNoMatch},
		{"Record.m", "Store.Record.m", "identifier-token", ExitNoMatch},
	} {
		var got defResponse
		decodeAnswer(t, runAnswerCLIWithExit(t, repo, tc.exit, "def", "--symbol", tc.query, "--format", "json"), &got)
		// The incomplete path can suggest several declarations. The full
		// member name must be among them, and all other queries are unique.
		found := false
		for _, d := range got.Declarations {
			found = found || d.QualifiedName == tc.want
		}
		if got.FuzzyMatchKind != tc.match || !found || (tc.match != "identifier-token" && len(got.Declarations) != 1) {
			t.Errorf("def %q = %+v", tc.query, got)
		}
	}
}

func TestDefNeverMatchesASubstring(t *testing.T) {
	t.Parallel()
	// `edits` contains `edit`, and `Edi` is a prefix of `Edit`. Neither is a name
	// in this snapshot, so both must return nothing rather than the nearest
	// spelling — a lookup that guesses is how one type's members end up on
	// another type's card.
	for _, query := range []string{"Edi", "dele", "edit"} {
		response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: query, MemberLimit: defaultDefMemberLimit})
		if query == "edit" {
			// The whole name still matches after folding case.
			if len(response.Declarations) != 1 || response.Declarations[0].Name != "Edit" {
				t.Errorf("def %q = %#v, want the Edit declaration", query, response.Declarations)
			}
			continue
		}
		if len(response.Declarations) != 0 {
			t.Errorf("def %q matched %#v, want no match", query, response.Declarations)
		}
	}
}

func TestDefNoMatchExplainsItself(t *testing.T) {
	t.Parallel()
	var buffer bytes.Buffer
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: "Nope", MemberLimit: defaultDefMemberLimit})
	if err := writeDefText(&buffer, response, defaultDefContextBytes); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(buffer.String(), "No symbols matched") {
		t.Errorf("no-match output = %q", buffer.String())
	}
}

func TestDefRespectsTheByteCeiling(t *testing.T) {
	t.Parallel()
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: "Edit", MemberLimit: defaultDefMemberLimit})
	for _, budget := range []int{40, 120, 200, 4096} {
		var buffer bytes.Buffer
		if err := writeDefText(&buffer, response, budget); err != nil {
			t.Fatal(err)
		}
		if buffer.Len() > budget {
			t.Errorf("budget %d produced %d bytes", budget, buffer.Len())
		}
		if budget >= 200 && !strings.Contains(buffer.String(), "src/edit.rs:12") {
			t.Errorf("budget %d dropped the identity line: %q", budget, buffer.String())
		}
	}
}

func TestDefMemberLimitTruncatesWithACount(t *testing.T) {
	t.Parallel()
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: "Edit", MemberLimit: 1})
	declaration := response.Declarations[0]
	if len(declaration.Methods) != 1 || declaration.MethodsTotal != 2 {
		t.Fatalf("methods = %d shown of %d total", len(declaration.Methods), declaration.MethodsTotal)
	}
	var buffer bytes.Buffer
	if err := writeDefText(&buffer, response, 0); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(buffer.String(), "(+1 more)") {
		t.Errorf("truncated member list does not report the omitted count:\n%s", buffer.String())
	}
}

func TestParseDefFlags(t *testing.T) {
	t.Parallel()
	cases := []struct {
		name    string
		args    []string
		wantErr bool
		check   func(defFlags) string
	}{
		{
			name: "positional name",
			args: []string{"Edit"},
			check: func(flags defFlags) string {
				if flags.Symbol != "Edit" || flags.Format != "text" || flags.Profile != "full" {
					return "unexpected defaults"
				}
				return ""
			},
		},
		{
			name: "symbol flag with selectors",
			args: []string{"--symbol", "range", "--file", "src/edit.rs", "--line", "114", "--kind", "method"},
			check: func(flags defFlags) string {
				if flags.Symbol != "range" || flags.File != "src/edit.rs" || flags.Line != 114 || flags.Kind != "method" {
					return "selectors not parsed"
				}
				return ""
			},
		},
		{name: "no name", args: nil, wantErr: true},
		// SUPERSEDED: `def A B` is now the multi-query form. Agents batch shell calls under the prompt's
		// batching rule (laravel chained three greps into one Bash call), and a tool that answers one
		// name per invocation cannot compete with that.
		{
			name: "two names is a multi-query", args: []string{"Edit", "Fix"}, wantErr: false,
			check: func(flags defFlags) string {
				if len(flags.Symbols) != 2 || flags.Symbols[0] != "Edit" || flags.Symbols[1] != "Fix" {
					return "both names must survive parsing"
				}
				if flags.Symbol != "Edit" {
					return "Symbol must stay the first name for single-query callers"
				}
				return ""
			},
		},
		{name: "unknown flag", args: []string{"Edit", "--nope"}, wantErr: true},
		{name: "missing value", args: []string{"--symbol"}, wantErr: true},
		{name: "zero members", args: []string{"Edit", "--members", "0"}, wantErr: true},
	}
	for _, testCase := range cases {
		testCase := testCase
		t.Run(testCase.name, func(t *testing.T) {
			t.Parallel()
			flags, err := parseDefFlags(testCase.args)
			if testCase.wantErr {
				if err == nil {
					t.Fatalf("parseDefFlags(%v) = %#v, want error", testCase.args, flags)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			if problem := testCase.check(flags); problem != "" {
				t.Errorf("%s: %#v", problem, flags)
			}
		})
	}
}

func TestDefMergesPartialDeclarationsButNotUnrelatedNamesakes(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{RepoRoot: "/repo", Profile: "full"},
		Files:  []sem.FileRecord{{Path: "Edit.Core.cs"}, {Path: "Edit.Factories.cs"}, {Path: "Other.cs"}},
		Symbols: []sem.SymbolRecord{
			{ID: "core", Kind: "class", Name: "Edit", QualifiedName: "Edit", FilePath: "Edit.Core.cs", StartLine: 3, EndLine: 6, Language: "C#", Signature: "public partial class Edit"},
			{ID: "factories", Kind: "class", Name: "Edit", QualifiedName: "Edit", FilePath: "Edit.Factories.cs", StartLine: 3, EndLine: 6, Language: "C#", Signature: "public partial class Edit"},
			{ID: "other", Kind: "class", Name: "Edit", QualifiedName: "Edit", FilePath: "Other.cs", StartLine: 3, EndLine: 6, Language: "C#", Signature: "public class Edit"},
			{ID: "range", Kind: "field", Name: "_range", QualifiedName: "Edit._range", FilePath: "Edit.Core.cs", StartLine: 5, EndLine: 5, ContainerID: "core", Language: "C#", Signature: "_range uint"},
			// The symbol record keeps the container it was WRITTEN in, while the
			// canonicalized CONTAINS edge names the part that stands for the type.
			// A member reachable both ways must still be listed once.
			{ID: "deletion", Kind: "method", Name: "Deletion", QualifiedName: "Edit.Deletion", FilePath: "Edit.Factories.cs", StartLine: 5, EndLine: 5, ContainerID: "factories", Language: "C#", Signature: "public static Edit Deletion(uint start)"},
			{ID: "unrelated", Kind: "method", Name: "Unrelated", QualifiedName: "Edit.Unrelated", FilePath: "Other.cs", StartLine: 5, EndLine: 5, ContainerID: "other", Language: "C#", Signature: "public void Unrelated()"},
		},
		Relations: []sem.RelationRecord{
			{RecordType: "relation", FromID: "core", ToID: "range", Type: "CONTAINS", RelationScope: "file"},
			{RecordType: "relation", FromID: "core", ToID: "deletion", Type: "CONTAINS", RelationScope: "module"},
			{RecordType: "relation", FromID: "other", ToID: "unrelated", Type: "CONTAINS", RelationScope: "file"},
		},
	}
	response := buildDefResponse(snapshot, defFlags{Symbol: "Edit", MemberLimit: defaultDefMemberLimit})
	if response.DeclarationTotal != 2 {
		t.Fatalf("declarations = %d, want 2 (one merged partial type + one namesake)", response.DeclarationTotal)
	}
	merged := response.Declarations[0]
	if len(merged.Parts) != 1 || merged.Parts[0].FilePath != "Edit.Factories.cs" {
		t.Errorf("partial parts = %#v", merged.Parts)
	}
	names := append(defMemberNames(merged.Fields), defMemberNames(merged.Methods)...)
	if strings.Join(names, ",") != "Edit._range,Edit.Deletion" {
		t.Errorf("merged member set = %v", names)
	}
	namesake := response.Declarations[1]
	if len(namesake.Parts) != 0 || len(namesake.Methods) != 1 || namesake.Methods[0].Name != "Unrelated" {
		t.Errorf("unrelated namesake was merged: %#v", namesake)
	}
}

// A namesake that sorts BETWEEN two parts of one partial type must not split the
// type. Matches are ordered by file path, so `Config` in b.cs lands between the
// parts in a.cs and c.cs; remembering only the newest group per key let the
// namesake displace the partial group and the part in c.cs was then tested
// against the namesake alone, producing three declarations.
func TestDefMergesPartialsSeparatedByANamesake(t *testing.T) {
	t.Parallel()
	snapshot := sem.ProviderSnapshot{
		Header: sem.SnapshotHeader{RepoRoot: "/repo", Profile: "full"},
		Files:  []sem.FileRecord{{Path: "a.cs"}, {Path: "b.cs"}, {Path: "c.cs"}},
		Symbols: []sem.SymbolRecord{
			{ID: "a", Kind: "class", Name: "Config", QualifiedName: "Config", FilePath: "a.cs", StartLine: 3, EndLine: 8, Language: "C#", Signature: "public partial class Config"},
			{ID: "b", Kind: "class", Name: "Config", QualifiedName: "Config", FilePath: "b.cs", StartLine: 3, EndLine: 4, Language: "C#", Signature: "public class Config"},
			{ID: "c", Kind: "class", Name: "Config", QualifiedName: "Config", FilePath: "c.cs", StartLine: 3, EndLine: 5, Language: "C#", Signature: "public partial class Config"},
			{ID: "timeout", Kind: "field", Name: "_timeout", QualifiedName: "Config._timeout", FilePath: "a.cs", StartLine: 5, EndLine: 5, ContainerID: "a", Language: "C#", Signature: "_timeout int"},
		},
		Relations: []sem.RelationRecord{
			{RecordType: "relation", FromID: "a", ToID: "timeout", Type: "CONTAINS", RelationScope: "file"},
		},
	}
	response := buildDefResponse(snapshot, defFlags{Symbol: "Config", MemberLimit: defaultDefMemberLimit})
	if response.DeclarationTotal != 2 {
		t.Fatalf("declarations = %d, want 2 (one merged partial type + one namesake)", response.DeclarationTotal)
	}
	merged := response.Declarations[0]
	if merged.FilePath != "a.cs" || len(merged.Parts) != 1 || merged.Parts[0].FilePath != "c.cs" {
		t.Errorf("partial parts = %#v (anchor %s)", merged.Parts, merged.FilePath)
	}
	namesake := response.Declarations[1]
	if namesake.FilePath != "b.cs" || len(namesake.Parts) != 0 {
		t.Errorf("namesake was merged or displaced: %#v", namesake)
	}
}

func TestDefSurvivesInvalidIgnorePattern(t *testing.T) {
	for _, name := range []string{".gitignore", "sub/.gitignore", ".graphignore", "sub/.graphignore", ".git/info/exclude"} {
		t.Run(name, func(t *testing.T) {
			repo := t.TempDir()
			gitForTest(t, repo, "init", "-q")
			write(t, repo, "sub/data.go", "package data\nfunc VisibleEntry() {}\n")
			gitForTest(t, repo, "add", "sub/data.go")
			gitForTest(t, repo, "commit", "-qm", "Add visible source")
			write(t, repo, name, "first.go\n[\xff\nlast.go\n")
			for _, state := range []string{"uncommitted", "committed"} {
				if state == "committed" && name == ".git/info/exclude" {
					break
				}
				if state == "committed" {
					gitForTest(t, repo, "add", "-f", name)
					gitForTest(t, repo, "commit", "-qm", "Keep malformed rule between valid patterns")
				}
				for _, mode := range []string{"default", "worktree"} {
					t.Run(state+"/"+mode, func(t *testing.T) {
						args := []string{"def", "VisibleEntry", "--repo", repo, "--cache-dir", t.TempDir()}
						if mode == "worktree" {
							args = append(args, "--worktree")
						}
						var out bytes.Buffer
						if err := Run(t.Context(), Options{Stdout: &out}, args); err != nil {
							t.Fatal(err)
						}
						if !strings.Contains(out.String(), "sub/data.go:2") || !strings.Contains(out.String(), "VisibleEntry") {
							t.Fatalf("missing unaffected declaration: %s", out.String())
						}
						if !strings.Contains(out.String(), name+" ") || !strings.Contains(out.String(), "line 2") || !strings.Contains(out.String(), "degraded") {
							t.Fatalf("missing policy warning: %s", out.String())
						}
						args = append(args, "--format", "json")
						out.Reset()
						if err := Run(t.Context(), Options{Stdout: &out}, args); err != nil {
							t.Fatal(err)
						}
						var answer defResponse
						if err := json.Unmarshal(out.Bytes(), &answer); err != nil {
							t.Fatal(err)
						}
						if len(answer.Declarations) != 1 || answer.Declarations[0].FilePath != "sub/data.go" {
							t.Fatalf("missing declaration: %s", out.String())
						}
						checkIgnoreDiagnostic(t, answer.Warnings, answer.Completeness, name)
					})
				}
			}
		})
	}
}

func checkIgnoreDiagnostic(t *testing.T, warnings []sem.ProviderWarning, report sem.CompletenessReport, name string) {
	t.Helper()
	count := 0
	for _, w := range warnings {
		if w.Code == sem.IgnorePolicyWarningCode && w.FilePath == name &&
			w.EffectScope == sem.EffectScopeSnapshot && strings.Contains(w.Detail, "line 2") {
			count++
		}
	}
	if count != 1 || report.Health.Status != "degraded" {
		t.Fatalf("want one policy diagnostic for %s and degraded health, got %+v, %+v", name, warnings, report.Health)
	}
}

func TestQueryReportsSkippedIgnorePatterns(t *testing.T) {
	repo := t.TempDir()
	gitForTest(t, repo, "init", "-q")
	write(t, repo, "sub/data.go", "package data\nfunc VisibleEntry() {}\n")
	gitForTest(t, repo, "add", "sub/data.go")
	gitForTest(t, repo, "commit", "-qm", "Add visible source")
	for _, name := range []string{".gitignore", "sub/.gitignore", ".git/info/exclude"} {
		write(t, repo, name, "first.go\n[\xff\nlast.go\n")
	}
	for _, query := range []string{"VisibleEntry", "AbsentIdentifierXYZ"} {
		var out bytes.Buffer
		args := []string{"query", "--query", query, "--repo", repo, "--format", "json", "--cache-dir", t.TempDir()}
		wantExit := 0
		if query != "VisibleEntry" {
			wantExit = ExitNoMatch
		}
		if err := Run(t.Context(), Options{Stdout: &out}, args); ExitCode(err) != wantExit {
			t.Fatalf("%s: want exit %d, got %v", query, wantExit, err)
		}
		var answer sem.SearchResponse
		if err := json.Unmarshal(out.Bytes(), &answer); err != nil {
			t.Fatal(err)
		}
		if query == "VisibleEntry" && (len(answer.Results) == 0 || !strings.Contains(out.String(), "sub/data.go")) {
			t.Fatalf("missing result: %s", out.String())
		}
		for _, name := range []string{".gitignore", "sub/.gitignore", ".git/info/exclude"} {
			checkIgnoreDiagnostic(t, answer.Warnings, answer.Completeness, name)
		}
	}
}

func TestAgentCoverageWithSkippedIgnoreRule(t *testing.T) {
	response := sem.SearchResponse{Warnings: []sem.ProviderWarning{{
		Code: sem.IgnorePolicyWarningCode, FilePath: "sub/.gitignore", Detail: "skipped invalid ignore pattern at line 2",
	}}}
	full, compact := agentSearchDiagnostics(response)
	if !bytes.Contains(full, []byte("line 2")) || !bytes.Contains(full, []byte("Coverage: degraded")) || !bytes.HasPrefix(compact, []byte("!D ")) {
		t.Fatalf("inconsistent coverage: %s / %s", full, compact)
	}
	var out bytes.Buffer
	if err := writeAgentSearch(&out, response, 2); err != nil || out.String() != "!D" {
		t.Fatalf("minimal coverage marker: %q, %v", out.String(), err)
	}
}

// A FIFO open cannot observe a context cancellation. Run the command in a
// disposable process so a regression cannot wedge a test shard. Git cannot
// commit a FIFO, so cover both an untracked pipe and a tracked replacement.
func TestWalkSkipsSpecialInputs(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("requires Unix named pipes")
	}
	const helper = "ENTIRE_GRAPH_TEST_WALK_INPUTS"
	if os.Getenv(helper) == "" {
		ctx, cancel := context.WithTimeout(t.Context(), 45*time.Second)
		defer cancel()
		cmd := exec.CommandContext(ctx, os.Args[0], "-test.run=^TestWalkSkipsSpecialInputs$")
		cmd.Env = append(os.Environ(), helper+"=1")
		cmd.WaitDelay = time.Second
		if output, err := cmd.CombinedOutput(); err != nil {
			t.Fatalf("walk: %v (%v)\n%s", err, ctx.Err(), output)
		}
		return
	}
	for _, tracked := range []bool{false, true} {
		repo := t.TempDir()
		gitForTest(t, repo, "init", "-q")
		write(t, repo, "sub/data.go", "package data\nfunc VisibleEntry() {}\n")
		gitForTest(t, repo, "add", "sub/data.go")
		names := []string{".gitignore", "sub/.gitignore", ".graphignore", "sub/.graphignore", "go.mod", "sub/go.mod", "package.json", "sub/package.json"}
		if tracked {
			for _, name := range names {
				write(t, repo, name, "")
			}
			gitForTest(t, repo, append([]string{"add", "-f"}, names...)...)
		}
		gitForTest(t, repo, "commit", "-qm", "Track visible source")
		for _, group := range [][]string{{"sub/.gitignore"}, {".gitignore"}, {".git/info/exclude"}, {".graphignore", "sub/.graphignore", "go.mod", "sub/go.mod", "package.json", "sub/package.json"}} {
			for _, name := range group {
				p := filepath.Join(repo, name)
				if err := os.Remove(p); err != nil && !os.IsNotExist(err) {
					t.Fatal(err)
				}
				if err := exec.CommandContext(t.Context(), "mkfifo", p).Run(); err != nil {
					t.Fatal(err)
				}
			}
			for _, args := range [][]string{{"def", "VisibleEntry"}, {"def", "VisibleEntry", "--worktree"}, {"query", "--query", "VisibleEntry"}} {
				checkWalkInputs(t, repo, group, args)
				if !tracked && len(group) == 1 && (group[0] == ".gitignore" || group[0] == ".git/info/exclude") {
					name := group[0]
					if name == ".gitignore" {
						name = "../.gitignore"
					}
					checkWalkInputs(t, filepath.Join(repo, "sub"), []string{name}, args)
				}
			}
			for _, name := range group {
				if err := os.Remove(filepath.Join(repo, name)); err != nil {
					t.Fatal(err)
				}
			}
		}
	}
}

func checkWalkInputs(t *testing.T, repo string, names, args []string) {
	t.Helper()
	var out bytes.Buffer
	args = append(args, "--repo", repo, "--format", "json", "--cache-dir", t.TempDir())
	if err := Run(t.Context(), Options{Stdout: &out}, args); err != nil {
		t.Fatalf("%v %v: %v", names, args, err)
	}
	var answer struct {
		Warnings     []sem.ProviderWarning
		Completeness sem.CompletenessReport
	}
	if err := json.Unmarshal(out.Bytes(), &answer); err != nil {
		t.Fatal(err)
	}
	source := "sub/data.go"
	if filepath.Base(repo) == "sub" {
		source = "data.go"
	}
	if !strings.Contains(out.String(), source) || !strings.Contains(out.String(), "VisibleEntry") || answer.Completeness.Health.Status != "degraded" {
		t.Fatalf("%v %v: %s", names, args, out.String())
	}
	for _, name := range names {
		count := 0
		for _, w := range answer.Warnings {
			if w.FilePath == name && sem.IsWalkInputWarning(w.Code) && w.EffectScope == sem.EffectScopeSnapshot {
				count++
			}
		}
		if count != 1 {
			t.Fatalf("%v: want one warning for %s, got %+v", args, name, answer.Warnings)
		}
	}
}

func TestWalkSkipsIgnoreDirectoryAndLink(t *testing.T) {
	repo := t.TempDir()
	gitForTest(t, repo, "init", "-q")
	write(t, repo, "sub/data.go", "package data\nfunc VisibleEntry() {}\n")
	gitForTest(t, repo, "add", "sub/data.go")
	gitForTest(t, repo, "commit", "-qm", "Track visible source")
	if err := os.Mkdir(filepath.Join(repo, "sub", ".gitignore"), 0700); err != nil {
		t.Fatal(err)
	}
	names := []string{"sub/.gitignore"}
	if runtime.GOOS != "windows" {
		if err := os.Symlink("data.go", filepath.Join(repo, "sub", ".graphignore")); err != nil {
			t.Fatal(err)
		}
		names = append(names, "sub/.graphignore")
	}
	for _, args := range [][]string{{"def", "VisibleEntry"}, {"def", "VisibleEntry", "--worktree"}} {
		checkWalkInputs(t, repo, names, args)
	}
}

func TestHangingGitFailsLookup(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("requires a shell stand-in")
	}
	repo := t.TempDir()
	gitForTest(t, repo, "init", "-q")
	bin := t.TempDir()
	// Block inside the stand-in itself, with no descendant to keep alive.
	if err := exec.CommandContext(t.Context(), "mkfifo", filepath.Join(bin, "stall")).Run(); err != nil {
		t.Fatal(err)
	}
	const script = `#!/bin/sh
exec 3<"${0%/*}/stall"
`
	if err := os.WriteFile(filepath.Join(bin, "git"), []byte(script), 0700); err != nil {
		t.Fatal(err)
	}
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	ctx, cancel := context.WithTimeout(t.Context(), 25*time.Second)
	defer cancel()
	err := Run(ctx, Options{}, []string{"def", "VisibleEntry", "--repo", repo, "--no-cache"})
	if ctx.Err() != nil || !errors.Is(err, context.DeadlineExceeded) || !strings.Contains(err.Error(), "git timed out") {
		t.Fatalf("want internal git timeout, got %v (parent %v)", err, ctx.Err())
	}
}

func TestWalkPolicyReachesLookupDiagnostics(t *testing.T) {
	repo := t.TempDir()
	gitForTest(t, repo, "init", "-q")
	write(t, repo, "sub/a.go", "package main\nfunc VisibleEntry() {}\nfunc main() { VisibleEntry() }\n")
	gitForTest(t, repo, "add", "sub/a.go")
	gitForTest(t, repo, "commit", "-qm", "Track visible source")
	const name = ".git/info/exclude"
	write(t, repo, name, "first.go\n[\xff\nlast.go\n")
	for _, line := range []string{"neighbors --symbol VisibleEntry", "impact --symbol VisibleEntry", "explain --no-echo", "file sub/a.go", "entry-points", "path --from main --to VisibleEntry", "cycles", "snapshot --worktree"} {
		t.Run(line, func(t *testing.T) {
			var out bytes.Buffer
			opts := Options{Stdin: strings.NewReader("sub/a.go:2:6: undefined: VisibleEntry\n"), Stdout: &out}
			args := append(strings.Fields(line), "--repo", repo, "--no-cache", "--format")
			raw := args[0] == "snapshot"
			format := "json"
			if raw {
				format = "ndjson"
			}
			if err := Run(t.Context(), opts, append(args, format)); err != nil {
				t.Fatal(err)
			}
			var answer struct {
				Warnings     []sem.ProviderWarning
				Completeness sem.CompletenessReport
				Stats        struct {
					Level string `json:"completeness_level"`
				}
			}
			data := bytes.TrimSpace(out.Bytes())
			if raw {
				data = data[bytes.LastIndexByte(data, '\n')+1:]
			}
			if err := json.Unmarshal(data, &answer); err != nil {
				t.Fatal(err)
			}
			checkIgnoreDiagnostic(t, answer.Warnings, answer.Completeness, name)
			if raw && answer.Stats.Level != "degraded" {
				t.Fatalf("summary level = %q", answer.Stats.Level)
			}
		})
	}
}

func TestWalkSkipsSpecialCallerInputs(t *testing.T) {
	repo := t.TempDir()
	gitForTest(t, repo, "init", "-q")
	write(t, repo, "sub/data.go", "package data\nfunc VisibleEntry() {}\n")
	gitForTest(t, repo, "add", "sub/data.go")
	gitForTest(t, repo, "commit", "-qm", "Track visible source")
	name := filepath.Join(repo, "rules")
	if err := os.Mkdir(name, 0700); err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"def", "VisibleEntry", "--ignore-file", name}, {"def", "VisibleEntry", "--worktree", "--include-file", name}, {"query", "--query", "VisibleEntry", "--ignore-file", name}} {
		checkWalkInputs(t, repo, []string{name}, args)
	}
}
