package sem

import (
	"slices"
	"testing"
)

// The fast profile emits no TESTS and no evidence, except a test-scope marker:
// the relation that marks a Rust function in a #[cfg(test)] module as test
// code keeps it and its first evidence item. Other TESTS relations and other
// evidence stay out, and the full profile keeps everything as before. A
// recursive self-call keeps its mark the same way.
func TestFastProfileKeepsOnlyTestScopeMarkers(t *testing.T) {
	scope := Evidence{Kind: TestScopeEvidenceKind, FilePath: "src/lib.rs", StartLine: 3, EndLine: 9, Detail: "#[cfg(test)]"}
	support := Evidence{Kind: TestSupportEvidenceKind, FilePath: "src/lib.rs", StartLine: 3, EndLine: 9, Detail: "#[cfg(test)]"}
	site := Evidence{Kind: "call_site", FilePath: "src/lib.rs", StartLine: 7, EndLine: 7}
	recursive := Evidence{Kind: RecursiveEvidence, FilePath: "src/lib.rs", StartLine: 3, EndLine: 9, Detail: "fact"}
	relations := []RelationRecord{
		{FromID: "inline_test", ToID: "file", Type: "TESTS", Evidence: []Evidence{scope}},
		{FromID: "setup", ToID: "file", Type: "TESTS", Evidence: []Evidence{support}},
		{FromID: "inline_test", ToID: "target", Type: "TESTS", Resolution: "exact", Evidence: []Evidence{scope, site}},
		// A naming-convention TESTS relation is no marker.
		{FromID: "test_target", ToID: "target", Type: "TESTS", Evidence: []Evidence{{Kind: "naming_convention"}}},
		// A marker kind on another relation type marks nothing.
		{FromID: "caller", ToID: "target", Type: "USES_TYPE", Evidence: []Evidence{scope}},
		{FromID: "prod", ToID: "target", Type: "CALLS", Resolution: "exact", Evidence: []Evidence{site}},
		{FromID: "guess", ToID: "target", Type: "CALLS", Resolution: "name_only", Evidence: []Evidence{site}},
		// A recursive self-call keeps its mark; the mark kind elsewhere marks nothing.
		{FromID: "fact", ToID: "fact", Type: "CALLS", Resolution: "exact", Evidence: []Evidence{recursive, site}},
		{FromID: "loose", ToID: "target", Type: "CALLS", Resolution: "exact", Evidence: []Evidence{recursive}},
	}
	project := func(profile Profile) map[string][]Evidence {
		spec := resolveProfile(profile)
		kept := map[string][]Evidence{}
		for _, relation := range relations {
			if spec.keeps(&relation) {
				kept[relation.FromID+">"+relation.ToID+":"+relation.Type] = relation.Evidence
			}
		}
		return kept
	}

	fast := project(ProfileFast)
	want := map[string][]Evidence{
		"inline_test>file:TESTS":   {scope},
		"setup>file:TESTS":         {support},
		"inline_test>target:TESTS": {scope},
		"prod>target:CALLS":        nil,
		"fact>fact:CALLS":          {recursive},
		"loose>target:CALLS":       nil,
	}
	if len(fast) != len(want) {
		t.Fatalf("fast kept %v, want %v", fast, want)
	}
	for key, evidence := range want {
		got, ok := fast[key]
		if !ok || !slices.Equal(got, evidence) {
			t.Errorf("fast %s = %v (kept %v), want %v", key, got, ok, evidence)
		}
	}

	full := project(ProfileFull)
	if len(full) != len(relations) {
		t.Fatalf("full kept %d of %d relations: %v", len(full), len(relations), full)
	}
	if got := full["inline_test>target:TESTS"]; !slices.Equal(got, []Evidence{scope, site}) {
		t.Errorf("full evidence = %v", got)
	}

	if syntax := project(ProfileSyntaxOnly); len(syntax) != 0 {
		t.Errorf("syntax-only kept %v", syntax)
	}
}

func TestFastJavaScriptValueReferences(t *testing.T) {
	if !RustEngineEnabled() {
		t.Skip("JavaScript value references require the Rust companion")
	}
	fast := resolveProfile(ProfileFast)
	for _, tc := range []struct {
		path string
		want bool
	}{
		{"lib.js", true},
		{"lib.mjs", true},
		{"lib.ts", true},
		{"lib.tsx", true},
		{"Panel.vue", true},
		{"Panel.svelte", true},
		{"Panel.astro", true},
		{"lib.py", false},
		{"lib.go", false},
		{"guide.md", false},
	} {
		header := leanHeader(sourceContext{paths: []string{tc.path}}, "test", fast)
		if slices.Contains(header.RelationSet, goValueReference) != tc.want ||
			slices.Contains(header.SkippedRelations, goValueReference) == tc.want {
			t.Errorf("%s reference support disagrees with fast profile", tc.path)
		}
	}
	// A projected full snapshot must not promote other reference families.
	for _, kind := range []string{"javascript_value_reference", "other", ""} {
		r := RelationRecord{Type: goValueReference, Evidence: []Evidence{{Kind: kind}}}
		want := kind == "javascript_value_reference"
		if got := fast.keeps(&r); got != want || got && len(r.Evidence) != 0 {
			t.Errorf("fast projection of %q kept=%v evidence=%v", kind, got, r.Evidence)
		}
	}
	if !slices.Contains(relationSupportByProfile()[string(ProfileFast)], goValueReference) {
		t.Error("fast capabilities omit JavaScript references")
	}
	caps := Capabilities()
	for _, lang := range []string{"JavaScript", "TypeScript", "Vue", "Svelte", "Astro"} {
		if !slices.Contains(caps.RelationSupportByLanguage[lang], goValueReference) {
			t.Errorf("%s capabilities omit script references", lang)
		}
	}
}
