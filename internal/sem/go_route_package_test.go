package sem

import (
	"slices"
	"sort"
	"strings"
	"testing"
)

func snapshotSymbolsByID(snapshot ProviderSnapshot) map[string]SymbolRecord {
	byID := make(map[string]SymbolRecord, len(snapshot.Symbols))
	for _, sym := range snapshot.Symbols {
		byID[sym.ID] = sym
	}
	return byID
}

func findHandlesRoute(snapshot ProviderSnapshot, from, route string) (RelationRecord, bool) {
	wantTo := expectedExternalID("route", route)
	for _, rel := range snapshot.Relations {
		if rel.Type == "HANDLES_ROUTE" && lastSegment(rel.FromID) == from && rel.ToID == wantTo {
			return rel, true
		}
	}
	return RelationRecord{}, false
}

func findCallsRelation(snapshot ProviderSnapshot, from, to string) (RelationRecord, bool) {
	for _, rel := range snapshot.Relations {
		if rel.Type == "CALLS" && lastSegment(rel.FromID) == from && lastSegment(rel.ToID) == to {
			return rel, true
		}
	}
	return RelationRecord{}, false
}

func hasEvidenceKind(rel RelationRecord, kind string) bool {
	for _, ev := range rel.Evidence {
		if ev.Kind == kind {
			return true
		}
	}
	return false
}

func routeRelationKeys(snapshot ProviderSnapshot) []string {
	var out []string
	for _, rel := range snapshot.Relations {
		if rel.Type == "HANDLES_ROUTE" {
			out = append(out, lastSegment(rel.FromID)+" "+rel.ToID)
		}
	}
	sort.Strings(out)
	return out
}

func callsRelationKeys(snapshot ProviderSnapshot) []string {
	var out []string
	for _, rel := range snapshot.Relations {
		if rel.Type == "CALLS" {
			out = append(out, lastSegment(rel.FromID)+" -> "+lastSegment(rel.ToID)+" ["+rel.Resolution+"]")
		}
	}
	sort.Strings(out)
	return out
}

func hasAnyRoute(snapshot ProviderSnapshot, route string) bool {
	wantTo := expectedExternalID("route", route)
	for _, rel := range snapshot.Relations {
		if rel.Type == "HANDLES_ROUTE" && rel.ToID == wantTo {
			return true
		}
	}
	return false
}

