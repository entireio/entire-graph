package cli

import (
	"bytes"
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// pythonFieldsRepo names one function and three fields `limit`, two functions
// and a field `size`, and only fields `label`. The Go file gives a function
// and a field one name.
func pythonFieldsRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	var many strings.Builder
	many.WriteString("def limit(value):\n    return value\n\n\ndef caller():\n    return limit(1)\n")
	for _, name := range []string{"A", "B", "C"} {
		fmt.Fprintf(&many, "\n\nclass %s:\n    label = 1\n\n    def __init__(self, limit):\n        self.limit = limit\n", name)
	}
	write(t, repo, "limits.py", many.String())
	write(t, repo, "sizes.py", "def size():\n    return 1\n\n\nclass Box:\n    size = 1\n\n\nclass Bag:\n    def size(self):\n        return 2\n")
	write(t, repo, "wide.py", "class Wide:\n"+
		"    first = 1\n    second = 2\n    third = 3\n    fourth = 4\n\n"+
		"    def focus(self):\n        return 1\n\n    def last(self):\n        return self.first\n")
	write(t, repo, "total.go", "package total\n\ntype Cart struct{ total int }\n\nfunc total() int { return 1 }\n")
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Fixture Test")
	git(t, repo, "config", "user.email", "fixture@example.invalid")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-qm", "fixture")
	return repo
}

func runFieldLookup(t *testing.T, repo string, args ...string) (string, error) {
	t.Helper()
	var out bytes.Buffer
	err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "fields-test", Stdout: &out}, append(args, "--no-cache"))
	return out.String(), err
}

// A Python field that shares its name with one function, method or class
// leaves that definition the answer, and the answer names the field.
func TestLookupPrefersOneDefinitionOverPythonFields(t *testing.T) {
	t.Parallel()
	repo := pythonFieldsRepo(t)
	note := "Also 3 fields of this name: A.limit (limits.py:13), B.limit (limits.py:20), C.limit (limits.py:27); add --kind field to select them."
	for _, verb := range []string{"def", "neighbors", "impact"} {
		formats := []string{"text"}
		if verb == "neighbors" {
			formats = append(formats, "agent")
		}
		for _, format := range formats {
			out, err := runFieldLookup(t, repo, verb, "--symbol", "limit", "--format", format)
			if err != nil || !strings.Contains(out, note) {
				t.Errorf("%s --format %s: %v\n%s", verb, format, err, out)
			}
		}
		out, err := runFieldLookup(t, repo, verb, "--symbol", "limit", "--format", "json")
		var got struct {
			OtherFields      []neighborEndpoint `json:"other_fields"`
			OtherFieldsTotal int                `json:"other_fields_total"`
		}
		if err != nil || json.Unmarshal([]byte(out), &got) != nil {
			t.Fatalf("%s: %v\n%s", verb, err, out)
		}
		if got.OtherFieldsTotal != 3 || len(got.OtherFields) != 3 || got.OtherFields[0].QualifiedName != "A.limit" {
			t.Errorf("%s: other fields = %d %+v", verb, got.OtherFieldsTotal, got.OtherFields)
		}

		// Two functions stay ambiguous, and so do fields alone.
		for _, args := range [][]string{{"size"}, {"label"}, {"limit", "--kind", "field"}} {
			out, err := runFieldLookup(t, repo, append([]string{verb, "--format", "text", "--symbol"}, args...)...)
			if verb != "def" && err == nil || strings.Contains(out, "of this name") {
				t.Errorf("%s %v: %v\n%s", verb, args, err, out)
			}
		}
		// A field that is asked for is the answer.
		for _, field := range []struct {
			args     []string
			name, at string
		}{
			{[]string{"A.limit"}, "A.limit", "limits.py:13"},
			{[]string{"limits.py:13"}, "A.limit", "limits.py:13"},
			{[]string{"size", "--kind", "field"}, "Box.size", "sizes.py:6"},
		} {
			out, err := runFieldLookup(t, repo, append([]string{verb, "--format", "text", "--symbol"}, field.args...)...)
			if err != nil || strings.Contains(out, "of this name") || !strings.Contains(out, field.name) && !strings.Contains(out, field.at) {
				t.Errorf("%s %v: %v\n%s", verb, field.args, err, out)
			}
		}
		// The rule is for Python alone.
		out, err = runFieldLookup(t, repo, verb, "--format", "text", "--symbol", "total")
		if verb != "def" && err == nil || strings.Contains(out, "of this name") {
			t.Errorf("%s total: %v\n%s", verb, err, out)
		}
	}
}

// The members beside a method list the methods before the attributes, so the
// cap of the section does not leave the methods out.
func TestImpactListsPythonMethodsBeforeFields(t *testing.T) {
	t.Parallel()
	repo := pythonFieldsRepo(t)
	out, err := runFieldLookup(t, repo, "impact", "--symbol", "Wide.focus", "--limit", "2", "--format", "json")
	var got impactResponse
	if err != nil || json.Unmarshal([]byte(out), &got) != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	var names []string
	for _, entry := range got.Siblings.Entries {
		names = append(names, entry.Endpoint.Name)
	}
	if strings.Join(names, " ") != "last first" || got.Siblings.Total != 5 {
		t.Fatalf("siblings = %v of %d", names, got.Siblings.Total)
	}
}
