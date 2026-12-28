package cli

import (
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/sem"
)

func lineOfSubstring(t *testing.T, content, substr string) int {
	t.Helper()
	for idx, line := range strings.Split(content, "\n") {
		if strings.Contains(line, substr) {
			return idx + 1
		}
	}
	t.Fatalf("substring %q not found in fixture:\n%s", substr, content)
	return 0
}

// Criterion (7): neighbors --direction in on cross-file Go route handlers
// reports main as an incoming CALLS caller with the registration line in main.go.
func TestNeighborsGoRouteCrossFileHandlers(t *testing.T) {
	mainSrc := `package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", healthHandler)
	alias := readyHandler
	http.HandleFunc(
		"/ready",
		alias,
	)
	http.HandleFunc("/live", alias)
	r := gin.New()
	r.GET("/users", listUsers)
	api := r.Group("/api")
	api.POST("/orders", createOrder)
	http.ListenAndServe(":8080", mux)
	r.Run(":8081")
}
`
	handlersSrc := `package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func healthHandler(w http.ResponseWriter, r *http.Request) {}
func readyHandler(w http.ResponseWriter, r *http.Request)  {}
func listUsers(c *gin.Context)                             {}
func createOrder(c *gin.Context)                           {}
`
	repo := t.TempDir()
	write(t, repo, "main.go", mainSrc)
	write(t, repo, "handlers.go", handlersSrc)

	snap, err := sem.BuildProviderSnapshotWithOptions(t.Context(), repo, "test", sem.ProviderSnapshotOptions{
		Worktree: true,
		Profile:  sem.ProfileFull,
	})
	if err != nil {
		t.Fatal(err)
	}

	for _, tc := range []struct {
		handler string
		regLine string
	}{
		{"healthHandler", `mux.HandleFunc("/health", healthHandler)`},
		{"readyHandler", "http.HandleFunc("},
		{"listUsers", `r.GET("/users", listUsers)`},
		{"createOrder", `api.POST("/orders", createOrder)`},
	} {
		t.Run(tc.handler, func(t *testing.T) {
			wantLine := lineOfSubstring(t, mainSrc, tc.regLine)
			path := buildPathResponse(snap, pathFlags{
				From: "main", To: tc.handler, Relations: []string{"CALLS"}, MaxDepth: 1,
			}, newRepoLineReader(repo))
			if len(path.Steps) != 1 || path.Steps[0].Line != wantLine {
				t.Errorf("path to %s = %+v, want one step at main.go:%d", tc.handler, path.Steps, wantLine)
			}
			res := buildNeighborResponseOnDisk(snap, neighborFlags{
				Symbol:    tc.handler,
				Relation:  "CALLS",
				Direction: "in",
				Depth:     1,
				Limit:     defaultNeighborLimit,
			})
			annotateNeighborCallSites(&res, newRepoLineReader(repo))
			if len(res.Matches) != 1 {
				t.Fatalf("expected 1 match for %s, got %#v", tc.handler, res.Matches)
			}
			var found *neighborEdge
			for i := range res.Matches[0].Incoming {
				edge := &res.Matches[0].Incoming[i]
				if edge.Endpoint.Name == "main" && edge.Endpoint.FilePath == "main.go" {
					found = edge
					break
				}
			}
			if found == nil {
				t.Fatalf("handler %s missing incoming CALLS from main.go:main: %#v", tc.handler, res.Matches[0].Incoming)
			}
			if found.CallSite == nil {
				t.Fatalf("handler %s incoming CALLS from main missing call site: %#v", tc.handler, found)
			}
			if found.CallSite.FilePath != "main.go" || found.CallSite.Line != wantLine {
				t.Fatalf("handler %s call site = %s:%d, want main.go:%d",
					tc.handler, found.CallSite.FilePath, found.CallSite.Line, wantLine)
			}
			if tc.handler == "readyHandler" {
				also := lineOfSubstring(t, mainSrc, `http.HandleFunc("/live", alias)`)
				if found.CallSite.AdditionalSites != 1 || len(found.CallSite.AdditionalLines) != 1 || found.CallSite.AdditionalLines[0] != also {
					t.Fatalf("missing second alias registration at main.go:%d: %#v", also, found.CallSite)
				}
			}
		})
	}
}
