package sem

import "testing"

func TestGoRouteMalformedFallbackDoesNotDuplicateInlineRoutes(t *testing.T) {
	const source = `package main
import "net/http"
func handler(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) {
 mux.HandleFunc("/named", handler)
 mux.HandleFunc("/inline", func(w http.ResponseWriter, r *http.Request) {})
 // router.GET("/comment-only", handler)
 g := e.Group("/prefix-only")
 g.GET("/group-child", handler)
}
func broken(
`

	repo := t.TempDir()
	writeFile(t, repo, "main.go", source)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "fallback-review")
	if err != nil {
		t.Fatal(err)
	}
	if len(snapshot.Header.PartialFailures) == 0 {
		t.Fatal("malformed source must report a machine-readable partial failure")
	}
	for _, route := range []string{"/named", "/inline", "/comment-only", "/prefix-only", "/group-child"} {
		count := 0
		for _, relation := range snapshot.Relations {
			if relation.Type == "HANDLES_ROUTE" && relation.ToID == expectedExternalID("route", route) {
				count++
			}
		}
		want := 0
		if route == "/named" {
			want = 1
		}
		if count != want {
			t.Errorf("%s: got %d route relations, want %d", route, count, want)
		}
	}
}
