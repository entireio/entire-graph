package sem

import (
	"strings"
	"testing"
)

// End to end: a ServeMux with method patterns yields HANDLES_ROUTE edges to
// the path route, with the method in the evidence detail. A second method on
// the same path and symbol is the same edge and adds one evidence entry; the
// same pattern registered twice adds none.
func TestGoRouteServeMuxMethodPatternsSnapshot(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "server.go", `package main

import "net/http"

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /users/{id}", getUser)
	mux.HandleFunc("POST example.com/users", createUser)
	mux.Handle("DELETE /users/{id}", http.HandlerFunc(deleteUser))
	mux.HandleFunc("PUT /users/{id}", getUser)
	mux.HandleFunc("GET /users/{id}", getUser)
	mux.HandleFunc("GET /files/{path...}", func(w http.ResponseWriter, r *http.Request) {})
	mux.HandleFunc("HEAD /files/{path...}", func(w http.ResponseWriter, r *http.Request) {})
	mux.HandleFunc("get /lower", lower)
	http.ListenAndServe(":8080", mux)
}

func getUser(w http.ResponseWriter, r *http.Request)    {}
func createUser(w http.ResponseWriter, r *http.Request) {}
func deleteUser(w http.ResponseWriter, r *http.Request) {}
func lower(w http.ResponseWriter, r *http.Request)      {}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]string{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "HANDLES_ROUTE" {
			continue
		}
		if strings.Contains(relation.ToID, "GET") || strings.Contains(relation.ToID, "example.com") || strings.Contains(relation.ToID, "lower") {
			t.Fatalf("route id carries pattern text: %#v", relation)
		}
		var details []string
		for _, evidence := range relation.Evidence {
			details = append(details, evidence.Detail)
		}
		got[lastSegment(relation.FromID)+" "+relation.ToID] = strings.Join(details, " | ")
	}
	want := map[string]string{
		"getUser " + expectedExternalID("route", "/users/{id}"):    "GET /users/{id} -> getUser | PUT /users/{id} -> getUser",
		"createUser " + expectedExternalID("route", "/users"):      "POST /users -> createUser",
		"deleteUser " + expectedExternalID("route", "/users/{id}"): "DELETE /users/{id} -> deleteUser",
		"main " + expectedExternalID("route", "/files/{path...}"):  "GET /files/{path...} | HEAD /files/{path...}",
	}
	for key, detail := range want {
		if got[key] != detail {
			t.Errorf("%s: evidence %q, want %q (all: %v)", key, got[key], detail, got)
		}
	}
	if len(got) != len(want) {
		t.Errorf("HANDLES_ROUTE edges = %v, want exactly %v", got, want)
	}
}