// Criterion (1): handlers declared in another file of the same package receive
// HANDLES_ROUTE and an inbound package-resolved CALLS edge with evidence kind
// go_route_handler_call. Same-file handlers keep exact CALLS resolution.
func TestGoRoutePackageCrossFileHandlers(t *testing.T) {
	t.Run("handle_serves_unwrapped_muxes_at_their_full_paths", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "handlers.go", `package app
import "net/http"
type server struct{ mux *http.ServeMux }
var shared = http.NewServeMux()
func users(http.ResponseWriter, *http.Request) {}
func status(http.ResponseWriter, *http.Request) {}
func health(http.ResponseWriter, *http.Request) {}
`)
		writeFile(t, repo, "routes.go", `package app
import "net/http"
func (s *server) register() {
	root := http.NewServeMux()
	api := http.NewServeMux()
	api.HandleFunc("/api/users", users)
	s.mux.HandleFunc("/internal/status", status)
	shared.HandleFunc("/shared/health", health)
	root.Handle("/api/", api)
	http.Handle("/internal/", s.mux)
	http.Handle("/shared/", (shared))
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for handler, path := range map[string]string{"users": "/api/users", "status": "/internal/status", "health": "/shared/health"} {
			if route, ok := findHandlesRoute(snapshot, handler, path); !ok || len(route.WarningCodes) != 0 {
				t.Errorf("want placed %s on %s, got %#v in %v", path, handler, route, routeRelationKeys(snapshot))
			}
			if call, ok := findCallsRelation(snapshot, "server.register", handler); !ok || !hasEvidenceKind(call, "go_route_handler_call") {
				t.Errorf("missing registration from server.register to %s: %v", handler, callsRelationKeys(snapshot))
			}
		}
	})

	t.Run("handle_mounts_wrapped_muxes_consistently", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package app
import "net/http"
var packageMux = http.NewServeMux()
var nestedMux = http.NewServeMux()
func wrap(h http.Handler) http.Handler { return h }
func health(http.ResponseWriter, *http.Request) {}
func register() {
	local := http.NewServeMux()
	nested := http.NewServeMux()
	packageMux.HandleFunc("/package", health)
	local.HandleFunc("/local", health)
	nestedMux.HandleFunc("/package-nested", health)
	nested.HandleFunc("/local-nested", health)
	http.Handle("/a/", wrap(packageMux))
	http.Handle("/b/", wrap(local))
	http.Handle("/c/", wrap(wrap(nestedMux)))
	http.Handle("/d/", wrap(wrap(nested)))
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, path := range []string{"/a/", "/b/", "/c/", "/d/"} {
			if !hasAnyRoute(snapshot, path) {
				t.Errorf("lost outer registration %s: %v", path, routeRelationKeys(snapshot))
			}
		}
		for _, path := range []string{"/package", "/local", "/package-nested", "/local-nested"} {
			if hasAnyRoute(snapshot, path) {
				t.Errorf("guessed route %s under a wrapped mux: %v", path, routeRelationKeys(snapshot))
			}
		}
		if call, ok := findCallsRelation(snapshot, "register", "health"); ok && hasEvidenceKind(call, "go_route_handler_call") {
			t.Fatalf("suppressed registration retained a call: %#v", call)
		}
	})

	t.Run("wrapped_package_mux_keeps_unplaced_route", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package main
import (
	"net/http"
	"github.com/rs/cors"
)
var mux = http.NewServeMux()
func health(http.ResponseWriter, *http.Request) {}
func init() { mux.HandleFunc("/health", health) }
func main() { http.ListenAndServe(":8080", cors.Default().Handler(mux)) }
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		route, ok := findHandlesRoute(snapshot, "health", "/health")
		if !ok || !slices.Contains(route.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("want an unplaced /health on health, got %#v in %v", route, routeRelationKeys(snapshot))
		}
		call, ok := findCallsRelation(snapshot, "init", "health")
		if !ok || !hasEvidenceKind(call, "go_route_handler_call") {
			t.Fatalf("missing registration from init to health: %v", callsRelationKeys(snapshot))
		}
	})

	t.Run("same_line_declarations_and_repeated_sites", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "site.go", `package api
import "net/http"
func health(http.ResponseWriter,*http.Request) {}; func register(m *http.ServeMux){ m.HandleFunc("/one",health) }
func other(m *http.ServeMux) {
	m.HandleFunc("/two",health)
	m.HandleFunc("/three",health)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for from, want := range map[string][]int{"register": {3}, "other": {5, 6}} {
			call, ok := findCallsRelation(snapshot, from, "health")
			if !ok {
				t.Fatalf("missing %s -> health in %v", from, callsRelationKeys(snapshot))
			}
			var got []int
			for _, site := range call.Evidence {
				if site.Kind == "go_route_handler_call" {
					got = append(got, site.StartLine)
				}
			}
			if !slices.Equal(got, want) {
				t.Fatalf("%s -> health sites %v, want %v", from, got, want)
			}
		}
	})

	t.Run("known_helper_receives_package_mux", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package api
import "net/http"
var mux = http.NewServeMux()
func health(http.ResponseWriter,*http.Request) {}
func init() { register(mux) }
`)
		writeFile(t, repo, "site.go", `package api
import "net/http"
func register(m *http.ServeMux) { m.HandleFunc("/health", health) }
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "health", "/health"); !ok {
			t.Fatalf("lost forwarded mux registration: %v", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "register", "health"); !ok {
			t.Fatalf("missing registering caller: %v", callsRelationKeys(snapshot))
		}
	})

	t.Run("receiver_type_beats_same_file_method_name", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "site.go", `package demo
import "net/http"
type Wrong struct{}
func (*Wrong) Serve(http.ResponseWriter, *http.Request) {}
func Register(mux *http.ServeMux, h *Right) {
    mux.HandleFunc("/health", h.Serve)
}
`)
		writeFile(t, repo, "right.go", `package demo
import "net/http"
type Right struct{}
func (*Right) Serve(http.ResponseWriter, *http.Request) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if got := routeRelationKeys(snapshot); !slices.Equal(got, []string{"Right.Serve " + expectedExternalID("route", "/health")}) {
			t.Fatalf("wrong handler for *Right: %v", got)
		}
		if call, ok := findCallsRelation(snapshot, "Register", "Right.Serve"); !ok || !hasEvidenceKind(call, "go_route_handler_call") {
			t.Fatalf("missing registration -> Right.Serve: %v", callsRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "Register", "Wrong.Serve"); ok {
			t.Fatalf("spurious call to Wrong.Serve: %v", callsRelationKeys(snapshot))
		}
	})

	t.Run("cross_file", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", healthHandler)
	r := gin.New()
	r.GET("/users", listUsers)
	api := r.Group("/api")
	api.POST("/orders", createOrder)
	http.ListenAndServe(":8080", mux)
	r.Run(":8081")
}
`)
		writeFile(t, repo, "handlers.go", `package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func healthHandler(w http.ResponseWriter, r *http.Request) {}
func listUsers(c *gin.Context)                             {}
func createOrder(c *gin.Context)                           {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			handler string
			route   string
		}{
			{"healthHandler", "/health"},
			{"listUsers", "/users"},
			{"createOrder", "/api/orders"},
		} {
			if _, ok := findHandlesRoute(snapshot, tc.handler, tc.route); !ok {
				t.Fatalf("missing HANDLES_ROUTE %s -> %s (routes: %v)", tc.handler, tc.route, routeRelationKeys(snapshot))
			}
			if _, ok := findHandlesRoute(snapshot, "main", tc.route); ok {
				t.Fatalf("HANDLES_ROUTE %s wrongly attributed to main (routes: %v)", tc.route, routeRelationKeys(snapshot))
			}
			call, ok := findCallsRelation(snapshot, "main", tc.handler)
			if !ok {
				t.Fatalf("missing CALLS main -> %s (calls: %v)", tc.handler, callsRelationKeys(snapshot))
			}
			if call.Resolution != "package" {
				t.Fatalf("CALLS main -> %s resolution = %q, want %q: %#v", tc.handler, call.Resolution, "package", call)
			}
			if !hasEvidenceKind(call, "go_route_handler_call") {
				t.Fatalf("CALLS main -> %s missing evidence kind go_route_handler_call: %#v", tc.handler, call)
			}
		}
		if hasAnyRoute(snapshot, "/orders") {
			t.Fatalf("bare /orders route emitted (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("same_file_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func healthHandler(w http.ResponseWriter, r *http.Request) {}
func listUsers(c *gin.Context)                             {}
func createOrder(c *gin.Context)                           {}

func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", healthHandler)
	r := gin.New()
	r.GET("/users", listUsers)
	api := r.Group("/api")
	api.POST("/orders", createOrder)
	http.ListenAndServe(":8080", mux)
	r.Run(":8081")
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, tc := range []struct {
			handler string
			route   string
		}{
			{"healthHandler", "/health"},
			{"listUsers", "/users"},
			{"createOrder", "/api/orders"},
		} {
			if _, ok := findHandlesRoute(snapshot, tc.handler, tc.route); !ok {
				t.Fatalf("missing HANDLES_ROUTE %s -> %s (routes: %v)", tc.handler, tc.route, routeRelationKeys(snapshot))
			}
			call, ok := findCallsRelation(snapshot, "main", tc.handler)
			if !ok {
				t.Fatalf("missing CALLS main -> %s (calls: %v)", tc.handler, callsRelationKeys(snapshot))
			}
			if call.Resolution != "exact" {
				t.Fatalf("same-file CALLS main -> %s resolution = %q, want %q: %#v", tc.handler, call.Resolution, "exact", call)
			}
		}
	})
}

// Criterion (2): a mountable router held in a struct field declared in another
// file of the package yields an unplaced route; ambiguous non-router fields and
// group fields stay omitted.
func TestGoRoutePackageStructFieldRouter(t *testing.T) {
	t.Run("cross_file_mountable_field", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package api

import "github.com/go-chi/chi/v5"

type Server struct {
	Mux *chi.Mux
}
`)
		writeFile(t, repo, "routes.go", `package api

import "net/http"

func (s *Server) routes() {
	s.Mux.Get("/readyz", s.ready)
}

func (s *Server) ready(w http.ResponseWriter, r *http.Request) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		rel, ok := findHandlesRoute(snapshot, "Server.ready", "/readyz")
		if !ok {
			t.Fatalf("missing HANDLES_ROUTE Server.ready -> /readyz (routes: %v)", routeRelationKeys(snapshot))
		}
		if rel.Confidence != 0.66 || rel.Resolution != "pattern" || !slices.Equal(rel.WarningCodes, []string{"ROUTE_PREFIX_UNRESOLVED"}) {
			t.Fatalf("Server.ready -> /readyz not marked unplaced: %#v", rel)
		}
		if _, ok := findCallsRelation(snapshot, "Server.routes", "Server.ready"); !ok {
			t.Fatalf("missing CALLS Server.routes -> Server.ready (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("ambiguous_non_router_field_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "types.go", `package api

import (
	"sync"

	"github.com/go-chi/chi/v5"
)

type T struct {
	Mux sync.Mutex
}

type U struct {
	Mux *chi.Mux
}
`)
		writeFile(t, repo, "routes.go", `package api

import "net/http"

func (u *U) routes() {
	u.Mux.Get("/ambiguous", u.ambiguous)
}

func (u *U) ambiguous(w http.ResponseWriter, r *http.Request) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if routes := routeRelationKeys(snapshot); len(routes) != 0 {
			t.Fatalf("ambiguous struct field emitted routes: %v", routes)
		}
	})

	t.Run("group_field_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "types.go", `package api

import "github.com/gin-gonic/gin"

type G struct {
	Group *gin.RouterGroup
}
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func (g *G) routes() {
	g.Group.GET("/group", g.grouped)
}

func (g *G) grouped(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if routes := routeRelationKeys(snapshot); len(routes) != 0 {
			t.Fatalf("group struct field emitted routes: %v", routes)
		}
	})
}

