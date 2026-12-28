package corpus_test

import (
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

// The expectations describe the intended graph. They survive a golden
// update and the deletion of the last gap in a fixture.
type callCase struct {
	behavior string
	want     map[string]bool
}

// readCallCases reads NAME.calls beside each fixture that has one: the
// behaviour on the first line, then one "+" or "-" expectation per line.
// One file per fixture, so changes that add expectations for different
// fixtures never edit the same file.
func readCallCases(t *testing.T, fixtures []string) map[string]callCase {
	t.Helper()
	cases := map[string]callCase{}
	for _, name := range fixtures {
		path := "testdata/" + name + ".calls"
		data, err := os.ReadFile(filepath.FromSlash(path))
		if os.IsNotExist(err) {
			continue
		}
		if err != nil {
			t.Fatal(err)
		}
		behavior, lines, ok := strings.Cut(strings.TrimSpace(strings.ReplaceAll(string(data), "\r\n", "\n")), "\n")
		if !ok || behavior == "" || strings.HasPrefix(behavior, "+ ") || strings.HasPrefix(behavior, "- ") {
			t.Fatalf("%s: want the behaviour on the first line, then one expectation per line", path)
		}
		want := map[string]bool{}
		for _, line := range strings.Split(lines, "\n") {
			sign, edge, _ := strings.Cut(line, " ")
			_, parts := relationOf(edge)
			_, duplicate := want[edge]
			if (sign != "+" && sign != "-") || (len(parts) != 3 && len(parts) != 4) || parts[1] != "->" || strings.Join(strings.Fields(edge), " ") != edge || duplicate {
				t.Fatalf("%s: malformed or duplicate expectation %q", path, line)
			}
			want[edge] = sign == "+"
		}
		cases[name] = callCase{behavior, want}
	}
	return cases
}

// An expectation names a CALLS relation unless its first word is another
// relation type, as in `LISTENS_ON handler -> signal`.
func relationOf(edge string) (string, []string) {
	parts := strings.Fields(edge)
	if len(parts) > 0 && parts[0] != "CALLS" && strings.Trim(parts[0], "ABCDEFGHIJKLMNOPQRSTUVWXYZ_") == "" {
		return parts[0], parts[1:]
	}
	return "CALLS", parts
}

// label names an expectation with its relation type.
func label(edge string) string {
	if kind, _ := relationOf(edge); kind == "CALLS" {
		return "CALLS " + edge
	}
	return edge
}

// Swift parameter labels are external. The last name before the colon
// is the receiver used in the body, as in "from p: Product".
var swiftParameter = regexp.MustCompile(`^\s*(?:\w+\s+)?(\w+)\s*:\s*(?:inout\s+)?(\w+)[?!]?\s*$`)

// Compare direct parameter calls with their signature type in every Swift
// fixture, including those without a .calls file. A base class can own a
// method, but a namesake of the declared type must be the same declaration.
// A local has no signature edge. The typed-receiver fixture checks locals
// and calls on factory results separately.
func checkSwiftReceiverNamesakes(t *testing.T, snapshot sem.ProviderSnapshot) {
	t.Helper()
	symbols := make(map[string]*sem.SymbolRecord)
	for i := range snapshot.Symbols {
		s := &snapshot.Symbols[i]
		if s.Language == "Swift" {
			symbols[s.ID] = s
		}
	}
	if len(symbols) == 0 {
		return
	}
	type signatureType struct{ caller, name string }
	uses := make(map[signatureType]string)
	for _, r := range snapshot.Relations {
		if ty := symbols[r.ToID]; r.Type == "USES_TYPE" && ty != nil {
			key := signatureType{r.FromID, ty.Name}
			if id, seen := uses[key]; seen && id != ty.ID {
				uses[key] = "" // A short name alone cannot disambiguate the signature.
			} else {
				uses[key] = ty.ID
			}
		}
	}
	for _, r := range snapshot.Relations {
		if r.Type != "CALLS" || r.Reason != "method call resolved via typed parameter receiver" {
			continue
		}
		caller, method := symbols[r.FromID], symbols[r.ToID]
		if caller == nil || method == nil {
			continue
		}
		owner := symbols[method.ContainerID]
		if owner == nil {
			continue
		}
		want := uses[signatureType{caller.ID, owner.Name}]
		if want == "" || want == owner.ID {
			continue
		}
		_, params, _ := strings.Cut(caller.Signature, "(")
		params, _, _ = strings.Cut(params, ")")
		for part := range strings.SplitSeq(params, ",") {
			p := swiftParameter.FindStringSubmatch(part)
			if p == nil || p[2] != owner.Name {
				continue
			}
			for _, site := range r.Evidence {
				if site.Kind == "call_site" && site.Detail == p[1]+"."+method.Name {
					t.Errorf("%s: %s calls %s but USES_TYPE names %s", caller.ID, site.Detail, method.ID, want)
				}
			}
		}
	}
}

// Match whole IDs, including overload suffixes. The optional resolution
// distinguishes an exact call from a merely inferred candidate.
func (c callCase) check(t *testing.T, name string, snapshot sem.ProviderSnapshot) {
	t.Helper()
	checkSwiftReceiverNamesakes(t, snapshot)
	if c.want == nil {
		return
	}
	base := filepath.Join("testdata", filepath.FromSlash(name))
	note, err := os.ReadFile(base + ".gap")
	if err != nil && !os.IsNotExist(err) {
		t.Fatal(err)
	}
	known := map[string]bool{}
	missing := map[string]bool{}
	for _, line := range strings.Split(strings.ReplaceAll(string(note), "\r\n", "\n"), "\n") {
		if edge, ok := strings.CutPrefix(line, "check: lacks CALLS "); ok {
			known[edge] = true
		} else if edge, ok := strings.CutPrefix(line, "check: shows CALLS "); ok {
			known[edge] = false
		} else if id, ok := strings.CutPrefix(line, "check: lacks symbol "); ok {
			missing[strings.TrimSpace(id)] = true
		}
	}
	got := map[string]bool{}
	prefix := snapshot.Header.RepoKey + ":"
	nodes := map[string]bool{}
	for _, f := range snapshot.Files {
		nodes["file:"+f.Path] = true
	}
	for _, sym := range snapshot.Symbols {
		nodes[strings.TrimPrefix(sym.ID, prefix)] = true
	}
	for _, ext := range snapshot.Externals {
		nodes[strings.TrimPrefix(ext.ID, prefix)] = true
	}
	if err := c.checkEndpoints(nodes, missing); err != nil {
		t.Fatalf("%s: %s: %v", name, c.behavior, err)
	}
	for _, r := range snapshot.Relations {
		edge := strings.TrimPrefix(r.FromID, prefix) + " -> " + strings.TrimPrefix(r.ToID, prefix)
		if r.Type != "CALLS" {
			edge = string(r.Type) + " " + edge
		}
		got[edge] = true
		got[edge+" "+string(r.Resolution)] = true
	}
	if err := c.compare(got, known); err != nil {
		t.Fatalf("%s: %s: %v", name, c.behavior, err)
	}
}

// A negative assertion would pass vacuously if the parser lost its caller
// or target. A forbidden external endpoint may disappear with the false call.
func (c callCase) checkEndpoints(nodes, missing map[string]bool) error {
	for edge, want := range c.want {
		_, parts := relationOf(edge)
		for _, id := range []string{parts[0], parts[2]} {
			if !want && strings.HasPrefix(id, "external:") {
				continue
			}
			if nodes[id] == missing[id] {
				return fmt.Errorf("%s: endpoint %s present=%t, documented missing=%t", label(edge), id, nodes[id], missing[id])
			}
		}
	}
	return nil
}

func (c callCase) compare(got, known map[string]bool) error {
	for edge, want := range c.want {
		expected, open := known[edge]
		if open && (expected != want || got[edge] == want) {
			return fmt.Errorf("review the stale .gap check for %s before recording a new golden", label(edge))
		}
		if !open && got[edge] != want {
			return fmt.Errorf("%s: present=%t, want %t", label(edge), got[edge], want)
		}
	}
	return nil
}

func TestCallExpectationsRequireEvidence(t *testing.T) {
	c := callCase{want: map[string]bool{"a -> b": true, "a -> c": false}}
	nodes := map[string]bool{"a": true, "b": true, "c": true}
	if err := c.checkEndpoints(nodes, nil); err != nil {
		t.Fatal(err)
	}
	if c.checkEndpoints(nodes, map[string]bool{"b": true}) == nil {
		t.Fatal("accepted a stale missing-symbol exception")
	}
	delete(nodes, "c")
	if c.checkEndpoints(nodes, nil) == nil {
		t.Fatal("a missing target made a forbidden call pass vacuously")
	}
	if err := c.checkEndpoints(nodes, map[string]bool{"c": true}); err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		label      string
		got, known map[string]bool
		ok         bool
	}{
		{"clean", map[string]bool{"a -> b": true}, nil, true},
		{"lost target", map[string]bool{"a -> b2": true}, nil, false},
		{"spurious target", map[string]bool{"a -> b": true, "a -> c": true}, nil, false},
		{"documented defect", nil, map[string]bool{"a -> b": true}, true},
		{"unrelated gap", nil, map[string]bool{"a -> c": false}, false},
		{"retire fixed gap", map[string]bool{"a -> b": true}, map[string]bool{"a -> b": true}, false},
		{"other relation is not a call", map[string]bool{"LISTENS_ON a -> b": true}, nil, false},
	} {
		if err := c.compare(tc.got, tc.known); (err == nil) != tc.ok {
			t.Errorf("%s: %v", tc.label, err)
		}
	}
	listens := callCase{want: map[string]bool{"LISTENS_ON a -> b": true, "LISTENS_ON a -> c": false}}
	if err := listens.compare(map[string]bool{"LISTENS_ON a -> b": true}, nil); err != nil {
		t.Error(err)
	}
	if listens.compare(map[string]bool{"a -> b": true}, nil) == nil {
		t.Error("a call satisfied a LISTENS_ON expectation")
	}
	if err := listens.checkEndpoints(map[string]bool{"a": true, "b": true, "c": true}, nil); err != nil {
		t.Error(err)
	}
}
