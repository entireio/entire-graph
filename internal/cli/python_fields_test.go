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
// and a field one name. Box and Cart share a field name across languages.
func pythonFieldsRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	var many strings.Builder
	many.WriteString("def limit(value):\n    return value\n\n\ndef caller():\n    return limit(1)\n")
	for _, name := range []string{"A", "B", "C"} {
		fmt.Fprintf(&many, "\n\nclass %s:\n    label = 1\n\n    def __init__(self, limit):\n        self.limit = limit\n", name)
	}
	write(t, repo, "limits.py", many.String())
	write(t, repo, "sizes.py", "def size():\n    return 1\n\n\nclass Box:\n    size = 1\n    shared = 2\n    state = 3\n\n\nclass Bag:\n    def size(self):\n        return 2\n")
	write(t, repo, "wide.py", "class Wide:\n"+
		"    first = 1\n    second = 2\n    third = 3\n    fourth = 4\n\n"+
		"    def focus(self):\n        return 1\n\n    def last(self):\n        return self.first\n")
	write(t, repo, "total.go", "package total\n\ntype Cart struct{ total, shared int }\n\nconst state = 1\n\nfunc total() int { return 1 }\n")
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

// fieldAnswer is what def, neighbors and impact have in common in JSON.
type fieldAnswer struct {
	Focus        *neighborEndpoint
	Matches      []neighborFocus
	Declarations []defDeclaration
	Definitions  []neighborEndpoint
	fieldsLeftAside
}

// selected lists the definitions the answer is about, as `name file:line`.
func (answer fieldAnswer) selected() string {
	var out []string
	add := func(name, file string, line int) { out = append(out, fmt.Sprintf("%s %s:%d", name, file, line)) }
	if answer.Focus != nil {
		add(answer.Focus.QualifiedName, answer.Focus.FilePath, answer.Focus.StartLine)
	}
	for _, definition := range answer.Definitions {
		add(definition.QualifiedName, definition.FilePath, definition.StartLine)
	}
	for _, match := range answer.Matches {
		add(match.Symbol.QualifiedName, match.Symbol.FilePath, match.Symbol.StartLine)
	}
	for _, declaration := range answer.Declarations {
		add(declaration.QualifiedName, declaration.FilePath, declaration.StartLine)
	}
	return strings.Join(out, ", ")
}

func answerFieldLookup(t *testing.T, repo string, args ...string) fieldAnswer {
	t.Helper()
	out, err := runFieldLookup(t, repo, append(args, "--format", "json")...)
	var answer fieldAnswer
	if err != nil || json.Unmarshal([]byte(out), &answer) != nil {
		t.Fatalf("%v: %v\n%s", args, err, out)
	}
	return answer
}

// A Python field that shares its name with one function, method or class
// leaves that definition the answer, and the answer names the field.
func TestLookupPrefersOneDefinitionOverPythonFields(t *testing.T) {
	t.Parallel()
	repo := pythonFieldsRepo(t)
	note := "Also 3 fields of this name: A.limit (limits.py:13), B.limit (limits.py:20), C.limit (limits.py:27); add --kind field to select one."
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
		got := answerFieldLookup(t, repo, verb, "--symbol", "limit")
		if got.selected() != "limit limits.py:1" || got.OtherFieldsTotal != 3 || len(got.OtherFields) != 3 || got.OtherFields[0].QualifiedName != "A.limit" {
			t.Errorf("%s: %s, other fields = %d %+v", verb, got.selected(), got.OtherFieldsTotal, got.OtherFields)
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
			// A field of a class body; line 13 is in a method, see
			// TestLineInPythonMethodSelectsTheMethod.
			{[]string{"limits.py:10"}, "A.label", "limits.py:10"},
			{[]string{"limits.py:13", "--kind", "field"}, "A.limit", "limits.py:13"},
			{[]string{"size", "--kind", "field"}, "Box.size", "sizes.py:6"},
		} {
			got := answerFieldLookup(t, repo, append([]string{verb, "--symbol"}, field.args...)...)
			if got.selected() != field.name+" "+field.at || got.OtherFieldsTotal != 0 {
				t.Errorf("%s %v = %s, other fields %+v", verb, field.args, got.selected(), got.OtherFields)
			}
		}
		// The rule is for Python alone.
		out, err := runFieldLookup(t, repo, verb, "--format", "text", "--symbol", "total")
		if verb != "def" && err == nil || strings.Contains(out, "of this name") {
			t.Errorf("%s total: %v\n%s", verb, err, out)
		}
	}
}