// Criterion (3): a package-level router variable declared in another file
// resolves registrations, while shadowed, reassigned, or undeclared receivers
// emit no route.
func TestGoRoutePackageVarRouter(t *testing.T) {
	t.Run("cross_file_package_var", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package api

import "github.com/gin-gonic/gin"

var r = gin.New()
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func register() {
	r.GET("/x", h)
}

func h(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "h", "/x"); !ok {
			t.Fatalf("missing HANDLES_ROUTE h -> /x (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "register", "h"); !ok {
			t.Fatalf("missing CALLS register -> h (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("shadowed_by_local_param_or_var_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package api

import "github.com/gin-gonic/gin"

var r = gin.New()

type customClient struct{}

func (c *customClient) GET(path string, handler any) {}
func other() *customClient                           { return &customClient{} }
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func registerParamShadow(r *customClient) {
	r.GET("/param-shadow", h)
}

func registerVarShadow() {
	r := other()
	r.GET("/var-shadow", h)
}

func h(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/param-shadow", "/var-shadow"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("shadowed package router var emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("reassigned_package_var_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package api

import "github.com/gin-gonic/gin"

var r = gin.New()

func wrap(e *gin.Engine) *gin.Engine { return e }
`)
		writeFile(t, repo, "mutate.go", `package api

func init() {
	r = wrap(r)
}
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func register() {
	r.GET("/reassigned", h)
}

func h(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/reassigned") {
			t.Fatalf("reassigned package router var emitted /reassigned (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("undeclared_bare_receiver_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func registerUndeclared() {
	u.GET("/y", h)
}

func h(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/y") {
			t.Fatalf("undeclared bare receiver emitted /y (routes: %v)", routeRelationKeys(snapshot))
		}
	})
}

// Criterion (4): package-level string constants resolve group prefixes across
// files; shadowed params, shadowed non-string local constants, and mutated
// package vars emit no route.
func TestGoRoutePackageStringConstant(t *testing.T) {
	t.Run("cross_file_const", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "paths.go", `package api

const apiV1 = "/api/v1"
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func register(r *gin.Engine) {
	api := r.Group(apiV1)
	api.GET("/items", listItems)
}

func listItems(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "listItems", "/api/v1/items"); !ok {
			t.Fatalf("missing HANDLES_ROUTE listItems -> /api/v1/items (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "register", "listItems"); !ok {
			t.Fatalf("missing CALLS register -> listItems (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("param_and_non_string_const_shadow_controls", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "paths.go", `package api

const apiV1 = "/api/v1"
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func registerShadow(r *gin.Engine, apiV1 string) {
	api := r.Group(apiV1)
	api.GET("/shadow", listItems)
}

func registerConstShadow(r *gin.Engine) {
	const apiV1 = 5
	api := r.Group(apiV1)
	api.GET("/const-shadow", listItems)
}

func listItems(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/api/v1/shadow", "/shadow", "/api/v1/const-shadow", "/const-shadow"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("shadowed const emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("mutated_package_var_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "paths.go", `package api

var apiV1 = "/api/v1"
`)
		writeFile(t, repo, "mutate.go", `package api

func init() {
	apiV1 = "/other"
}
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func register(r *gin.Engine) {
	api := r.Group(apiV1)
	api.GET("/mutated", listItems)
}

func listItems(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/api/v1/mutated", "/other/mutated", "/mutated"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("mutated package var emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})
}

// Criterion (e): a router returned by a factory in another file and mounted by
// the caller composes under the mount prefix; unmounted, wrapped, and same-file
// returned routers emit no route.
func TestGoRoutePackageMountedFactory(t *testing.T) {
	t.Run("middleware_arguments_are_scoped_to_the_factory_call", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ping(http.ResponseWriter, *http.Request) {}
func newSub(mw func(http.Handler) http.Handler) *chi.Mux {
	r := chi.NewRouter()
	r.Use(mw)
	r.Get("/ping", ping)
	return r
}
type api struct{}
func install(r *chi.Mux, mw func(http.Handler) http.Handler) { r.Use(mw) }
func (api) sub(_ int, mw func(http.Handler) http.Handler) *chi.Mux {
	r := chi.NewRouter()
	alias := mw
	install(r, alias)
	r.Get("/ping", ping)
	return r
}
func withMany(mws ...func(http.Handler) http.Handler) *chi.Mux {
	r := chi.NewRouter()
	r.Use(mws...)
	r.Get("/ping", ping)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func strip(next http.Handler) http.Handler { return http.StripPrefix("/v1", next) }
func pass(next http.Handler) http.Handler { return next }
func mount(root *chi.Mux, unknown func(http.Handler) http.Handler) {
	root.Mount("/direct", newSub(strip))
	mw := strip
	sub := newSub(mw)
	root.Mount("/alias", sub)
	root.Mount("/unknown", newSub(unknown))
	root.Mount("/safe", newSub(pass))
	root.Mount("/method", api.sub(api{}, 1, strip))
	root.Mount("/safe-method", api.sub(api{}, 1, pass))
	root.Mount("/many", withMany(pass, strip))
	root.Mount("/safe-many", withMany(pass, pass))
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, path := range []string{"/safe/ping", "/safe-method/ping", "/safe-many/ping"} {
			if _, ok := findHandlesRoute(snapshot, "ping", path); !ok {
				t.Errorf("lost %s with pass-through middleware: %v", path, routeRelationKeys(snapshot))
			}
		}
		for _, path := range []string{"/direct/ping", "/alias/ping", "/unknown/ping", "/method/ping", "/many/ping", "/ping"} {
			if hasAnyRoute(snapshot, path) {
				t.Errorf("guessed %s behind middleware: %v", path, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("middleware_follows_forwarded_factory_instance", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ping(http.ResponseWriter, *http.Request) {}
func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}
`)
		writeFile(t, repo, "routes.go", `package app
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func configure(r *chi.Mux) {
	r.Use(func(next http.Handler) http.Handler { return http.StripPrefix("/v1", next) })
}
func forward(r *chi.Mux) { configure(r) }
func inspect(r *chi.Mux) { _ = r }
type config struct{}
func (config) Configure(r *chi.Mux) { configure(r) }
func register(root *chi.Mux, via interface{ Configure(*chi.Mux) }) {
	a, b, c := newSub(), newSub(), newSub()
	d := newSub()
	configure(a)
	forward(b)
	inspect(c)
	via.Configure(d)
	root.Mount("/direct", a)
	root.Mount("/forwarded", b)
	root.Mount("/clean", c)
	root.Mount("/dynamic", d)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/clean/ping"); !ok {
			t.Fatalf("lost unaffected factory instance: %v", routeRelationKeys(snapshot))
		}
		for _, path := range []string{"/direct/ping", "/forwarded/ping", "/dynamic/ping", "/ping"} {
			if hasAnyRoute(snapshot, path) {
				t.Errorf("guessed %s behind stripping middleware: %v", path, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("cross_file_direct_and_aliased_mount", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}

func ping(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/v1", newSub())
	sub := newSub()
	root.Mount("/v2", sub)
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, route := range []string{"/v1/ping", "/v2/ping"} {
			if _, ok := findHandlesRoute(snapshot, "ping", route); !ok {
				t.Fatalf("missing HANDLES_ROUTE ping -> %s (routes: %v)", route, routeRelationKeys(snapshot))
			}
		}
		if hasAnyRoute(snapshot, "/ping") {
			t.Fatalf("bare /ping emitted (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "newSub", "ping"); !ok {
			t.Fatalf("missing CALLS newSub -> ping (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("cross_file_method_factory_mount", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "todos.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

type todosResource struct{}

func (rs todosResource) Routes() chi.Router {
	r := chi.NewRouter()
	r.Get("/list", listTodos)
	return r
}

func listTodos(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	r := chi.NewRouter()
	r.Mount("/todos", todosResource{}.Routes())
	http.ListenAndServe(":8080", r)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "listTodos", "/todos/list"); !ok {
			t.Fatalf("missing HANDLES_ROUTE listTodos -> /todos/list (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/list") {
			t.Fatalf("bare /list emitted (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "todosResource.Routes", "listTodos"); !ok {
			t.Fatalf("missing CALLS todosResource.Routes -> listTodos (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("unmounted_factory_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func unmounted() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/orphan", orphan)
	return r
}

func orphan(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/orphan") {
			t.Fatalf("unmounted factory emitted /orphan (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("wrapped_mount_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}

func ping(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func wrap(h http.Handler) http.Handler { return h }

func main() {
	root := chi.NewRouter()
	root.Mount("/v3", http.StripPrefix("/v3", newSub()))
	root.Mount("/v4", wrap(newSub()))
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/v3/ping", "/v4/ping", "/ping"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("wrapped mount emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("same_file_factory_mount_control", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "main.go", `package main

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func adminRoutes() chi.Router {
	sub := chi.NewRouter()
	sub.Get("/stats", statsHandler)
	return sub
}

func statsHandler(w http.ResponseWriter, r *http.Request) {}

func main() {
	r := chi.NewRouter()
	r.Mount("/admin", adminRoutes())
	http.ListenAndServe(":8080", r)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/admin/stats", "/stats"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("same-file mounted factory emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
		for _, rel := range snapshot.Relations {
			if rel.Type == "HANDLES_ROUTE" {
				from := lastSegment(rel.FromID)
				if from == "adminRoutes" || from == "statsHandler" {
					t.Fatalf("same-file mounted factory attributed route to %s: %#v", from, rel)
				}
			}
		}
	})
}

// Criterion (5): bare handlers, struct fields, package vars, constants, and
// factories must not leak across packages (different directories or foo vs
// foo_test in the same directory).
func TestGoRoutePackageCrossPackageIsolation(t *testing.T) {
	t.Run("separate_directories", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "pkg1/handlers.go", `package pkg1

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
)

const apiV1 = "/api/v1"

var r = gin.New()

type Server struct {
	Mux *chi.Mux
}

func healthHandler(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	sub := chi.NewRouter()
	sub.Get("/ping", ping)
	return sub
}

func ping(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "pkg2/routes.go", `package pkg2

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
)

func register() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", healthHandler)
	r.GET("/x", healthHandler)
	http.ListenAndServe(":8080", mux)
}

func registerGroup(engine *gin.Engine) {
	api := engine.Group(apiV1)
	api.GET("/items", healthHandler)
}

func (s *Server) routes() {
	s.Mux.Get("/readyz", healthHandler)
}

func mount() {
	root := chi.NewRouter()
	root.Mount("/v1", newSub())
	http.ListenAndServe(":8081", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		byID := snapshotSymbolsByID(snapshot)
		for _, rel := range snapshot.Relations {
			fromFile := byID[rel.FromID].FilePath
			toFile := byID[rel.ToID].FilePath
			if rel.Type == "HANDLES_ROUTE" && strings.HasPrefix(fromFile, "pkg1/") {
				t.Fatalf("pkg1 symbol claimed route from pkg2: %#v (from=%s)", rel, fromFile)
			}
			if rel.Type == "CALLS" && strings.HasPrefix(fromFile, "pkg2/") && strings.HasPrefix(toFile, "pkg1/") {
				t.Fatalf("CALLS crossed from pkg2 to pkg1: %#v (from=%s to=%s)", rel, fromFile, toFile)
			}
		}
		for _, forbidden := range []string{"/x", "/api/v1/items", "/readyz", "/v1/ping"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("cross-package resolution emitted %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("same_directory_external_test_package", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "pkg/a.go", `package foo

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
)

const apiV1 = "/api/v1"

var r = gin.New()

func healthHandler(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	sub := chi.NewRouter()
	sub.Get("/ping", ping)
	return sub
}

func ping(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "pkg/a_test.go", `package foo_test

import (
	"net/http"
	"testing"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
)

func TestRoutes(t *testing.T) {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", healthHandler)
	r.GET("/x", healthHandler)
	root := chi.NewRouter()
	root.Mount("/v1", newSub())
	http.ListenAndServe(":8080", mux)
	http.ListenAndServe(":8081", root)
}

func registerGroup(engine *gin.Engine) {
	api := engine.Group(apiV1)
	api.GET("/items", healthHandler)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		byID := snapshotSymbolsByID(snapshot)
		for _, rel := range snapshot.Relations {
			fromFile := byID[rel.FromID].FilePath
			toFile := byID[rel.ToID].FilePath
			if rel.Type == "HANDLES_ROUTE" && fromFile == "pkg/a.go" {
				t.Fatalf("package foo symbol claimed route from foo_test: %#v", rel)
			}
			if rel.Type == "CALLS" && fromFile == "pkg/a_test.go" && toFile == "pkg/a.go" && hasEvidenceKind(rel, "go_route_handler_call") {
				t.Fatalf("route handler CALLS crossed from foo_test to foo: %#v", rel)
			}
		}
		for _, forbidden := range []string{"/x", "/api/v1/items", "/v1/ping"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("foo_test leaked package foo route %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})
}

// Regression controls for soundness/precision edge cases found during independent review.
func TestGoRoutePackageReviewRegressions(t *testing.T) {
	cases := []struct {
		name      string
		files     map[string]string
		forbidden []string
	}{
		{
			name: "chained_constructor_group_does_not_emit_bare_path",
			files: map[string]string{
				"router.go": `package p
import "github.com/gin-gonic/gin"
var api = gin.New().Group("/api")
`,
				"routes.go": `package p
import "github.com/gin-gonic/gin"
func register() {
	api.GET("/users", listUsers)
	local := gin.New().Group("/local")
	local.GET("/items", listUsers)
}
func listUsers(c *gin.Context) {}
`,
			},
			forbidden: []string{"/users", "/items"},
		},
		{
			name: "pkg_router_escape_mount_and_strip_prefix_group",
			files: map[string]string{
				"router.go": `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/gin-gonic/gin"
)
var mux = http.NewServeMux()
var sub = chi.NewRouter()
var r = gin.New()
var g = r.Group("/api")
`,
				"routes.go": `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/gin-gonic/gin"
)
func h(w http.ResponseWriter, r *http.Request) {}
func gh(c *gin.Context) {}
func register(root *chi.Mux) {
	mux.HandleFunc("/escaped", h)
	http.Handle("/wrap/", wrap(mux))
	sub.Get("/mounted", h)
	root.Mount("/v1", sub)
	http.Handle("/", http.StripPrefix("/x", r))
	g.GET("/grouped", gh)
}
func wrap(h http.Handler) http.Handler { return h }
`,
			},
			forbidden: []string{"/escaped", "/mounted", "/api/grouped", "/grouped"},
		},
		{
			name: "inner_block_shadow_does_not_mask_outer_pkg_var_mutation",
			files: map[string]string{
				"paths.go": `package p
var apiV1 = "/api/v1"
`,
				"mutate.go": `package p
func init() {
	apiV1 = "/mutated"
	if false {
		apiV1 := "shadow"
		_ = apiV1
	}
}
`,
				"routes.go": `package p
import "github.com/gin-gonic/gin"
func register(r *gin.Engine) {
	api := r.Group(apiV1)
	api.GET("/items", listItems)
}
func listItems(c *gin.Context) {}
`,
			},
			forbidden: []string{"/api/v1/items", "/items"},
		},
		{
			name: "tainted_factory_unrelated_mount_and_wrapped_return",
			files: map[string]string{
				"sub.go": `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ping(w http.ResponseWriter, r *http.Request) {}
func secret(w http.ResponseWriter, r *http.Request) {}
func child() *chi.Mux {
	c := chi.NewRouter()
	c.Get("/secret", secret)
	return c
}
func newStripped() *chi.Mux {
	r := chi.NewRouter()
	r.Use(func(next http.Handler) http.Handler { return http.StripPrefix("/inner", next) })
	r.Get("/stripped", ping)
	return r
}
func newUnrelated() *chi.Mux {
	other := chi.NewRouter()
	other.Mount("/other", child())
	r := chi.NewRouter()
	r.Get("/ok", ping)
	return r
}
func newWrapped() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/wrapped", ping)
	return wrapRouter(r)
}
func wrapRouter(h *chi.Mux) *chi.Mux { return h }
`,
				"main.go": `package p
import "github.com/go-chi/chi/v5"
func main() {
	root := chi.NewRouter()
	root.Mount("/v1", newStripped())
	root.Mount("/v2", newUnrelated())
}
`,
			},
			forbidden: []string{"/v1/stripped", "/stripped", "/v2/other/secret", "/other/secret", "/wrapped"},
		},
		{
			name: "factory_param_shadows_package_handler",
			files: map[string]string{
				"sub.go": `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ping(w http.ResponseWriter, r *http.Request) {}
func newSub(ping http.HandlerFunc) *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}
`,
				"main.go": `package p
import "github.com/go-chi/chi/v5"
func main() {
	root := chi.NewRouter()
	root.Mount("/v1", newSub(nil))
}
`,
			},
			forbidden: []string{},
		},
		{
			name: "non_router_interface_param_emits_no_route",
			files: map[string]string{
				"client.go": `package p
type MyClient interface {
	GET(path string, out any) error
}
func cb() {}
func fetch(c MyClient) { c.GET("/remote-endpoint", cb) }
`,
			},
			forbidden: []string{"/remote-endpoint"},
		},
		{
			name: "inner_block_reassignment_invalidates_outer_router",
			files: map[string]string{
				"routes.go": `package p
import "github.com/gin-gonic/gin"
func h(c *gin.Context) {}
func other() *gin.Engine { return gin.New() }
func register() {
	r := gin.New()
	if true {
		r = other()
	}
	r.GET("/after-reassign", h)
}
`,
			},
			forbidden: []string{"/after-reassign"},
		},
		{
			name: "captured_strip_middleware_and_multi_arg_strip_helper",
			files: map[string]string{
				"routes.go": `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func ping(w http.ResponseWriter, r *http.Request) {}
func strip(prefix string, h http.Handler) http.Handler {
	return http.StripPrefix(prefix, h)
}
func register() {
	r := chi.NewRouter()
	mw := func(next http.Handler) http.Handler { return http.StripPrefix("/rewrite", next) }
	r.Use(mw)
	r.Get("/mw-stripped", ping)

	m := http.NewServeMux()
	m.HandleFunc("/helper-stripped", ping)
	http.Handle("/h/", strip("/h", m))
}
`,
			},
			forbidden: []string{"/mw-stripped", "/helper-stripped"},
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			for name, body := range tc.files {
				writeFile(t, repo, name, body)
			}
			snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
			if err != nil {
				t.Fatal(err)
			}
			for _, route := range tc.forbidden {
				if hasAnyRoute(snapshot, route) {
					t.Fatalf("forbidden route %s emitted (all: %v)", route, routeRelationKeys(snapshot))
				}
			}
			if tc.name == "factory_param_shadows_package_handler" {
				if _, ok := findHandlesRoute(snapshot, "ping", "/v1/ping"); ok {
					t.Fatalf("shadowed factory param resolved to package handler ping: %v", routeRelationKeys(snapshot))
				}
			}
		})
	}

	t.Run("concat_const_resolves_cleanly", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "paths.go", `package api

const apiV1 = "/api" + "/v1"
`)
		writeFile(t, repo, "routes.go", `package api

import "github.com/gin-gonic/gin"

func register(r *gin.Engine) {
	g := r.Group(apiV1)
	g.GET("/items", listItems)
}

func listItems(c *gin.Context) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "listItems", "/api/v1/items"); !ok {
			t.Fatalf("missing /api/v1/items from concatenated const (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("external_typed_selector_does_not_match_local_method", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "store.go", `package app

type Store struct{}

func (s *Store) List() {}
`)
		writeFile(t, repo, "routes.go", `package app

import (
	"example.invalid/api"
	"github.com/gin-gonic/gin"
)

func register(r *gin.Engine, h *api.Handlers) {
	r.GET("/items", h.List)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "Store.List", "/items"); ok {
			t.Fatalf("external handler selector matched unrelated local Store.List (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "register", "Store.List"); ok {
			t.Fatalf("external handler selector emitted CALLS to Store.List (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("factory_group_mount_preserves_group_prefix", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func child() *chi.Mux {
	c := chi.NewRouter()
	c.Get("/ping", ping)
	return c
}

func newParent() *chi.Mux {
	r := chi.NewRouter()
	r.Route("/api", func(r chi.Router) {
		r.Mount("/v1", child())
	})
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/outer", newParent())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/outer/api/v1/ping"); !ok {
			t.Fatalf("missing /outer/api/v1/ping (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/outer/v1/ping") {
			t.Fatalf("group prefix dropped: emitted /outer/v1/ping (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("factory_name_shadowed_by_param", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import "github.com/go-chi/chi/v5"

func register(root *chi.Mux, newSub func() *chi.Mux) {
	root.Mount("/v1", newSub())
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/v1/ping") {
			t.Fatalf("param shadowing factory resolved to package factory (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("local_router_mounted_onto_factory_router_keeps_prefixes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func listUsers(w http.ResponseWriter, r *http.Request) {}

func newAPI() *chi.Mux {
	api := chi.NewRouter()
	api.Get("/users", listUsers)
	r := chi.NewRouter()
	r.Mount("/api", api)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/v1", newAPI())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "listUsers", "/v1/api/users"); !ok {
			t.Fatalf("missing /v1/api/users (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/api/users") {
			t.Fatalf("emitted unprefixed /api/users (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("wrapped_return_http_handler_keeps_unplaced_route", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package app

import "net/http"

func health(w http.ResponseWriter, r *http.Request) {}

func NewHandler() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("/healthz", health)
	return otelHandler(mux, "svc")
}

func otelHandler(h http.Handler, name string) http.Handler { return h }
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		rel, ok := findHandlesRoute(snapshot, "health", "/healthz")
		if !ok {
			t.Fatalf("missing unplaced /healthz from wrapped-return http.Handler (routes: %v)", routeRelationKeys(snapshot))
		}
		if !slices.Contains(rel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("expected ROUTE_PREFIX_UNRESOLVED on wrapped-return /healthz, got: %#v", rel)
		}
	})

	t.Run("top_level_var_closure_and_zero_value_servemux", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

func health(c *gin.Context) {}
func ready(w http.ResponseWriter, r *http.Request) {}

var router = func() *gin.Engine {
	r := gin.New()
	r.GET("/health", health)
	return r
}()

func registerZero() {
	var mux http.ServeMux
	mux.HandleFunc("/ready", ready)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "health", "/health"); !ok {
			t.Fatalf("missing /health from top-level var closure (routes: %v)", routeRelationKeys(snapshot))
		}
		rel, ok := findHandlesRoute(snapshot, "ready", "/ready")
		if !ok {
			t.Fatalf("missing /ready from zero-value var mux http.ServeMux (routes: %v)", routeRelationKeys(snapshot))
		}
		if !slices.Contains(rel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("expected ROUTE_PREFIX_UNRESOLVED on unserved zero-value mux /ready, got: %#v", rel)
		}
		if _, ok := findCallsRelation(snapshot, "ready", "health"); ok {
			t.Fatalf("top-level var closure leaked CALLS edge from preceding function ready -> health (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("pkg_var_mutated_in_var_initializer_closure", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import "github.com/gin-gonic/gin"

var prefix = "/old"
var _ = func() bool {
	prefix = dynamicPrefix()
	return true
}()

func dynamicPrefix() string { return "/dyn" }
func h(c *gin.Context) {}

func register(r *gin.Engine) {
	g := r.Group(prefix)
	g.GET("/x", h)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/old/x") {
			t.Fatalf("mutated var in initializer closure emitted stale /old/x (routes: %v)", routeRelationKeys(snapshot))
		}

		// Positive control: without the initializer closure mutation, /old/x is emitted.
		ctrlRepo := t.TempDir()
		writeFile(t, ctrlRepo, "app.go", `package app

import "github.com/gin-gonic/gin"

var prefix = "/old"
func h(c *gin.Context) {}

func register(r *gin.Engine) {
	g := r.Group(prefix)
	g.GET("/x", h)
}
`)
		ctrlSnap, err := BuildProviderSnapshot(t.Context(), ctrlRepo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(ctrlSnap, "h", "/old/x"); !ok {
			t.Fatalf("control missing /old/x (routes: %v)", routeRelationKeys(ctrlSnap))
		}
	})

	t.Run("forward_declared_strip_prefix_hides_later_register", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import "net/http"

func h(w http.ResponseWriter, r *http.Request) {}

func serve() {
	mux := http.NewServeMux()
	register(mux)
	http.Handle("/", http.StripPrefix("/api", mux))
}

func register(m *http.ServeMux) {
	m.HandleFunc("/child", h)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/child") {
			t.Fatalf("forward-declared StripPrefix failed to hide later-declared register (routes: %v)", routeRelationKeys(snapshot))
		}

		// Positive control: without StripPrefix, /child is emitted.
		ctrlRepo := t.TempDir()
		writeFile(t, ctrlRepo, "app.go", `package app

import "net/http"

func h(w http.ResponseWriter, r *http.Request) {}

func serve() {
	mux := http.NewServeMux()
	register(mux)
	http.ListenAndServe(":8080", mux)
}

func register(m *http.ServeMux) {
	m.HandleFunc("/child", h)
}
`)
		ctrlSnap, err := BuildProviderSnapshot(t.Context(), ctrlRepo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(ctrlSnap, "h", "/child"); !ok {
			t.Fatalf("control missing /child (routes: %v)", routeRelationKeys(ctrlSnap))
		}
	})

	t.Run("self_shadowing_group_short_var_decl", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import "github.com/gin-gonic/gin"

func list(c *gin.Context) {}

func register(r *gin.Engine) {
	if true {
		r := r.Group("/api")
		r.GET("/items", list)
	}
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "list", "/api/items"); !ok {
			t.Fatalf("self-shadowing r := r.Group(\"/api\") lost /api/items (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("type_switch_alias_shadows_package_const", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "consts.go", `package app

const path = "/pkg"
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine, value any) {
	switch path := value.(type) {
	case string:
		r.GET(path, h)
	}
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/pkg") {
			t.Fatalf("type switch alias leaked package const /pkg (routes: %v)", routeRelationKeys(snapshot))
		}

		// Positive control: outside the type switch, package const path resolves to /pkg.
		ctrlRepo := t.TempDir()
		writeFile(t, ctrlRepo, "consts.go", `package app

const path = "/pkg"
`)
		writeFile(t, ctrlRepo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine) {
	r.GET(path, h)
}
`)
		ctrlSnap, err := BuildProviderSnapshot(t.Context(), ctrlRepo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(ctrlSnap, "h", "/pkg"); !ok {
			t.Fatalf("control missing /pkg (routes: %v)", routeRelationKeys(ctrlSnap))
		}
	})

	t.Run("multi_const_spec_uses_pre_decl_scope", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "consts.go", `package app

const path = "/outer"
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine) {
	const path, child = "/inner", path
	r.GET(child, h)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "h", "/outer"); !ok {
			t.Fatalf("expected /outer from pre-declaration const spec (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/inner") {
			t.Fatalf("incorrectly resolved child against same-spec path: /inner (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("non_mountable_gin_factory_emits_direct_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func newRouter() *gin.Engine {
	r := gin.New()
	r.GET("/x", h)
	return r
}

func main() {
	newRouter().Run(":8080")
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "h", "/x"); !ok {
			t.Fatalf("missing /x from non-mountable gin factory (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("factory_handler_shadowed_r_reassignment_does_not_taint", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"context"
	"net/http"

	"github.com/go-chi/chi/v5"
)

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/x", func(w http.ResponseWriter, r *http.Request) {
		r = r.WithContext(context.Background())
		_ = r
	})
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/api", newSub())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if !hasAnyRoute(snapshot, "/api/x") {
			t.Fatalf("shadowed handler request param reassignment tainted factory (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("multiple_init_functions_attribute_calls_to_own_decl", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "a.go", `package app

import "net/http"

func handlerA(w http.ResponseWriter, r *http.Request) {}

func init() {
	http.HandleFunc("/a", handlerA)
}
`)
		writeFile(t, repo, "b.go", `package app

import "net/http"

func handlerB(w http.ResponseWriter, r *http.Request) {}

func init() {
	http.HandleFunc("/b", handlerB)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		symbols := snapshotSymbolsByID(snapshot)
		var callA, callB string
		for _, rel := range snapshot.Relations {
			if rel.Type == "CALLS" && hasEvidenceKind(rel, "go_route_handler_call") {
				switch lastSegment(rel.ToID) {
				case "handlerA":
					callA = symbols[rel.FromID].FilePath
				case "handlerB":
					callB = symbols[rel.FromID].FilePath
				}
			}
		}
		if callA != "a.go" || callB != "b.go" {
			t.Fatalf("init CALLS attributed to wrong files: handlerA<-%q handlerB<-%q", callA, callB)
		}
	})

	t.Run("pkg_zero_value_servemux_emits_route", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "mux.go", `package app

import "net/http"

var mux http.ServeMux
var strippedMux http.ServeMux
var nilMux *http.ServeMux
`)
		writeFile(t, repo, "routes.go", `package app

import "net/http"

func health(w http.ResponseWriter, r *http.Request) {}
func hidden(w http.ResponseWriter, r *http.Request) {}
func skipped(w http.ResponseWriter, r *http.Request) {}

func register() {
	mux.HandleFunc("/health", health)
	http.ListenAndServe(":8080", &mux)
	strippedMux.HandleFunc("/hidden", hidden)
	http.Handle("/", http.StripPrefix("/a", &strippedMux))
	nilMux.HandleFunc("/skipped", skipped)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		rel, ok := findHandlesRoute(snapshot, "health", "/health")
		if !ok {
			t.Fatalf("missing /health from package zero-value http.ServeMux (routes: %v)", routeRelationKeys(snapshot))
		}
		if slices.Contains(rel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("served zero-value mux /health should be placed, got: %#v", rel)
		}
		if hasAnyRoute(snapshot, "/hidden") {
			t.Fatalf("StripPrefix on &strippedMux leaked /hidden (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/skipped") {
			t.Fatalf("uninitialized pointer *http.ServeMux emitted /skipped (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("factory_conditional_subrouter_keeps_factory_prefix", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func pprof(w http.ResponseWriter, r *http.Request) {}

func newSub(debug bool) *chi.Mux {
	r := chi.NewRouter()
	if debug {
		d := chi.NewRouter()
		d.Get("/pprof", pprof)
		r.Mount("/debug", d)
	}
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/api", newSub(true))
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "pprof", "/api/debug/pprof"); !ok {
			t.Fatalf("missing /api/debug/pprof from conditional factory subrouter (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/debug/pprof") {
			t.Fatalf("conditional factory subrouter emitted unprefixed /debug/pprof (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("shadowed_method_receiver_does_not_resolve_server_method", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package app

import "net/http"

type Server struct{}

func (s *Server) ready(w http.ResponseWriter, r *http.Request) {}
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

type Other struct{}

func (s *Server) register(r *gin.Engine, other *Other) {
	{
		s := other
		r.GET("/x", s.ready)
	}
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "Server.ready", "/x"); ok {
			t.Fatalf("shadowed receiver s resolved to Server.ready (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "Server.register", "Server.ready"); ok {
			t.Fatalf("shadowed receiver s emitted CALLS to Server.ready (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("http_server_handler_field_marks_mux_placed", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package app

import "net/http"

func health(w http.ResponseWriter, r *http.Request) {}

func start() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", health)
	srv := &http.Server{Handler: mux}
	srv.ListenAndServe()
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		rel, ok := findHandlesRoute(snapshot, "health", "/health")
		if !ok {
			t.Fatalf("missing /health for http.Server{Handler: mux} (routes: %v)", routeRelationKeys(snapshot))
		}
		if slices.Contains(rel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("http.Server{Handler: mux} should be placed, got: %#v", rel)
		}
	})

	t.Run("factory_block_shadow_r_does_not_leak_route", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func okHandler(w http.ResponseWriter, r *http.Request) {}
func debugHandler(w http.ResponseWriter, r *http.Request) {}

func newSub(dbg bool) *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ok", okHandler)
	if dbg {
		r := chi.NewRouter()
		r.Get("/debug", debugHandler)
	}
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/api", newSub(true))
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "okHandler", "/api/ok"); !ok {
			t.Fatalf("missing /api/ok (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/api/debug") {
			t.Fatalf("block-shadowed r := chi.NewRouter() leaked /api/debug (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("factory_independent_secondary_router_keeps_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func okHandler(w http.ResponseWriter, r *http.Request) {}
func metricsHandler(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	admin := chi.NewRouter()
	admin.Get("/metrics", metricsHandler)
	go http.ListenAndServe(":9090", admin)
	r := chi.NewRouter()
	r.Get("/ok", okHandler)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/api", newSub())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "okHandler", "/api/ok"); !ok {
			t.Fatalf("missing /api/ok (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "metricsHandler", "/metrics"); !ok {
			t.Fatalf("missing /metrics from independent secondary router in factory (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("pkg_string_var_mount_prefix_preserves_child_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "consts.go", `package app

var prefix = "/api"
`)
		writeFile(t, repo, "routes.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func main() {
	root := chi.NewRouter()
	child := chi.NewRouter()
	child.Get("/ping", ping)
	root.Mount(prefix, child)
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/api/ping"); !ok {
			t.Fatalf("missing /api/ping from unwritten package string var Mount prefix (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("method_receiver_shadowing_import_alias_resolves_method", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "routes.go", `package app

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

type Server struct{}

func (http *Server) register(r *gin.Engine) {
	r.GET("/x", http.ready)
}

func (http *Server) ready(w http.ResponseWriter, r *http.Request) {}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "Server.ready", "/x"); !ok {
			t.Fatalf("method receiver shadowing import alias lost Server.ready -> /x (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findCallsRelation(snapshot, "Server.register", "Server.ready"); !ok {
			t.Fatalf("missing CALLS Server.register -> Server.ready (calls: %v)", callsRelationKeys(snapshot))
		}
	})

	t.Run("chi_mount_of_cross_file_servemux_factory_does_not_compose_prefix", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "mux.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func pingMux(w http.ResponseWriter, r *http.Request) {}
func pingHandler(w http.ResponseWriter, r *http.Request) {}
func pingChi(w http.ResponseWriter, r *http.Request) {}

func newMux() *http.ServeMux {
	m := http.NewServeMux()
	m.HandleFunc("/ping", pingMux)
	return m
}

func newMuxHandler() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("/ping2", pingHandler)
	return m
}

func newChi() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/chi", pingChi)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/api", newMux())
	root.Mount("/v2", newMuxHandler())
	root.Mount("/ok", newChi())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		for _, forbidden := range []string{"/api/ping", "/v2/ping2"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("Chi mount composed invalid ServeMux prefix %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
		if _, ok := findHandlesRoute(snapshot, "pingChi", "/ok/chi"); !ok {
			t.Fatalf("control missing /ok/chi from cross-file chi factory mount (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("pkg_var_address_taken_in_var_initializer", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "paths.go", `package app

var prefix = "/old"
var prefixPtr = &(prefix)

func init() {
	*prefixPtr = dynamicPrefix()
}

func dynamicPrefix() string { return "/dyn" }
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine) {
	g := r.Group(prefix)
	g.GET("/x", h)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/old/x") {
			t.Fatalf("address-taken package var emitted stale /old/x (routes: %v)", routeRelationKeys(snapshot))
		}

		// Positive control: without taking &prefix, /old/x is emitted.
		ctrlRepo := t.TempDir()
		writeFile(t, ctrlRepo, "paths.go", `package app

var prefix = "/old"
`)
		writeFile(t, ctrlRepo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine) {
	g := r.Group(prefix)
	g.GET("/x", h)
}
`)
		ctrlSnap, err := BuildProviderSnapshot(t.Context(), ctrlRepo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(ctrlSnap, "h", "/old/x"); !ok {
			t.Fatalf("control missing /old/x (routes: %v)", routeRelationKeys(ctrlSnap))
		}
	})

	t.Run("shadowed_constructor_does_not_infer_package_return_type", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

type Server struct{}
type Other struct{}

func ping(w http.ResponseWriter, r *http.Request) {}

func NewServer() *Server { return &Server{} }

func (s *Server) Routes() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}

func (o *Other) Routes() *chi.Mux {
	return chi.NewRouter()
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func mountShadowed(NewServer func() *Other) {
	s := NewServer()
	root := chi.NewRouter()
	root.Mount("/api", s.Routes())
	http.ListenAndServe(":8080", root)
}

func mountReal() {
	s := NewServer()
	root := chi.NewRouter()
	root.Mount("/real", s.Routes())
	http.ListenAndServe(":8081", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/api/ping") {
			t.Fatalf("shadowed constructor leaked Server.Routes -> /api/ping (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/real/ping"); !ok {
			t.Fatalf("control missing /real/ping from unshadowed NewServer() (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("factory_alias_address_taken_is_invalidated", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func replace(r **chi.Mux) { *r = chi.NewRouter() }

func main() {
	sub := newSub()
	replace(&sub)
	root := chi.NewRouter()
	root.Mount("/api", sub)
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/api/ping") {
			t.Fatalf("address-taken factory alias leaked /api/ping (routes: %v)", routeRelationKeys(snapshot))
		}

		// Positive control: without replace(&sub), /api/ping is emitted.
		ctrlRepo := t.TempDir()
		writeFile(t, ctrlRepo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/ping", ping)
	return r
}
`)
		writeFile(t, ctrlRepo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	sub := newSub()
	root := chi.NewRouter()
	root.Mount("/api", sub)
	http.ListenAndServe(":8080", root)
}
`)
		ctrlSnap, err := BuildProviderSnapshot(t.Context(), ctrlRepo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(ctrlSnap, "ping", "/api/ping"); !ok {
			t.Fatalf("control missing /api/ping (routes: %v)", routeRelationKeys(ctrlSnap))
		}
	})

	t.Run("multiline_registration_preserves_full_call_span", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import "net/http"

func handler(w http.ResponseWriter, r *http.Request) {}

func register() {
	http.HandleFunc(
		"/multi",
		handler,
	)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		rel, ok := findCallsRelation(snapshot, "register", "handler")
		if !ok {
			t.Fatalf("missing CALLS register -> handler (calls: %v)", callsRelationKeys(snapshot))
		}
		foundSpan := false
		for _, ev := range rel.Evidence {
			if ev.Kind == "go_route_handler_call" && ev.StartLine == 8 && ev.EndLine >= 11 {
				foundSpan = true
			}
		}
		if !foundSpan {
			t.Fatalf("multiline go_route_handler_call evidence did not span handler line: %#v", rel.Evidence)
		}
	})

	t.Run("local_router_identifier_alias_preserves_state", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import (
	"net/http"

	"github.com/gin-gonic/gin"
	"github.com/go-chi/chi/v5"
)

func handler(c *gin.Context) {}
func chiH(w http.ResponseWriter, r *http.Request) {}

func register() {
	r := gin.New()
	api := r
	api.GET("/x", handler)
}

func registerMountedAndHidden() {
	root := chi.NewRouter()
	sub := chi.NewRouter()
	api := sub
	api.Get("/mounted", chiH)
	root.Mount("/v1", api)

	hsub := chi.NewRouter()
	hapi := hsub
	hapi.Get("/hidden", chiH)
	http.Handle("/", http.StripPrefix("/p", hapi))
}

func newFactoryAlias() *chi.Mux {
	r := chi.NewRouter()
	api := r
	api.Get("/returned", chiH)
	return api
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "handler", "/x"); !ok {
			t.Fatalf("missing /x from local router alias api := r (routes: %v)", routeRelationKeys(snapshot))
		}
		for _, forbidden := range []string{"/mounted", "/hidden", "/returned"} {
			if hasAnyRoute(snapshot, forbidden) {
				t.Fatalf("alias that was mounted/hidden/returned emitted bare %s (routes: %v)", forbidden, routeRelationKeys(snapshot))
			}
		}
	})

	t.Run("separate_init_functions_do_not_share_local_placement", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "a.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func hidden(w http.ResponseWriter, r *http.Request) {}

func init() {
	r := chi.NewRouter()
	r.Get("/hidden", hidden)
	http.Handle("/", http.StripPrefix("/p", r))
}
`)
		writeFile(t, repo, "b.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func okHandler(w http.ResponseWriter, r *http.Request) {}

func init() {
	r := chi.NewRouter()
	r.Get("/ok", okHandler)
	http.ListenAndServe(":8080", r)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/hidden") {
			t.Fatalf("StripPrefix init leaked /hidden (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "okHandler", "/ok"); !ok {
			t.Fatalf("hidden local r in a.go init suppressed /ok in b.go init (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("reassigned_factory_router_drops_stale_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "sub.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func h(w http.ResponseWriter, r *http.Request) {}

func newSub() *chi.Mux {
	r := chi.NewRouter()
	r.Get("/old", h)
	r = chi.NewRouter()
	return r
}
`)
		writeFile(t, repo, "main.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func main() {
	root := chi.NewRouter()
	root.Mount("/prefix", newSub())
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/prefix/old") {
			t.Fatalf("reassigned factory router emitted stale /prefix/old (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("local_const_mount_prefix_preserves_child_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "app.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func main() {
	const prefix = "/api"
	root := chi.NewRouter()
	child := chi.NewRouter()
	child.Get("/ping", ping)
	root.Mount(prefix, child)
	http.ListenAndServe(":8080", root)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/api/ping"); !ok {
			t.Fatalf("local const mount prefix dropped /api/ping (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("mount_prefix_param_shadows_package_const", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "consts.go", `package app

const prefix = "/pkg"
`)
		writeFile(t, repo, "mount.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func ping(w http.ResponseWriter, r *http.Request) {}

func mountDynamic(prefix string) {
	root := chi.NewRouter()
	child := chi.NewRouter()
	child.Get("/ping", ping)
	root.Mount(prefix, child)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/pkg/ping") {
			t.Fatalf("param shadowing const prefix leaked /pkg/ping (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("escaping_servemux_in_init_is_unplaced", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "init.go", `package app

import "net/http"

func hEscaped(w http.ResponseWriter, r *http.Request) {}
func hServed(w http.ResponseWriter, r *http.Request) {}
func registerExternal(m *http.ServeMux) {}

func init() {
	mux := http.NewServeMux()
	mux.HandleFunc("/escaped", hEscaped)
	registerExternal(mux)
}

func init() {
	mux := http.NewServeMux()
	mux.HandleFunc("/served", hServed)
	http.ListenAndServe(":8080", mux)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		escapedRel, ok := findHandlesRoute(snapshot, "hEscaped", "/escaped")
		if !ok {
			t.Fatalf("missing unplaced /escaped from init (routes: %v)", routeRelationKeys(snapshot))
		}
		if !slices.Contains(escapedRel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("expected ROUTE_PREFIX_UNRESOLVED on escaping init mux /escaped, got: %#v", escapedRel)
		}
		servedRel, ok := findHandlesRoute(snapshot, "hServed", "/served")
		if !ok {
			t.Fatalf("missing placed /served from second init (routes: %v)", routeRelationKeys(snapshot))
		}
		if slices.Contains(servedRel.WarningCodes, "ROUTE_PREFIX_UNRESOLVED") {
			t.Fatalf("expected placed /served without ROUTE_PREFIX_UNRESOLVED, got: %#v", servedRel)
		}
	})

	t.Run("named_result_assignment_does_not_taint_package_prefix_var", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "vars.go", `package app

var prefix = "/api"

func dynamic() string { return "/dyn" }

func other() (prefix string) {
	prefix = dynamic()
	return
}
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func ping(c *gin.Context) {}

func main() {
	r := gin.New()
	api := r.Group(prefix)
	api.GET("/ping", ping)
	r.Run(":8080")
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "ping", "/api/ping"); !ok {
			t.Fatalf("named result assignment tainted package prefix var (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("pkg_var_initializer_strip_prefix_hides_pkg_router", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package app

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

const endpoint = "/x"

var r = chi.NewRouter()
var served = http.StripPrefix("/api", r)
var okRouter = chi.NewRouter()
`)
		writeFile(t, repo, "routes.go", `package app

import "net/http"

func hidden(w http.ResponseWriter, req *http.Request) {}
func okHandler(w http.ResponseWriter, req *http.Request) {}

func register() {
	r.Get(endpoint, hidden)
	okRouter.Get("/ok", okHandler)
	_ = served
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if hasAnyRoute(snapshot, "/x") {
			t.Fatalf("StripPrefix var initializer leaked bare /x (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "okHandler", "/ok"); !ok {
			t.Fatalf("control okRouter missing /ok (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("callback_func_type_param_does_not_shadow_package_const", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "consts.go", `package app

const endpoint = "/x"

var prefix = "/api"
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}

func register(r *gin.Engine, cb func(endpoint string)) {
	_ = cb
	r.GET(endpoint, h)
}

func mutateVar(cb func(prefix string)) {
	_ = cb
	prefix = "/mutated"
}

func usePrefix(r *gin.Engine) {
	r.GET(prefix, h)
}

func shadowed(r *gin.Engine, endpoint string) {
	r.GET(endpoint, h)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "h", "/x"); !ok {
			t.Fatalf("callback func type param shadowed package const endpoint (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/api") {
			t.Fatalf("callback func type param hid write to package var prefix (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("named_result_constructor_emits_routes", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package app

import "github.com/gin-gonic/gin"

func h(c *gin.Context) {}
func condH(c *gin.Context) {}
func otherEngine() *gin.Engine { return nil }

func newRouter() (r *gin.Engine) {
	r = gin.New()
	r.GET("/x", h)
	return
}

func condReassign(cond bool) (r *gin.Engine) {
	r = gin.New()
	if cond {
		r = otherEngine()
	}
	r.GET("/stale", condH)
	return
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "h", "/x"); !ok {
			t.Fatalf("named-result constructor lost /x (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/stale") {
			t.Fatalf("conditional reassignment in if block leaked /stale (routes: %v)", routeRelationKeys(snapshot))
		}
	})

	t.Run("pkg_var_initializer_route_registration_emits_route", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package app

import "github.com/gin-gonic/gin"

var r = gin.New()
`)
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func unrelated() {}
func health(c *gin.Context) {}

var _ = r.GET("/health", health)
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "health", "/health"); !ok {
			t.Fatalf("package var initializer route registration lost /health (routes: %v)", routeRelationKeys(snapshot))
		}
		for _, rel := range snapshot.Relations {
			if rel.Type == "CALLS" && hasEvidenceKind(rel, "go_route_handler_call") &&
				lastSegment(rel.FromID) == "unrelated" && lastSegment(rel.ToID) == "health" {
				t.Fatalf("var initializer emitted bogus CALLS edge from unrelated to health: %#v", rel)
			}
		}
	})

	t.Run("unnamed_receiver_method_clears_previous_receiver", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "server.go", `package app

import "github.com/gin-gonic/gin"

type Server struct{}
type Other struct{}

func (s *Server) touch() {}
func (o *Other) health(c *gin.Context) {}

func (*Server) register(r *gin.Engine, s *Other) {
	r.GET("/x", s.health)
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "Other.health", "/x"); !ok {
			t.Fatalf("unnamed receiver method retained stale receiver (routes: %v)", routeRelationKeys(snapshot))
		}
		foundCall := false
		for _, rel := range snapshot.Relations {
			if rel.Type == "CALLS" && hasEvidenceKind(rel, "go_route_handler_call") &&
				strings.HasSuffix(lastSegment(rel.ToID), "health") {
				foundCall = true
				break
			}
		}
		if !foundCall {
			t.Fatalf("expected go_route_handler_call edge to Other.health")
		}
	})

	t.Run("multi_binding_evaluates_rhs_before_install", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "routes.go", `package app

import "github.com/gin-gonic/gin"

func hOld(c *gin.Context) {}
func hNew(c *gin.Context) {}
func hVarOld(c *gin.Context) {}
func hVarNew(c *gin.Context) {}

func register(r *gin.Engine) {
	{
		r, old := r.Group("/v2"), r
		r.GET("/new", hNew)
		old.GET("/old", hOld)
	}
	{
		var r, old = r.Group("/v3"), r
		r.GET("/vnew", hVarNew)
		old.GET("/vold", hVarOld)
	}
}
`)
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
		if err != nil {
			t.Fatal(err)
		}
		if _, ok := findHandlesRoute(snapshot, "hOld", "/old"); !ok {
			t.Fatalf("multi short-var binding lost /old (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/v2/old") {
			t.Fatalf("multi short-var binding polluted old with /v2 (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "hNew", "/v2/new"); !ok {
			t.Fatalf("multi short-var binding lost /v2/new (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "hVarOld", "/vold"); !ok {
			t.Fatalf("multi var_spec binding lost /vold (routes: %v)", routeRelationKeys(snapshot))
		}
		if hasAnyRoute(snapshot, "/v3/vold") {
			t.Fatalf("multi var_spec binding polluted old with /v3 (routes: %v)", routeRelationKeys(snapshot))
		}
		if _, ok := findHandlesRoute(snapshot, "hVarNew", "/v3/vnew"); !ok {
			t.Fatalf("multi var_spec binding lost /v3/vnew (routes: %v)", routeRelationKeys(snapshot))
		}
	})
}
