package sem

import (
	"strings"
	"testing"
)

func slicesContain(values []string, want string) bool {
	for _, value := range values {
		if value == want {
			return true
		}
	}
	return false
}

// Go declares GraphQL support, but prose in its comments must produce no boundary.
func TestGraphQLBodyScanSkipsProseInUndeclaredLanguages(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "store.go", `package store

// Load runs a query string against the index and will mutation-test the
// result. Callers subscription cancel semantics are documented above.
func Load(name string) string {
	return name
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_GRAPHQL" {
			t.Fatalf("Go prose produced a GraphQL boundary: %+v", relation)
		}
	}
}

// TestGraphQLOperationsRequireLiteralContext pins the precision fix. The
// operation patterns used to run over whole symbol bodies, so they matched
// three kinds of non-GraphQL text: prose ("query the columns" in a docstring),
// comments, and — for the selection-set pattern, which looks for
// `<keyword> <name>? (args)? {` — an ordinary method declared as `query() {}`.
// Confining them to string and template literals removes the code and comment
// cases; requiring a selection set inside the literal removes the prose.
func TestGraphQLOperationsRequireLiteralContext(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "client.ts", `export function loadViewer(id: string): unknown {
  return gql`+"`"+`query GetViewer($id: ID!) { viewer { id } }`+"`"+`;
}

export function plainString(): unknown {
  return request("mutation UpdateUser($id: ID!) { updateUser(id: $id) { id } }");
}

export class Repo {
  query() {
    return 1;
  }
}
`)
	writeFile(t, repo, "client.py", `def fetch(client):
    """Run a query against the API and query the cache for results."""
    return client.execute("""
        query ListUsers { users { id } }
    """)
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "HANDLES_GRAPHQL" {
			continue
		}
		from := relation.FromID[strings.LastIndex(relation.FromID, ":")+1:]
		to := relation.ToID
		found[from+" => "+to[strings.Index(to, "graphql:")+len("graphql:"):]] = true
	}
	// A tagged template, a plain string argument and a Python triple-quoted
	// literal are all real embeddings and must be found.
	for _, want := range []string{
		"loadViewer => query GetViewer",
		"loadViewer => query viewer",
		"plainString => mutation UpdateUser",
		"fetch => query ListUsers",
		"fetch => query users",
	} {
		if !found[want] {
			t.Errorf("missing real GraphQL boundary %q; got %v", want, sortedKeysOf(found))
		}
	}
	// Prose in the same docstring, and a method that merely looks like an
	// operation, must produce nothing.
	for key := range found {
		for _, forbidden := range []string{"query the", "query against", "query return", "query cache"} {
			if strings.Contains(key, forbidden) {
				t.Errorf("non-GraphQL text produced a boundary: %q", key)
			}
		}
	}
}

// TestGraphQLOperationSurvivesObjectValuedVariableDefault covers a valid
// operation the selection-set gate rejected: its parameter pattern forbade
// braces, so a variable default holding an object value (`$f: Filter = {enabled:
// true}`) never matched and BOTH the operation-name edge and the root-field
// edges disappeared — the whole operation, not just the default.
//
// The interpolation half is the same test because widening the parameter
// pattern is what admits it: `${fragments.join("\n  ")}` inside an argument list
// reads as root fields named `$` and `n` — symbols naming nothing — unless the
// root-field scan refuses a GraphQL Name that starts with `$` or follows an
// escape.
func TestGraphQLOperationSurvivesObjectValuedVariableDefault(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "client.ts", `export function search(): unknown {
  return gql`+"`"+`query SearchUsers($f: Filter = {enabled: true}) { users { id } }`+"`"+`;
}

export function control(): unknown {
  return gql`+"`"+`query PlainUsers($f: String) { users { id } }`+"`"+`;
}

export function interpolated(fragments: string[], shaArgs: string): unknown {
  return gql`+"`"+`query EmailResolution($c: String, ${shaArgs}) {
  ${fragments.join("\n  ")}
}`+"`"+`;
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "HANDLES_GRAPHQL" {
			continue
		}
		from := relation.FromID[strings.LastIndex(relation.FromID, ":")+1:]
		to := relation.ToID
		found[from+" => "+to[strings.Index(to, "graphql:")+len("graphql:"):]] = true
	}
	for _, want := range []string{
		"search => query SearchUsers",
		"search => query users",
		"control => query PlainUsers",
		"control => query users",
		"interpolated => query EmailResolution",
	} {
		if !found[want] {
			t.Errorf("missing GraphQL boundary %q; got %v", want, sortedKeysOf(found))
		}
	}
	// An interpolation is not a selection: a field named `$` or `n` names
	// nothing, and a symbol naming nothing is worse than a missing one.
	for key := range found {
		for _, forbidden := range []string{"query $", "query n", "query fragments", "query join"} {
			if strings.Contains(key, forbidden) {
				t.Errorf("template interpolation produced the boundary %q; got %v", key, sortedKeysOf(found))
			}
		}
	}
}

// TestGraphQLDocumentFileNeedsNoLiteral guards a regression the unit tests
// missed and a real repository caught: requiring a host-language literal
// silently dropped every operation in a standalone .graphql/.gql document,
// where the whole file IS the document and there is no literal to look inside.
//
// The shape is taken from a Tina-generated queries.gql in the next.js examples,
// which is also the case that used to report the variable `$relativePath` as a
// root field.
func TestGraphQLDocumentFileNeedsNoLiteral(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "queries.gql", `query posts($relativePath: String!) {
  posts(relativePath: $relativePath) {
    id
  }
}

query postsConnection {
  postsConnection {
    totalCount
  }
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_GRAPHQL" {
			to := relation.ToID
			found[to[strings.Index(to, "graphql:")+len("graphql:"):]] = true
		}
	}
	for _, want := range []string{"query posts", "query postsConnection"} {
		if !found[want] {
			t.Errorf("missing %q from a standalone GraphQL document; got %v", want, sortedKeysOf(found))
		}
	}
	for name := range found {
		if strings.Contains(name, "$") {
			t.Errorf("a GraphQL variable was reported as a root field: %q", name)
		}
	}
}

