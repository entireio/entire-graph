package sem

import (
	"strings"
	"testing"
)

type goRouteAccuracyCase struct {
	name    string
	content string
	want    []string
}

// A withheld or composed Go registration must not reappear as a bare path
// through the pattern-level route literal fallback, and a composed route is
// emitted exactly. (todos-resource: Routes() returns a router main mounts
// under /todos, which is not composable, so nothing under it is emitted.)
func TestGoRouteAccuracySnapshotDoesNotResurrectBarePaths(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "todos.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

type todosResource struct{}

func (rs todosResource) Routes() chi.Router {
	r := chi.NewRouter()
	r.Get("/list", rs.List)
	r.Route("/{id}", func(r chi.Router) {
		r.Get("/sync", rs.Sync)
	})
	return r
}

func (rs todosResource) List(w http.ResponseWriter, r *http.Request) {}

func (rs todosResource) Sync(w http.ResponseWriter, r *http.Request) {}
`)
	writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	r := chi.NewRouter()
	r.Mount("/todos", todosResource{}.Routes())
	r.Route("/api", func(r chi.Router) {
		r.Get("/health", health)
	})
	http.ListenAndServe(":3333", r)
}

func health(w http.ResponseWriter, r *http.Request) {}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	for _, relation := range snapshot.Relations {
		if relation.Type != "HANDLES_ROUTE" {
			continue
		}
		switch relation.ToID {
		// (A Route/Group prefix literal such as "/{id}" is a separate,
		// pre-existing pattern-level match and is not asserted here.)
		case expectedExternalID("route", "/list"), expectedExternalID("route", "/sync"),
			expectedExternalID("route", "/{id}/sync"), expectedExternalID("route", "/health"):
			t.Fatalf("bare or unmounted path emitted: %#v", relation)
		}
	}
	if !hasRelationToExternalRoute(snapshot.Relations, "HANDLES_ROUTE", "health", "/api/health") {
		t.Fatalf("missing composed /api/health: %#v", snapshot.Relations)
	}
}

// At the edges level an inline or local-variable handler gets the composed
// route from its enclosing function, and the bare literal of any
// registration the Go pass decided is never re-emitted by the route literal
// fallback. The claim is by position: an identical literal registered
// correctly elsewhere is still emitted.
func TestGoRouteAccuracySnapshotInlineHandlersAndPositions(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func healthHandler(w http.ResponseWriter, r *http.Request) {}

func adminRoutes() chi.Router {
	sub := chi.NewRouter()
	sub.Get("/health", healthHandler)
	sub.Get("/stats", func(w http.ResponseWriter, r *http.Request) {})
	return sub
}

func main() {
	r := chi.NewRouter()
	local := func(w http.ResponseWriter, r *http.Request) {}
	r.Get("/health", func(w http.ResponseWriter, r *http.Request) {})
	r.Route("/api", func(r chi.Router) {
		r.Get("/users", local)
		r.Get("/items", func(w http.ResponseWriter, r *http.Request) {})
	})
	r.Mount("/admin", adminRoutes())
	m := http.NewServeMux()
	m.HandleFunc("/x", healthHandler)
	http.Handle("/a/", http.StripPrefix("/a", m))
	// r.Get("/commented", healthHandler)
	http.ListenAndServe(":1", r)
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_ROUTE" {
			got[lastSegment(relation.FromID)+" "+relation.ToID] = true
		}
	}
	for _, want := range []string{"main /health", "main /api/users", "main /api/items", "main /a/"} {
		if !got[strings.Replace(want, " ", " "+expectedExternalID("route", ""), 1)] {
			t.Fatalf("missing %s: %v", want, got)
		}
	}
	for key := range got {
		for _, bare := range []string{"/users", "/items", "/stats", "/x", "/a", "/api", "/admin", "/commented"} {
			if strings.HasSuffix(key, " "+expectedExternalID("route", bare)) {
				t.Fatalf("bare or undetermined path emitted: %s (all: %v)", key, got)
			}
		}
		if strings.HasPrefix(key, "adminRoutes ") || strings.HasPrefix(key, "healthHandler ") {
			t.Fatalf("route of a returned or StripPrefix'd router emitted: %s (all: %v)", key, got)
		}
	}
}

// A file that only builds groups (and hands them to helpers elsewhere)
// registers nothing, and its prefix literals are not routes either.
func TestGoRouteAccuracySnapshotPrefixOnlyFile(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "main.go", `package main

import "github.com/gin-gonic/gin"

var router = gin.Default()

func getRoutes() {
	v1 := router.Group("/v1")
	addUserRoutes(v1)
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_ROUTE" {
			t.Fatalf("a group prefix was emitted as a route: %#v", relation)
		}
	}
}

// String arguments of calls whose receiver is known not to be a router
// (request contexts, HTTP clients and request constructors, request helpers)
// never reach the route literal fallback; a literal on a receiver of unknown
// type is left to it.
func TestGoRouteAccuracySnapshotNonRouterLiterals(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "main.go", `package main

import (
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/gofiber/fiber/v2"
)

var client = &http.Client{}

func testRequest(t *testing.T, method, path string) *http.Response { return nil }

func handler(c *gin.Context) {
	c.Redirect(http.StatusFound, "/redirect-target")
	c.Set("/context-key", 1)
	v, _ := c.Get("/context-get")
	_ = v
}

func fiberHandler(c *fiber.Ctx) error {
	fiber.Post("/fiber-client-post")
	return c.Redirect("/fiber-redirect")
}

func TestX(t *testing.T) {
	http.Get("/client-get")
	req := httptest.NewRequest("GET", "/test-request", nil)
	_ = req
	client.Get("/client-var")
	if resp := testRequest(t, "HEAD", "/helper-request"); resp.Header.Get("X-A") != "" {
		t.Fatal()
	}
	cache.Get("/unknown-receiver")
	st := store{}
	_ = st.Get("/store-key")
	api := &apiClient{}
	api.Post("/api-client-post", nil)
	mux := &http.ServeMux{}
	mux.Handle("/mux-literal", nil)
}

func other() {
	kv := store{}
	kv = lookup()
	_ = kv.Get("/kv-unknown")
}

type store struct{}

func (store) Get(key string) any { return nil }

type apiClient struct{}

func (*apiClient) Post(path string, body any) {}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	got := map[string]bool{}
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_ROUTE" {
			got[relation.ToID] = true
		}
	}
	for _, path := range []string{"/redirect-target", "/context-key", "/context-get", "/fiber-client-post", "/fiber-redirect", "/client-get", "/test-request", "/client-var", "/helper-request", "/store-key", "/api-client-post"} {
		if got[expectedExternalID("route", path)] {
			t.Fatalf("non-router literal %s emitted as a route: %v", path, got)
		}
	}
	if !got[expectedExternalID("route", "/kv-unknown")] {
		t.Fatalf("a name also bound to an unknown value must be left to the route literal fallback: %v", got)
	}
	if !got[expectedExternalID("route", "/unknown-receiver")] {
		t.Fatalf("a literal on an unknown receiver must be left to the route literal fallback: %v", got)
	}
}
