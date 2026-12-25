package cli

import (
	"bytes"
	"encoding/json"
	"path/filepath"
	"testing"
)

// TestImpactReadsFieldTypesAndReceiversFromTheTree runs impact end to end
// over the testdata/impact-scope fixtures. Field types come from the parse
// tree, so a Go parameter or result name, a TypeScript function-type
// parameter or object key, and a C# tuple element name hold no type, while
// unnamed, variadic, nested, grouped and channel-typed Go parameters do. A
// C# or Java receiver that a parameter, local, pattern variable, lambda
// parameter or field names is that value, so `Customer.Max` there reads no
// Customer constant; the plain read beside them does, and so does a read
// through a field of Customer's own type. A Java field typed `q.Customer`
// holds no `p.Customer`. A `let` declared after a `const` on the same line
// is no constant, so nothing reads it as one. Every C# pattern, out and
// deconstruction form hides a bare constant and a receiver alike, and a
// comment or attribute string in a Rust payload holds no type. A Python
// decorator named by a local import calls that import, and a JavaScript
// `var` loop variable hides the constant for the rest of its function.
func TestImpactReadsFieldTypesAndReceiversFromTheTree(t *testing.T) {
	t.Parallel()
	cases := []impactCase{
		{
			fixture: "go", args: []string{"--symbol", "Customer"},
			holders: []string{"Unnamed", "Mapped", "Variadic", "Nested", "Grouped", "Channel"},
			others:  []string{"Named", "Results"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "Customer", "--file", "customer.ts"},
			holders: []string{"Imported"},
			others:  []string{"Local", "Callback", "Keyed"},
		},
		{
			fixture: "ts", args: []string{"--symbol", "Customer", "--file", "order.ts"},
			holders: []string{"Local"},
			others:  []string{"Imported", "Callback", "Keyed"},
		},
		{
			fixture: "csharp", args: []string{"--symbol", "Customer", "--kind", "class"},
			holders: []string{"Listed"},
			others:  []string{"Tupled"},
		},
		{
			fixture: "csharp", args: []string{"--symbol", "Max", "--line", "8"},
			readers: []string{"Readers.Plain", "SameType.Read"},
			nobody:  []string{"Readers.Param", "Readers.Local", "Readers.Pattern", "Readers.Lambda", "WithField.Read"},
		},
		{
			fixture: "java", args: []string{"--symbol", "Customer", "--kind", "class"},
			holders: []string{"Holder"},
		},
		{
			fixture: "java", args: []string{"--symbol", "MAX", "--line", "7"},
			readers: []string{"Readers.plain", "SameType.read"},
			nobody:  []string{"Readers.param", "Readers.local", "Readers.pattern", "Readers.lambda", "WithField.read"},
		},
		{
			fixture: "java-qualified", args: []string{"--symbol", "Customer", "--file", "p/Customer.java"},
			holders: []string{"Local"},
			others:  []string{"Order"},
		},
		{
			fixture: "java-qualified", args: []string{"--symbol", "Customer", "--file", "q/Customer.java"},
			holders: []string{"Order"},
			others:  []string{"Local"},
		},
		{
			fixture: "ts-constants", args: []string{"--symbol", "LIMIT"},
			readers: []string{"readLimit"},
		},
		{
			fixture: "csharp-patterns", args: []string{"--symbol", "Limit"},
			readers: []string{"Box.Plain", "Box.OtherArm"},
			nobody: []string{"Box.IsType", "Box.IsVar", "Box.Recursive", "Box.Positional", "Box.OutVar",
				"Box.OutTyped", "Box.Deconstruct", "Box.TupleExpression", "Box.Arm"},
		},
		{
			fixture: "csharp-patterns", args: []string{"--symbol", "Max", "--line", "7"},
			readers: []string{"Receivers.Plain"},
			nobody:  []string{"Receivers.OutVar", "Receivers.Recursive", "Receivers.Deconstruct", "Receivers.Arm"},
		},
		{
			fixture: "rust-payload", args: []string{"--symbol", "Customer"},
			holders: []string{"Event"},
			others:  []string{"Order", "Tagged"},
		},
		{
			fixture: "rust-payload", args: []string{"--symbol", "Invoice"},
			holders: []string{"Order", "Event"},
		},
		{
			fixture: "py-imports", args: []string{"--symbol", "tracked", "--kind", "function"},
			callers: []string{"Plain.m"},
			strays:  []string{"Imported.m", "outer.Local.m", "Local.m"},
		},
		{
			fixture: "js-var", args: []string{"--symbol", "LIMIT"},
			readers: []string{"afterLetLoop"},
			nobody:  []string{"afterVarLoop"},
		},
		{
			fixture: "ts-constants", args: []string{"--symbol", "mutable"},
			nobody: []string{"readMutable"},
		},
	}
	runImpactCases(t, "impact-scope", cases)
}

// impactCase is one impact query over a fixture with the consumers,
// readers and callers it must list and those it must not.
type impactCase struct {
	fixture string
	args    []string
	holders []string
	others  []string
	readers []string
	nobody  []string
	callers []string
	strays  []string
	// Files no reader may come from.
	nofiles []string
}

func runImpactCases(t *testing.T, root string, cases []impactCase) {
	t.Helper()
	for _, tc := range cases {
		t.Run(tc.fixture+"/"+tc.args[len(tc.args)-1], func(t *testing.T) {
			t.Parallel()
			repo := fixtureRepo(t, filepath.Join("testdata", root, tc.fixture), "repo")
			var out bytes.Buffer
			args := append([]string{"impact", "--format", "json", "--no-cache"}, tc.args...)
			err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "impact-test", Stdout: &out}, args)
			var got impactResponse
			if err != nil || json.Unmarshal(out.Bytes(), &got) != nil || got.Focus == nil {
				t.Fatalf("impact %v: %v\n%s", tc.args, err, out.String())
			}
			for _, holder := range tc.holders {
				if !impactSectionHas(got.TypeConsumers, holder, "in") {
					t.Errorf("no holding type %s: %+v", holder, got.TypeConsumers)
				}
			}
			for _, other := range tc.others {
				if impactSectionHas(got.TypeConsumers, other, "in") {
					t.Errorf("%s holds no %s: %+v", other, got.Focus.Name, got.TypeConsumers)
				}
			}
			var readers impactSection
			if got.Readers != nil {
				readers = *got.Readers
			}
			for _, reader := range tc.readers {
				if !impactSectionHas(readers, reader, "in") {
					t.Errorf("no reader %s: %+v", reader, readers)
				}
			}
			for _, path := range tc.nofiles {
				for _, entry := range readers.Entries {
					if entry.Endpoint.FilePath == path {
						t.Errorf("a reader in %s: %+v", path, entry.Endpoint)
					}
				}
			}
			for _, caller := range tc.callers {
				if !impactSectionHas(got.Callers, caller, "in") {
					t.Errorf("no caller %s: %+v", caller, got.Callers)
				}
			}
			for _, caller := range tc.strays {
				if impactSectionHas(got.Callers, caller, "in") {
					t.Errorf("%s calls a local import, not %s: %+v", caller, got.Focus.Name, got.Callers)
				}
			}
			for _, reader := range tc.nobody {
				if impactSectionHas(readers, reader, "in") {
					t.Errorf("%s reads a value, not the constant: %+v", reader, readers)
				}
			}
		})
	}
}