// TestGraphQLOperationGateIsPerMatch pins that the selection-set requirement is
// evaluated at each match, not across the whole literal. Checking the literal
// as a unit let one real operation vouch for every other keyword in it, so a
// docstring holding both a query and the words "query the cache" emitted all of
// them — the precision fix only appeared to work because the corpora had no
// literal mixing the two.
func TestGraphQLOperationGateIsPerMatch(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "mix.py", `def fetch(client):
    return client.execute("""
        Run this query against the API and query the cache.
        query ListUsers { users { id } }
    """)
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	var names []string
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_GRAPHQL" {
			to := relation.ToID
			names = append(names, to[strings.Index(to, "graphql:")+len("graphql:"):])
		}
	}
	if !slicesContain(names, "query ListUsers") {
		t.Errorf("the real operation was lost: %v", names)
	}
	for _, prose := range []string{"query against", "query the"} {
		if slicesContain(names, prose) {
			t.Errorf("prose in the same literal as a real operation still emitted %q: %v", prose, names)
		}
	}
}

func TestGoGraphQLRequestEvidence(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "client.go", `package client
func load() {
    graphql.NewRequest(/* document */ "query GetViewer { viewer { id } }")
    println("#graphql\n{ account { id } }")
    graphql.NewRequest(`+"`"+`# query Old { obsolete }
        mutation Save { save(text: "query Fake { bogus }", note: """query Sample { ghost }""") { id } }
    `+"`"+`,)
}
func ignored(suffix string) {
    // graphql.NewRequest("query Comment { phantom }")
    other.NewRequest("query Other { phantom }")
    client.graphql.NewRequest("query Nested { phantom }")
    graphql.NewRequest("query Computed { phantom }" + suffix)
    println(suffix + "#graphql\nquery Joined { phantom }")
    println("query Fixture { phantom }")
    println("graphql.NewRequest(\"query Quoted { phantom }\")")
}
func neighbor() {}; func request() { graphql.NewRequest("{ current }") }
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	want := [][2]string{
		{"load", "query GetViewer"}, {"load", "query viewer"}, {"load", "query account"},
		{"load", "mutation Save"}, {"load", "mutation save"}, {"request", "query current"},
	}
	for _, edge := range want {
		if !hasRelationByLastSegment(snapshot.Relations, "HANDLES_GRAPHQL", edge[0], edge[1]) {
			t.Errorf("missing GraphQL edge %s -> %s", edge[0], edge[1])
		}
	}
	var got []string
	for _, r := range snapshot.Relations {
		if r.Type == "HANDLES_GRAPHQL" {
			got = append(got, r.FromID+" -> "+r.ToID)
		}
	}
	if len(got) != len(want) {
		t.Fatalf("want exactly %d GraphQL edges, got %d:\n%s", len(want), len(got), strings.Join(got, "\n"))
	}
}