func TestLookupKeepsFieldsAcrossLanguages(t *testing.T) {
	t.Parallel()
	repo := pythonFieldsRepo(t)
	for _, verb := range []string{"def", "neighbors", "impact"} {
		for _, args := range [][]string{{"shared"}, {"shared", "--kind", "field"}} {
			out, err := runFieldLookup(t, repo, append([]string{verb, "--format", "json", "--symbol"}, args...)...)
			var got fieldAnswer
			if ExitCode(err) != ExitAmbiguous || json.Unmarshal([]byte(out), &got) != nil ||
				!strings.Contains(got.selected(), "Box.shared") || !strings.Contains(got.selected(), "Cart.shared") ||
				got.OtherFieldsTotal != 0 {
				t.Errorf("%s %v: %v\n%s", verb, args, err, out)
			}
		}
		// A constant is not a function, method or class either.
		if out, err := runFieldLookup(t, repo, verb, "--symbol", "state"); ExitCode(err) != ExitAmbiguous {
			t.Errorf("%s state: %v\n%s", verb, err, out)
		}
		for _, name := range []string{"Box.shared", "Cart.shared"} {
			got := answerFieldLookup(t, repo, verb, "--symbol", name, "--kind", "field")
			if !strings.HasPrefix(got.selected(), name+" ") || got.OtherFieldsTotal != 0 {
				t.Errorf("%s %s: %s", verb, name, got.selected())
			}
		}
	}
	out, err := runFieldLookup(t, repo, "path", "--from", "caller", "--to", "shared", "--format", "json")
	var path pathResponse
	if ExitCode(err) != ExitNoMatch || json.Unmarshal([]byte(out), &path) != nil || len(path.ToMatches) != 2 {
		t.Errorf("path to shared: %v\n%s", err, out)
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

// A line of a method selects the method, also where the method assigns a
// field on it, as a stack trace that names the line expects. The answer names
// the field. A line of a class body selects the field declared there.
func TestLineInPythonMethodSelectsTheMethod(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	write(t, repo, "bank.py", "class Account:\n"+
		"    rates = [\n        1,\n    ]\n\n"+
		"    def __init__(self, owner):\n        self.owner = owner\n        self.rows = [\n            1,\n        ]\n\n"+
		"    def one(self): self.single = 1\n\n\n"+
		"def make():\n    class Local:\n        depth = 1\n\n        def set(self):\n            self.width = 2\n\n    return Local\n")
	git(t, repo, "init", "-q")
	git(t, repo, "add", ".")
	git(t, repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "fixture")
	for _, verb := range []string{"def", "neighbors", "impact"} {
		for _, tc := range []struct {
			line, focus, aside string
		}{
			{"2", "Account.rates bank.py:2", ""},
			{"3", "Account.rates bank.py:2", ""},
			{"6", "Account.__init__ bank.py:6", ""},
			{"7", "Account.__init__ bank.py:6", "Account.owner"},
			{"8", "Account.__init__ bank.py:6", "Account.rows"},
			{"9", "Account.__init__ bank.py:6", ""},
			{"12", "Account.one bank.py:12", "Account.single"},
			{"17", "Local.depth bank.py:17", ""},
			{"20", "Local.set bank.py:19", "Local.width"},
		} {
			got := answerFieldLookup(t, repo, verb, "--symbol", "bank.py:"+tc.line)
			aside := ""
			for _, field := range got.OtherFields {
				aside += field.QualifiedName
			}
			if got.selected() != tc.focus || aside != tc.aside {
				t.Errorf("%s bank.py:%s = %s aside %q, want %s aside %q", verb, tc.line, got.selected(), aside, tc.focus, tc.aside)
			}
		}
		out, err := runFieldLookup(t, repo, verb, "--symbol", "bank.py:7", "--format", "text")
		if want := "Also 1 field on this line: Account.owner (bank.py:7); add --kind field to select it."; err != nil || !strings.Contains(out, want) {
			t.Errorf("%s: %v\n%s", verb, err, out)
		}
	}
}

// `path` selects its ends by the same rule and names the fields it left aside.
func TestPathNamesPythonFieldsLeftAside(t *testing.T) {
	t.Parallel()
	repo := pythonFieldsRepo(t)
	for _, tc := range []struct {
		from, to, note string
		err            bool
	}{
		{"caller", "limit", "To: also 3 fields of this name: A.limit (limits.py:13), B.limit (limits.py:20), C.limit (limits.py:27); use a qualified name to select one.", false},
		{"limit", "Wide.focus", "From: also 3 fields of this name: ", true},
		{"limits.py:13", "Wide.focus", "From: also 1 field on this line: A.limit (limits.py:13); use a qualified name to select it.", true},
	} {
		out, err := runFieldLookup(t, repo, "path", "--from", tc.from, "--to", tc.to)
		if (err != nil) != tc.err || !strings.Contains(out, tc.note) {
			t.Errorf("path %s %s: %v\n%s", tc.from, tc.to, err, out)
		}
	}
	out, err := runFieldLookup(t, repo, "path", "--from", "caller", "--to", "limit", "--format", "json")
	var got struct {
		From      []neighborEndpoint `json:"from_other_fields"`
		FromTotal int                `json:"from_other_fields_total"`
		To        []neighborEndpoint `json:"to_other_fields"`
		ToTotal   int                `json:"to_other_fields_total"`
	}
	if err != nil || json.Unmarshal([]byte(out), &got) != nil {
		t.Fatalf("%v\n%s", err, out)
	}
	if got.FromTotal != 0 || got.From != nil || got.ToTotal != 3 || len(got.To) != 3 || got.To[0].QualifiedName != "A.limit" {
		t.Errorf("path fields = %+v", got)
	}
	out, err = runFieldLookup(t, repo, "path", "--from", "limit", "--to", "caller", "--format", "json")
	got.From, got.FromTotal, got.To, got.ToTotal = nil, 0, nil, 0
	if err != nil || json.Unmarshal([]byte(out), &got) != nil || got.FromTotal != 3 || len(got.From) != 3 ||
		got.From[0].QualifiedName != "A.limit" || got.ToTotal != 0 || got.To != nil {
		t.Fatalf("reverse path fields: %v\n%s", err, out)
	}
	// A field that is asked for is an end of its own.
	out, _ = runFieldLookup(t, repo, "path", "--from", "caller", "--to", "A.limit")
	if strings.Contains(out, "also ") {
		t.Errorf("path to a field:\n%s", out)
	}
}

// A changed value in a class body is a change of the field, not of the class.
func TestDiffReportsAPythonClassValueAsItsField(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	for i, rate := range []string{"0.1", "0.2"} {
		write(t, repo, "limits.py", fmt.Sprintf("class Limits:\n    floor, ceiling = 1, %d\n    left, (low, high) = 2, (3, %d)\n", 80+10*i, 4+i))
		write(t, repo, "bank.py", "class Account:\n    RATE = "+rate+"\n\n    def interest(self):\n        return self.RATE\n")
		write(t, repo, "chain.py", fmt.Sprintf(`class C: a = b = %[1]d
class Group:
    left = middle = right = (
        %[1]d
    )
    all_items = low, high = (0, %[1]d)
    x, y = pair = (4, %[1]d)
    (head) = (tail) = %[1]d
    (only,) = single = (%[1]d,)
    stable = another = 10
    class Inner:
        count = %[1]d
        def load(self):
            def nested():
                return %[1]d
            return nested()
    def update(self):
        self.first = self.last = %[1]d
`, i+1))
		git(t, repo, "add", ".")
		git(t, repo, "-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", rate)
	}
	for _, args := range [][]string{{"commit", "HEAD"}, {"diff", "--base", "HEAD~1", "--head", "HEAD"}} {
		var out bytes.Buffer
		if err := Run(t.Context(), Options{Env: EntireEnv{RepoRoot: repo}, Version: "fields-test", Stdout: &out}, args); err != nil {
			t.Fatalf("%v: %v\n%s", args, err, out.String())
		}
		for _, name := range []string{
			"Account.RATE", "Limits.ceiling", "Limits.high",
			"C.a", "C.b", "Group.left", "Group.middle", "Group.right",
			"Group.head", "Group.tail", "Group.only", "Group.single",
			"Group.all_items", "Group.high", "Group.y", "Group.pair", "Group.Inner.count",
		} {
			if !strings.Contains(out.String(), "~ field "+name+" body changed") {
				t.Errorf("%v missing %s:\n%s", args, name, out.String())
			}
		}
		for _, name := range []string{"Group.Inner.load.nested", "Group.update"} {
			if !strings.Contains(out.String(), name+" body changed") {
				t.Errorf("%v missing %s:\n%s", args, name, out.String())
			}
		}
		for _, unexpected := range []string{
			"class Account", "class Limits", "Limits.floor", "Limits.left", "Limits.low",
			"class C", "class Group", "Group.Inner.load body changed", "Group.low", "Group.x",
			"Group.stable", "Group.another", "Group.first", "Group.last",
		} {
			if strings.Contains(out.String(), unexpected) {
				t.Errorf("%v unexpected %s:\n%s", args, unexpected, out.String())
			}
		}
	}
}

func TestDefJSONBudgetsSameNameFields(t *testing.T) {
	t.Parallel()
	response := buildDefResponse(defFixtureSnapshot(), defFlags{Symbol: "Edit", MemberLimit: defaultDefMemberLimit})
	response.OtherFields = []neighborEndpoint{
		{QualifiedName: "A.Edit", FilePath: strings.Repeat("a", 300)},
		{QualifiedName: "B.Edit", FilePath: strings.Repeat("b", 300)},
	}
	response.OtherFieldsTotal = 2
	response.NextSteps = []nextStep{{}}
	// First fit the complete answer without hints. Then give it one byte
	// less than the space needed for the remaining endpoints, before the
	// omission note. Each path is long enough to make room for the note.
	compact := response
	compact.Truncated, compact.NextSteps = true, nil
	for dropped := 0; dropped <= 2; dropped++ {
		before, err := encodeDefJSON(compact)
		if err != nil {
			t.Fatal(err)
		}
		budget := len(before)
		if dropped > 0 {
			budget--
			compact.OtherFields = compact.OtherFields[:len(compact.OtherFields)-1]
		}
		raw, err := fitDefJSON(response, budget, budget)
		var got defResponse
		if err != nil || len(raw) > budget || json.Unmarshal(raw, &got) != nil || !got.Truncated || len(got.Declarations) != 1 ||
			got.OtherFieldsTotal != 2 || len(got.OtherFields) != 2-dropped || len(got.OtherFields) > 0 && got.OtherFields[0].QualifiedName != "A.Edit" {
			t.Fatalf("dropped=%d budget=%d err=%v\n%s", dropped, budget, err, raw)
		}
		if dropped > 0 && (got.BudgetOmitted == nil || got.BudgetOmitted.OtherFields != dropped ||
			!strings.HasPrefix(got.BudgetOmitted.Note, fmt.Sprintf("%d more omitted", dropped))) {
			t.Fatalf("dropped=%d omission=%+v", dropped, got.BudgetOmitted)
		}
	}
}
