package sem

import (
	"fmt"
	"sort"
	"strings"
	"testing"
)

// goRouteDetailSet lists a file's named and inline registrations, marking the
// routes whose router is served under a prefix the file does not show.
func goRouteDetailSet(content string) []string {
	detail := goRouteRegistrationsDetailed(content, staticStringConstants(content))
	var out []string
	mark := func(unplaced bool) string {
		if unplaced {
			return " [unplaced]"
		}
		return ""
	}
	for _, reg := range detail.regs {
		out = append(out, reg.Route+" -> "+reg.Handler+mark(reg.Unplaced))
	}
	for _, reg := range detail.inline {
		out = append(out, reg.Route+" (inline)"+mark(reg.Unplaced))
	}
	sort.Strings(out)
	return out
}

func runGoRouteDetailCases(t *testing.T, cases []goRouteAccuracyCase) {
	t.Helper()
	for _, tc := range cases {
		if goWant, ok := goRouteGoEngineWant[tc.name]; ok {
			// A listed difference: the Go engine keeps its own expectation.
			tc.want = goWant
		} else if _, differs := goRouteEngineDifferences[tc.name]; differs {
			t.Fatalf("%s is a listed difference without a Go-engine expectation", tc.name)
		}
		t.Run(tc.name, func(t *testing.T) {
			got := goRouteDetailSet(tc.content)
			want := append([]string(nil), tc.want...)
			sort.Strings(want)
			if strings.Join(got, "\n") != strings.Join(want, "\n") {
				t.Fatalf("routes:\n  got  %q\n  want %q", got, want)
			}
		})
	}
}

// goRouteSnapshotDetailSet runs BuildProviderSnapshot on content (plus optional
// stub declarations for named handlers referenced by content) and formats every
// HANDLES_ROUTE relation using goRouteDetailSet's convention while asserting
// exact confidence, resolution, warning codes, and handler symbol linkage.
func goRouteSnapshotDetailSet(t *testing.T, content, stubs string) []string {
	t.Helper()
	repo := t.TempDir()
	src := content
	if stubs != "" {
		src += "\n" + stubs
	}
	writeFile(t, repo, "routes.go", src)
	return goRouteSnapshotSet(t, repo, false)
}

// Owner checks use the actual symbol ID even if the printed selector
// points to a different declaration. Both views check placement metadata.
func goRouteSnapshotSet(t *testing.T, repo string, byOwner bool) []string {
	t.Helper()
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	var out []string
	for _, relation := range snapshot.Relations {
		if relation.Type != "HANDLES_ROUTE" {
			continue
		}
		if !strings.HasPrefix(relation.ToID, "external:route:") {
			t.Fatalf("unexpected HANDLES_ROUTE target %q: %#v", relation.ToID, relation)
		}
		route := strings.TrimPrefix(relation.ToID, "external:route:")
		if len(relation.Evidence) == 0 {
			t.Fatalf("HANDLES_ROUTE missing evidence: %#v", relation)
		}
		unplaced := false
		for _, code := range relation.WarningCodes {
			if code == "ROUTE_PREFIX_UNRESOLVED" {
				unplaced = true
			}
		}
		if unplaced {
			if len(relation.WarningCodes) != 1 || relation.WarningCodes[0] != "ROUTE_PREFIX_UNRESOLVED" {
				t.Fatalf("unexpected unplaced warning codes for %s: %#v", route, relation)
			}
		} else if len(relation.WarningCodes) != 0 {
			t.Fatalf("unexpected warning codes for placed route %s: %#v", route, relation)
		}
		mark := ""
		if unplaced {
			mark = " [unplaced]"
		}
		ev := relation.Evidence[0]
		switch ev.Kind {
		case "go_router_inline":
			wantConf, wantRes := 0.7, "pattern"
			if unplaced {
				wantConf = 0.5
			}
			if relation.Confidence != wantConf || relation.Resolution != wantRes {
				t.Fatalf("inline route %s metadata: got (%.2f, %q), want (%.2f, %q): %#v",
					route, relation.Confidence, relation.Resolution, wantConf, wantRes, relation)
			}
			if byOwner {
				mark = " " + lastSegment(relation.FromID) + mark
			}
			out = append(out, route+" (inline)"+mark)
		case "go_http_handle_func", "go_http_handler_func", "go_router_method", "go_router_group_method":
			wantConf, wantRes := 0.86, "exact"
			if unplaced {
				wantConf, wantRes = 0.66, "pattern"
			}
			if relation.Confidence != wantConf || relation.Resolution != wantRes {
				t.Fatalf("named route %s metadata: got (%.2f, %q), want (%.2f, %q): %#v",
					route, relation.Confidence, relation.Resolution, wantConf, wantRes, relation)
			}
			_, handler, ok := strings.Cut(ev.Detail, " -> ")
			if !ok || handler == "" {
				t.Fatalf("named route %s missing handler in evidence detail %q: %#v", route, ev.Detail, relation)
			}
			from := lastSegment(relation.FromID)
			if byOwner {
				out = append(out, route+" "+from+mark)
				continue
			}
			if _, method, hasDot := strings.Cut(handler, "."); hasDot {
				if !strings.HasSuffix(from, "."+method) {
					t.Fatalf("named route %s handler symbol %q does not match %q: %#v", route, from, handler, relation)
				}
			} else if from != handler {
				t.Fatalf("named route %s handler symbol %q does not match %q: %#v", route, from, handler, relation)
			}
			out = append(out, route+" -> "+handler+mark)
		default:
			t.Fatalf("unexpected HANDLES_ROUTE evidence kind %q: %#v", ev.Kind, relation)
		}
	}
	sort.Strings(out)
	return out
}

// goRouteEngineDifferences explains each deliberate difference in route
// recovery or handler attribution between the two engines.
var goRouteEngineDifferences = map[string]string{
	"positional router fields":                                                              "Rust connects the stripped router to the matching declaration slot and keeps the adjacent clean field.",
	"unnamed holder calls":                                                                  "An unnamed receiver or blank pointer argument preserves the input router. Rust keeps the clean holder's route.",
	"aliased holder arguments":                                                              "Repeated arguments read the same incoming router. Only the shared field sees a replacement, leaving saved routers and independent inputs intact.",
	"pointer aliases and helper replacements":                                               "Saved pointers keep the old owner. Replacing a field through a pointer affects registrations on the new router alone.",
	"linked and separate router holders":                                                    "Stripping follows a shared router pointer. Replacing a field in a value copy leaves the original router alone.",
	"parenthesized selector":                                                                "Rust recognizes the parsed method even without an adjacent opening parenthesis.",
	"parenthesized selector with unrelated comment":                                         "A comment does not change the registration.",
	"comment before arguments":                                                              "A comment between a method and its arguments preserves the registration.",
	"dereferenced router receivers":                                                         "Rust retains the receiver, handler and placement through an explicit pointer dereference.",
	"closure replaces router fields and holders":                                            "Rust omits replaced fields and keeps other instances and sibling fields.",
	"same-file middleware installation":                                                     "Stripping follows the affected parameter back to the caller.",
	"captured Use methods and local factories":                                              "A method value keeps its receiver and a local factory keeps the returned middleware's effect.",
	"calls through middleware fields":                                                       "A stripping field must suppress a bare route through a closure or local alias.",
	"handler aliases and method receivers":                                                  "Resolve actual handler bindings, with no exact handler edge for a shadowed parameter or imported selector.",
	"stored stripping helpers":                                                              "A helper stored in another field or package variable must still suppress unstripped paths.",
	"captured handler reassignment":                                                         "Only stable handler values have an exact target. The captured variable may have changed before the closure ran.",
	"package variable from an imported chain of a stripping helper":                         "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"package variable from an imported call taking a stripping helper":                      "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"field from an imported call taking a stripping helper":                                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"package variable written after a block-local shadow":                                   "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"package middleware variable written in init and used elsewhere":                        "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"package middleware variable written in a later function":                               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"method expression call forwards its router argument":                                   "kept as on main, placed: main emits the route unplaced; here it is placed like any ServeMux parameter, right under intent (e); the Go engine drops it",
	"literal using an outer local beside a nested parameter of the same name":               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"literal using an outer local before a later local of the same name":                    "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"literal using a stripping package variable stored into a field":                        "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"literal using a stripping package variable of another name stored into a field":        "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"local shadowing a harmless function stored into a field":                               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"method and function sharing a name stored into a field":                                "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"literal capturing a stripping local stored into a field":                               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"field written from a parameter a caller fills with a stripping helper":                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"closure storing an enclosing local into a field":                                       "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"alias chain stored into a field":                                                       "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"local reassigned to a stripping helper before it is stored into a field":               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"local given a stripping helper in a branch before it is stored into a field":           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"var-declared stripping local stored into a field":                                      "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"local stripping closure stored into a field in a later function":                       "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"literal parameter shadowing a mux inside StripPrefix":                                  "kept as on main: a function literal's own parameter is not the outer mux; the Go engine drops the route",
	"stripping field assigned in a function walked after its use":                           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"field assigned a stripping helper after its use":                                       "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"field given a stripping helper in a composite literal":                                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"slice built by append of a stripping helper":                                           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"slice given a stripping helper by index after its use":                                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"cross-file handler registrations":                                                      "Rust resolves package handlers and receiver methods in sibling files. Go keeps the registering symbol.",
	"a ServeMux handed to a same-file stripping helper, and a returned or Group-passed one": "kept as on main: a ServeMux built and returned keeps its unplaced route; the Go engine omits it",
	"review 2b spread slice holding a stripping helper":                                     "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"review 2c stripping closure stored in a field":                                         "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"Route callback middleware stays inside the callback":                                   "kept as on main: the Go engine lets middleware inside a callback suppress the parent and its siblings",
	"Route callback sibling beside a stripping callback is kept":                            "kept as on main: the Go engine lets middleware inside a callback suppress the parent and its siblings",
	"Group callback middleware stays inside the callback":                                   "kept as on main: the Go engine lets middleware inside a callback suppress the parent and its siblings",
	"Group callback sibling beside a stripping callback is kept":                            "kept as on main: the Go engine lets middleware inside a callback suppress the parent and its siblings",
	"closure capturing a closure that captures the middleware":                              "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"closure capture three levels deep":                                                     "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With closure called after the write":                                                   "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With closure called before and after the write":                                        "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With closure never called":                                                             "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With closure passed to another function":                                               "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With middleware written after a deferred registration":                                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"With of two middlewares, the second written later":                                     "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"Group callback Use with a later write":                                                 "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"variadic parameter writing its own name keeps a package variable":                      "kept as on main: the Go engine counts the parameter's write as the package variable's and loses a correct route",
	// Intent (b): a router behind http.StripPrefix through a same-file helper
	// gets no route; the Go engine does not see the helper used as a
	// middleware value.
	"captured variable written in an if branch":                          "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"captured variable written in a loop body":                           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"captured parameter updated by a body-level mixed short declaration": "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"captured parameter updated by plain assignment":                     "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"mixed short declaration updates the same-scope name":                "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"observer registered inside a branch stays with its router":          "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"captured middleware written after registering still suppresses":     "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"c/closure capturing middleware reassigned after Use":                "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"stored closure capturing a stripping middleware":                    "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"middleware argument: method value on a value parameter":             "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"middleware argument: method value on a pointer parameter":           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"middleware argument: method value on a captured receiver":           "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"middleware argument: method value on a package variable":            "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
	"middleware argument: With of a named stripping function":            "(b) A router that sits behind http.StripPrefix, whether inside a Use closure or in a helper in the same file, gets no route with the unstripped path.",
}

// goRouteGoEngineWant pins the Go engine's expected routes for the detail
// runner and for snapshot cases with explicit per-engine controls.
var goRouteGoEngineWant = map[string][]string{
	"cross-file handler registrations": {
		"/catalog (inline) install", "/export (inline) install", "/forward (inline) install",
		"/method (inline) install", "/inline (inline) install",
		"/items (inline) attach", "/image (inline) attach", "/show (inline) attach", "/health health",
		"/status (inline) attach", "/copy (inline) attach", "/received (inline) attach",
		"/tab (inline) archive", "/typed (inline) archive", "/table (inline) archive", "/asserted (inline) archive",
	},
	"positional router fields":                      {"/list -> page [unplaced]", "/search -> page [unplaced]"},
	"unnamed holder calls":                          nil,
	"aliased holder arguments":                      nil,
	"pointer aliases and helper replacements":       nil,
	"linked and separate router holders":            {"/preview -> page [unplaced]"},
	"parenthesized selector":                        nil,
	"parenthesized selector with unrelated comment": nil,
	"comment before arguments":                      nil,
	"dereferenced router receivers":                 {"/plain -> page"},
	"closure replaces router fields and holders": {
		"/copied -> page [unplaced]",
		"/alias -> page [unplaced]", "/holder -> page [unplaced]", "/old -> page [unplaced]",
		"/other -> page [unplaced]", "/sibling -> page [unplaced]", "/stale -> page [unplaced]",
	},
	"same-file middleware installation": {
		"/front -> page [unplaced]", "/back -> page [unplaced]",
		"/members -> page [unplaced]", "/news -> page [unplaced]", "/private -> page [unplaced]", "/public -> page [unplaced]",
	},
	"captured Use methods and local factories": {
		"/updated -> page [unplaced]",
		"/immediate -> page [unplaced]", "/copy -> page [unplaced]",
		"/captured -> page [unplaced]", "/factory -> page [unplaced]", "/open -> page [unplaced]", "/stable -> page [unplaced]",
	},
	"calls through middleware fields": {"/download -> render", "/file -> render [unplaced]", "/index -> render"},
	"handler aliases and method receivers": {
		"/alias Detail [unplaced]", "/deferred load [unplaced]", "/detail Detail [unplaced]",
		"/external Detail [unplaced]", "/lookup Detail", "/private (inline) bind [unplaced]", "/unknown Detail [unplaced]",
	},
	"stored stripping helpers":      {"/direct -> ready [unplaced]", "/field -> ready [unplaced]", "/global -> ready [unplaced]", "/health -> ready [unplaced]"},
	"captured handler reassignment": {"/direct (inline) setup", "/moved (inline) setup", "/stable (inline) setup"},
	"a ServeMux handed to a same-file stripping helper, and a returned or Group-passed one": nil,
}

// goRouteKnownRecallLosses names the cases where the Go engine keeps a route
// the Rust engine loses: a known gap, not intended, tracked by a follow-up.
var goRouteKnownRecallLosses = map[string]string{
	"package middleware variable written after its use in the same function":         "a package variable ever assigned a stripping helper gives no route",
	"package middleware variable from a same-file call result beside stripping code": "a middleware written from a same-file call result in a file that contains stripping code gives no route",
	"StripPrefix called beside an untracked field write":                             "a field written from an untracked value in a file that contains stripping code gives no route",
	"field written from a non-stripping parameter in a file with stripping code":     "a field written from an untracked value in a file that contains stripping code gives no route",
	"field overwritten with a pass-through before use":                               "a field ever assigned a stripping helper gives no route",
	"With closure called before the write":                                           "a route registered in a closure is lost when its middleware variable is later assigned a stripping helper; call order is not analysed",
	"Use closure called before the write":                                            "a route registered in a closure is lost when its middleware variable is later assigned a stripping helper; call order is not analysed",
	"With inside a closure called before the reassignment":                           "a route registered in a closure is lost when its middleware variable is later assigned a stripping helper; call order is not analysed",
}

// runGoRouteSnapshotCases checks each case in both engines. Only listed
// differences and known recall losses may produce different results.
func runGoRouteSnapshotCases(t *testing.T, cases []goRouteAccuracyCase, stubs map[string]string) {
	t.Helper()
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			checkGoRouteEngines(t, tc.name, tc.want, func(t *testing.T) []string {
				return goRouteSnapshotDetailSet(t, tc.content, stubs[tc.name])
			})
		})
	}
}

// Keep the two assertions independently selectable. The rollback check also
// needs the Rust result for the comparison when it runs on its own.
func checkGoRouteEngines(t *testing.T, name string, want []string, snapshot func(*testing.T) []string) {
	t.Helper()
	check := func(t *testing.T, engine string, got, expected []string) {
		t.Helper()
		sorted := append([]string(nil), expected...)
		sort.Strings(sorted)
		if strings.Join(got, "\n") != strings.Join(sorted, "\n") {
			t.Errorf("%s snapshot routes:\n  got  %q\n  want %q", engine, got, sorted)
		}
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	got := snapshot(t)
	t.Run("rust", func(t *testing.T) {
		check(t, "rust", got, want)
	})
	t.Run("go", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
		goGot := snapshot(t)
		if goWant, ok := goRouteGoEngineWant[name]; ok {
			check(t, "go", goGot, goWant)
		}
		_, differs := goRouteEngineDifferences[name]
		_, lost := goRouteKnownRecallLosses[name]
		if same := strings.Join(goGot, "\n") == strings.Join(got, "\n"); same == (differs || lost) {
			t.Errorf("engine parity (intended difference: %v):\n  rust %q\n  go   %q", differs || lost, got, goGot)
		}
	})
}

var goRouteRecallUnplacedCases = []goRouteAccuracyCase{
	{
		name: "struct-field ServeMux with call-expression and named handlers",
		content: `package api
import "net/http"
type Server struct {
	mux  *http.ServeMux
	name string
}
func New() *Server { return &Server{mux: http.NewServeMux()} }
func (s *Server) routes() {
	s.mux.Handle("/", noCache(http.FileServerFS(static)))
	admin := s.gate(http.FileServerFS(static))
	s.mux.Handle("/admin/", admin)
	s.mux.HandleFunc("/login", s.handleLogin)
}
`,
		want: []string{"/ (inline) [unplaced]", "/admin/ (inline) [unplaced]", "/login -> s.handleLogin [unplaced]"},
	},
	{
		name: "exported chi field, field Group and an echo field",
		content: `package httpapi
import (
	"github.com/go-chi/chi/v5"
	"github.com/labstack/echo/v4"
)
type Router struct {
	Mux *chi.Mux
}
type Srv struct{ e *echo.Echo }
func (r *Router) registerHealth() {
	r.Mux.Get("/healthz", func(w http.ResponseWriter, _ *http.Request) {})
	r.Mux.Get("/readyz", readyz)
}
func (s *Srv) routes() {
	v1 := s.e.Group("/v1")
	v1.GET("/users", listUsers)
	s.e.GET("/ping", ping)
}
`,
		want: []string{"/healthz (inline) [unplaced]", "/ping -> ping [unplaced]", "/readyz -> readyz [unplaced]", "/v1/users -> listUsers [unplaced]"},
	},
	{
		name: "field assigned a constructor, aliased into a local",
		content: `package p
func (s *server) init() {
	s.router = mux.NewRouter()
}
func (s *server) routes() {
	r := s.router
	r.HandleFunc("/items", s.items)
}
`,
		want: []string{"/items -> s.items [unplaced]"},
	},
	{
		name: "local ServeMux handed to wrappers: call-expression handlers",
		content: `package server
import "net/http"
func (s *HTTPServer) newHTTPHandler() http.Handler {
	mux := http.NewServeMux()
	mux.Handle("/api/v1/", repoapi.NewHandler(s.repo, s.auth))
	mux.HandleFunc("/debug/login", s.handleDebugLogin)
	registerExtra(mux, s)
	return otelhttp.NewHandler(recoverMiddleware(mux), "srv")
}
func registerExtra(mux *http.ServeMux, s *HTTPServer) {
	mux.HandleFunc("/extra", s.handleExtra)
}
`,
		want: []string{"/api/v1/ (inline) [unplaced]", "/debug/login -> s.handleDebugLogin [unplaced]", "/extra -> s.handleExtra [unplaced]"},
	},
	{
		name: "fiber App and chi Mux parameters with a package const path",
		content: `package p
import (
	"github.com/go-chi/chi/v5"
	"github.com/gofiber/fiber/v3"
)
const PingPath = "/ping"
func RegisterPing(app *fiber.App) {
	_ = app.Get(PingPath, PingHandler)
	api := app.Group("/api")
	api.Get("/v", version)
}
func RegisterChi(m *chi.Mux) { m.Get("/c", cH) }
`,
		want: []string{"/api/v -> version [unplaced]", "/c -> cH [unplaced]", "/ping -> PingHandler [unplaced]"},
	},
	{
		name: "served routers stay placed",
		content: `package main
import "net/http"
func main() {
	mux := http.NewServeMux()
	mux.HandleFunc("/health", health)
	http.ListenAndServe(":1", mux)
}
`,
		want: []string{"/health -> health"},
	},
}

var goRouteRecallOmittedCases = []goRouteAccuracyCase{
	{
		name: "field router wrapped in StripPrefix, mounted, or behind StripPrefix middleware",
		content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type S struct {
	api  *http.ServeMux
	sub  *chi.Mux
	main *chi.Mux
}
func (s *S) routes(top *http.ServeMux, r chi.Router) {
	s.api.HandleFunc("/users", users)
	top.Handle("/api/", http.StripPrefix("/api", s.api))
	s.sub.Get("/items", items)
	r.Mount("/sub", s.sub)
	s.main.Use(func(next http.Handler) http.Handler { return http.StripPrefix("/v", next) })
	s.main.Get("/orders", orders)
}
`,
		// top is a root parameter: its own /api/ pattern is placed.
		want: []string{"/api/ (inline)"},
	},
	{
		name: "fields that may hold a group, or a non-router",
		content: `package p
type S struct {
	g   *gin.RouterGroup
	r   chi.Router
	sub *mux.Router
}
type T struct{ mux sync.Mutex }
type U struct{ mux *http.ServeMux }
func (s *S) a(e *gin.Engine) {
	s.g.GET("/g", gH)
	s.r.Get("/r", rH)
	s.sub = s.root.PathPrefix("/api").Subrouter()
	s.sub.HandleFunc("/sub", subH)
}
func (u *U) b() { u.mux.HandleFunc("/ambiguous", ambiguousH) }
func c() { server.mux.HandleFunc("/pkg", pkgH) }
`,
		want: nil,
	},
	{
		name: "a ServeMux handed to a same-file stripping helper, and a returned or Group-passed one",
		content: `package p
import "net/http"
func strip(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func a() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("/a", aH)
	return otelhttp.NewHandler(strip(m), "a")
}
func b() *http.ServeMux {
	m := http.NewServeMux()
	m.HandleFunc("/b", bH)
	return m
}
`,
		want: []string{"/b -> bH [unplaced]"},
	},
	{
		name: "an unplaced parameter fed a group by a same-file caller",
		content: `package p
func register(app *fiber.App) { app.Get("/x", xH) }
func main() {
	app := fiber.New()
	register(app.Group("/api"))
	app.Listen(":1")
}
`,
		want: nil,
	},
}

var goRouteRecallSnapshotStubs = map[string]string{
	"struct-field ServeMux with call-expression and named handlers":                         "func (s *Server) handleLogin(w http.ResponseWriter, r *http.Request) {}\n",
	"exported chi field, field Group and an echo field":                                     "func readyz() {}\nfunc listUsers() {}\nfunc ping() {}\n",
	"field assigned a constructor, aliased into a local":                                    "func (s *server) items() {}\n",
	"local ServeMux handed to wrappers: call-expression handlers":                           "func (s *HTTPServer) handleDebugLogin() {}\nfunc (s *HTTPServer) handleExtra() {}\n",
	"fiber App and chi Mux parameters with a package const path":                            "func PingHandler() {}\nfunc version() {}\nfunc cH() {}\n",
	"served routers stay placed":                                                            "func health() {}\n",
	"field router wrapped in StripPrefix, mounted, or behind StripPrefix middleware":        "func users() {}\nfunc items() {}\nfunc orders() {}\n",
	"fields that may hold a group, or a non-router":                                         "func gH() {}\nfunc rH() {}\nfunc subH() {}\nfunc ambiguousH() {}\nfunc pkgH() {}\n",
	"a ServeMux handed to a same-file stripping helper, and a returned or Group-passed one": "func aH() {}\nfunc bH() {}\n",
	"an unplaced parameter fed a group by a same-file caller":                               "func xH() {}\n",
}

// A router held in a struct field, a router parameter of a mountable root
// type, and a ServeMux handed to a wrapper are served under a prefix the file
// does not show. Their routes are stated relative to the router and marked
// unplaced instead of being dropped; a router the file shows being rewritten
// or mounted stays omitted, and so does any field that may hold a group.
func TestGoRouteRecallUnplacedRouters(t *testing.T) {
	runGoRouteDetailCases(t, goRouteRecallUnplacedCases)
}

// What must stay omitted after the recall change.
func TestGoRouteRecallKeepsRewrittenAndGroupRoutersOmitted(t *testing.T) {
	runGoRouteDetailCases(t, goRouteRecallOmittedCases)
}

// TestGoRouteRecallSnapshotParity runs every recall case through
// BuildProviderSnapshot so the Go and Rust engines stay aligned.
func TestGoRouteRecallSnapshotParity(t *testing.T) {
	t.Run("unplaced", func(t *testing.T) {
		runGoRouteSnapshotCases(t, goRouteRecallUnplacedCases, goRouteRecallSnapshotStubs)
	})
	t.Run("omitted", func(t *testing.T) {
		runGoRouteSnapshotCases(t, goRouteRecallOmittedCases, goRouteRecallSnapshotStubs)
	})
}

// TestGoRouteTrail3687Parity covers Trail #3687 route parity criteria (a)-(e),
// controls, and preserved existing routes through BuildProviderSnapshot.
func TestGoRouteTrail3687Parity(t *testing.T) {
	runGoRouteSnapshotCases(t, []goRouteAccuracyCase{
		// (a) Path/prefix parameters and locals never resolve through a package const.
		{
			name: "a/shadowed prefix const by parameter",
			content: `package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func reg(r *gin.Engine, prefix string) { r.Group(prefix).GET("/x", xH) }
`,
		},
		{
			name: "a/shadowed prefix const by local",
			content: `package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func reg(r *gin.Engine) {
	prefix := dynamic()
	r.Group(prefix).GET("/x", xH)
}
`,
		},
		{
			name: "a/shadowed path const by parameter",
			content: `package p
import "github.com/gin-gonic/gin"
const path = "/v1"
func xH() {}
func reg(r *gin.Engine, path string) { r.GET(path, xH) }
`,
		},
		{
			name: "a/shadowed path const by local",
			content: `package p
import "github.com/gin-gonic/gin"
const path = "/v1"
func xH() {}
func reg(r *gin.Engine) {
	path := dynamic()
	r.GET(path, xH)
}
`,
		},
		{
			name: "a/control unshadowed prefix const",
			content: `package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func reg(r *gin.Engine) { r.Group(prefix).GET("/x", xH) }
`,
			want: []string{"/v1/x -> xH"},
		},
		{
			name: "a/control unshadowed route path const",
			content: `package p
import "github.com/gin-gonic/gin"
const routePath = "/v1/x"
func xH() {}
func reg(r *gin.Engine) { r.GET(routePath, xH) }
`,
			want: []string{"/v1/x -> xH"},
		},
		// (b) Routers behind http.StripPrefix in Use closures or same-file helpers.
		{
			name: "b/chi Use StripPrefix closure",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func orders(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(func(next http.Handler) http.Handler { return http.StripPrefix("/api", next) })
	r.Get("/orders", orders)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/gorilla mux Use StripPrefix closure",
			content: `package p
import (
	"net/http"
	"github.com/gorilla/mux"
)
func listUsers(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := mux.NewRouter()
	r.Use(func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, req *http.Request) {
			http.StripPrefix("/api", next).ServeHTTP(w, req)
		})
	})
	r.HandleFunc("/users", listUsers)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/control gorilla mux without Use StripPrefix",
			content: `package p
import (
	"net/http"
	"github.com/gorilla/mux"
)
func listUsers(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := mux.NewRouter()
	r.HandleFunc("/users", listUsers)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/users -> listUsers"},
		},
		{
			name: "b/middleware closure held in local",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func orders(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	strip := func(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
	r.Use(strip)
	r.Get("/orders", orders)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/same-file middleware func StripPrefix",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func orders(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(stripAPI)
	r.Get("/orders", orders)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/same-file middleware factory StripPrefix",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func strip(prefix string) func(http.Handler) http.Handler {
	return func(next http.Handler) http.Handler { return http.StripPrefix(prefix, next) }
}
func orders(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(strip("/api"))
	r.Get("/orders", orders)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/same-file helper wrapping served router",
			content: `package p
import "net/http"
func wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
	m := http.NewServeMux()
	m.HandleFunc("/users", users)
	http.ListenAndServe(":1", wrap(m))
}
`,
		},
		{
			name: "b/same-file transitive helper wrapping served router",
			content: `package p
import "net/http"
func inner(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func outer(h http.Handler) http.Handler { return inner(h) }
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
	m := http.NewServeMux()
	m.HandleFunc("/users", users)
	http.ListenAndServe(":1", outer(m))
}
`,
		},
		{
			name: "b/control Use closure not stripping",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func orders(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(func(next http.Handler) http.Handler { return logged(next) })
	r.Get("/orders", orders)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/orders -> orders"},
		},
		{
			name: "b/control helper stripping a different param",
			content: `package p
import "net/http"
func register(m *http.ServeMux, files http.Handler) {
	m.Handle("/static/", http.StripPrefix("/static", files))
	m.HandleFunc("/users", users)
}
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
	m := http.NewServeMux()
	register(m, http.FileServer(http.Dir(".")))
	http.ListenAndServe(":1", m)
}
`,
			want: []string{"/static/ (inline)", "/users -> users"},
		},
		{
			name: "b/promoted and interface-typed stripping method helper",
			content: `package p
import "net/http"
type Base struct{}
func (Base) Wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
type Srv struct{ Base }
type Wrapper interface { Wrap(http.Handler) http.Handler }
func users(w http.ResponseWriter, r *http.Request) {}
func ok(w http.ResponseWriter, r *http.Request) {}
func main() {
	var s Srv
	m1 := http.NewServeMux()
	m1.HandleFunc("/users-embed", users)
	http.ListenAndServe(":1", s.Wrap(m1))

	var w Wrapper = Base{}
	m2 := http.NewServeMux()
	m2.HandleFunc("/users-iface", users)
	http.ListenAndServe(":2", w.Wrap(m2))

	m3 := http.NewServeMux()
	m3.HandleFunc("/ok", ok)
	http.ListenAndServe(":3", m3)
}
`,
			want: []string{"/ok -> ok"},
		},
		// (c) Routers rewritten by a closure.
		{
			name: "c/closure reassigning captured group",
			content: `package p
import "github.com/gin-gonic/gin"
func afterH() {}
func reg(root *gin.Engine) {
	g := root.Group("/a")
	inner := func() { g = root.Group("/b") }
	inner()
	g.GET("/after", afterH)
}
`,
		},
		{
			name: "c/closure mutating middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	use := func() { r.Use(mw) }
	mw = middleware.StripPrefix("/api")
	use()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "c/closure taking address of group",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func reg(e *gin.Engine) {
	g := e.Group("/a")
	later := func() { set(&g, e) }
	g = e.Group("/c")
	g.GET("/x", xH)
	later()
}
`,
		},
		{
			name: "c/control closure using stable group",
			content: `package p
import "github.com/gin-gonic/gin"
func inH() {}
func reg(root *gin.Engine) {
	stable := root.Group("/s")
	func() { stable.GET("/in", inH) }()
}
`,
			want: []string{"/s/in -> inH"},
		},
		{
			name: "c/control inner closure shadowing middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.StripPrefix("/outer")
	use := func() {
		mw := middleware.Recoverer
		r.Use(mw)
	}
	_ = mw
	use()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "c/middleware reassigned after Use keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	r.Use(mw)
	mw = middleware.StripPrefix("/api")
	_ = mw
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "c/middleware alias copied before reassignment keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	alias := mw
	r.Use(alias)
	r.Use(func(next http.Handler) http.Handler { return alias(next) })
	mw = middleware.StripPrefix("/api")
	_ = mw
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "c/middleware reassigned in a loop after Use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	for i := 0; i < 2; i++ {
		r.Use(mw)
		mw = middleware.StripPrefix("/api")
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "c/alias copied in a loop before reassignment",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	for i := 0; i < 2; i++ {
		alias := mw
		r.Use(alias)
		mw = middleware.StripPrefix("/api")
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "c/middleware conditionally reassigned before Use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	if len(r.Routes()) == 0 {
		mw = middleware.StripPrefix("/api")
	}
	r.Use(mw)
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "c/middleware written by a closure before Use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	set := func() { mw = middleware.StripPrefix("/api") }
	set()
	r.Use(mw)
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "c/closure capturing middleware reassigned after Use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := middleware.Recoverer
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	mw = middleware.StripPrefix("/api")
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "a/shadowed prefix const by named result",
			content: `package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func reg(r *gin.Engine) (prefix string) { r.Group(prefix).GET("/x", xH); return }
`,
		},
		{
			name: "a/control named result of another name",
			content: `package p
import "github.com/gin-gonic/gin"
const prefix = "/v1"
func xH() {}
func reg(r *gin.Engine) (n int) { r.Group(prefix).GET("/x", xH); return }
`,
			want: []string{"/v1/x -> xH"},
		},
		{
			name: "mount inside a Route closure of an outer router gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stats(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", stats)
	r.Route("/api", func(api chi.Router) { api.Mount("/admin", admin) })
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount inside a Route closure keeps the closure prefix",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stats(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Route("/api", func(api chi.Router) {
		admin := chi.NewRouter()
		admin.Get("/stats", stats)
		api.Mount("/admin", admin)
	})
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/api/admin/stats -> stats"},
		},
		{
			name: "mounted router field gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type Admin struct{ Mux *chi.Mux }
type Public struct{ Mux *chi.Mux }
func health(w http.ResponseWriter, r *http.Request) {}
func (p *Public) reg() { p.Mux.Get("/health", health) }
func main() {
	root := chi.NewRouter()
	a := &Admin{Mux: chi.NewRouter()}
	root.Mount("/admin", a.Mux)
	http.ListenAndServe(":1", root)
}
`,
		},
		{
			name: "mount inside an if gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stats(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", stats)
	if len(r.Routes()) == 0 {
		r.Mount("/admin", admin)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount inside a loop gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stats(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", stats)
	for i := 0; i < 2; i++ {
		r.Mount("/admin", admin)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "control mount in a plain block keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func stats(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", stats)
	{
		r.Mount("/admin", admin)
	}
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/admin/stats -> stats"},
		},
		{
			name: "ServeMux parameter route is placed at its own pattern",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(mux *http.ServeMux) { mux.HandleFunc("/x", xH) }
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "mounted fiber group gives no route",
			content: `package p
import "github.com/gofiber/fiber/v3"
func xH(c fiber.Ctx) error { return nil }
func main() {
	app := fiber.New()
	sub := fiber.New()
	api := sub.Group("/v")
	api.Get("/x", xH)
	app.Mount("/m", api)
	app.Listen(":1")
}
`,
		},
		{
			name: "control mounted fiber app keeps its route",
			content: `package p
import "github.com/gofiber/fiber/v3"
func xH(c fiber.Ctx) error { return nil }
func main() {
	app := fiber.New()
	sub := fiber.New()
	sub.Get("/x", xH)
	app.Mount("/m", sub)
	app.Listen(":1")
}
`,
			want: []string{"/m/x -> xH"},
		},
		{
			name: "c/middleware declared in the for clause and reassigned in the body",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	for mw, i := middleware.Recoverer, 0; i < 2; i++ {
		r.Use(mw)
		mw = middleware.StripPrefix("/api")
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "b/named stripping helper used through a middleware variable",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func reg(r *chi.Mux) {
	mw := stripAPI
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		// (d) chi router held in a struct field.
		{
			name: "d/chi router in struct field",
			content: `package httpapi
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type Router struct { Mux *chi.Mux }
func readyz(w http.ResponseWriter, r *http.Request) {}
func (r *Router) registerHealth() {
	r.Mux.Get("/healthz", func(w http.ResponseWriter, _ *http.Request) {})
	r.Mux.Get("/readyz", readyz)
}
`,
			want: []string{"/healthz (inline) [unplaced]", "/readyz -> readyz [unplaced]"},
		},
		{
			name: "d/control ambiguous chi field across structs",
			content: `package httpapi
import (
	"sync"
	"github.com/go-chi/chi/v5"
)
type A struct { Mux *chi.Mux }
type B struct { Mux sync.Mutex }
func readyz() {}
func (a *A) reg() { a.Mux.Get("/readyz", readyz) }
`,
		},
		// (e) *fiber.App or *chi.Mux parameter routers.
		{
			name: "e/fiber App and chi Mux parameters",
			content: `package p
import (
	"github.com/go-chi/chi/v5"
	"github.com/gofiber/fiber/v3"
)
const PingPath = "/ping"
func PingHandler() {}
func version() {}
func cH() {}
func RegisterPing(app *fiber.App) {
	app.Get(PingPath, PingHandler)
	app.Group("/api").Get("/v", version)
}
func RegisterChi(m *chi.Mux) { m.Get("/c", cH) }
`,
			want: []string{"/api/v -> version [unplaced]", "/c -> cH [unplaced]", "/ping -> PingHandler [unplaced]"},
		},
		{
			name: "e/control caller passing fiber group",
			content: `package p
import "github.com/gofiber/fiber/v3"
func xH() {}
func register(app *fiber.App) { app.Get("/x", xH) }
func main() {
	app := fiber.New()
	register(app.Group("/api"))
	app.Listen(":1")
}
`,
		},
		// Preserved existing right routes.
		{
			name: "preserved/struct-field ServeMux",
			content: `package api
import "net/http"
type Server struct { mux *http.ServeMux }
func (s *Server) routes() { s.mux.HandleFunc("/login", s.handleLogin) }
func (s *Server) handleLogin(w http.ResponseWriter, r *http.Request) {}
`,
			want: []string{"/login -> s.handleLogin [unplaced]"},
		},
		{
			name: "preserved/local ServeMux with call-expression handler",
			content: `package server
import "net/http"
func newHandler() http.Handler {
	mux := http.NewServeMux()
	mux.Handle("/api/v1/", repoapi.NewHandler(repo))
	return otelhttp.NewHandler(mux, "srv")
}
`,
			want: []string{"/api/v1/ (inline) [unplaced]"},
		},
		{
			name: "preserved/constant path on local fiber.New()",
			content: `package p
import "github.com/gofiber/fiber/v3"
const pingPath = "/ping"
func ping(c fiber.Ctx) error { return nil }
func main() {
	app := fiber.New()
	app.Get(pingPath, ping)
	app.Listen(":3000")
}
`,
			want: []string{"/ping -> ping"},
		},
		{
			name: "pkg var initializer routes",
			content: `package p
import (
	"net/http"
	"github.com/gin-gonic/gin"
)
var _ = func() int {
	http.HandleFunc("/init", h)
	return 0
}()
var app = func() *gin.Engine {
	r := gin.New()
	r.GET("/app", h)
	return r
}()
func h(w http.ResponseWriter, r *http.Request) {}
`,
			want: []string{"/app -> h", "/init -> h"},
		},
	}, nil)
}

// Each row is one rule of the scope, region and assignment walk (the
// contract at the Rust walk's assign): where a name is declared, which
// binding an assignment writes and when, and which region a mount runs in.
func TestGoRouteTrail3687ScopeAndRegion(t *testing.T) {
	runGoRouteSnapshotCases(t, []goRouteAccuracyCase{
		{
			name: "variadic parameter writing its own name keeps a package variable",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
var routePath = "/v"
func f(routePath ...string) { routePath = nil }
func main() {
	r := chi.NewRouter()
	r.Get(routePath, xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/v -> xH"},
		},
		{
			name: "ordinary parameter shadows a constant",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
const path = "/const"
func reg(r *chi.Mux, path string) { r.Get(path, xH) }
`,
		},
		{
			name: "receiver shadows a constant",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
const path = "/const"
type T string
func (path T) reg(r *chi.Mux) { r.Get(path, xH) }
`,
		},
		{
			name: "named result shadows a constant",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
const path = "/const"
func reg(r *chi.Mux) (path string) { r.Get(path, xH); return }
`,
		},
		{
			name: "range binding shadows a constant",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
const path = "/const"
func main() {
	r := chi.NewRouter()
	for _, path := range os.Args {
		r.Get(path, xH)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "type switch binding shadows a constant",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
const path = "/const"
func main() {
	r := chi.NewRouter()
	var v any
	switch path := v.(type) {
	case string:
		r.Get(path, xH)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "short declaration in a block shadows only inside it",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	{
		r := strippedRouter()
		_ = r
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "var declaration in a block shadows only inside it",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	{
		var r = strippedRouter()
		_ = r
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "assignment in a plain block updates the declaring scope",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	{
		r = strippedRouter()
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "assignment in the same region replaces the router",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r = chi.NewRouter()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "right sides are evaluated before any write",
			content: `package p
import (
	"os"
	"github.com/gin-gonic/gin"
)
func xH() {}
func main() {
	r := gin.New()
	var saved *gin.Engine
	r, saved = nil, r
	saved.GET("/x", xH)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "multi-value assignment makes the name unknown",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	var err error
	r, err = build()
	_ = err
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mixed short declaration updates the same-scope name",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	mw := passThrough
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	mw, n := stripAPI, 1
	_ = n
	_ = mw
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "assignment in an if branch is known later in that branch",
			content: `package p
import (
	"os"
	"github.com/gin-gonic/gin"
)
func xH() {}
func main() {
	r := gin.New()
	if len(os.Args) > 1 {
		r = gin.Default()
		r.GET("/debug", xH)
	}
}
`,
			want: []string{"/debug -> xH"},
		},
		{
			name: "assignment in a loop body is known later in that body",
			content: `package p
import (
	"os"
	"github.com/gin-gonic/gin"
)
func xH() {}
func main() {
	r := gin.New()
	for i := 0; i < len(os.Args); i++ {
		r = gin.Default()
		r.GET("/loop", xH)
	}
}
`,
			want: []string{"/loop -> xH"},
		},
		{
			name: "assignment in an if branch makes the router unknown after it",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	if len(os.Args) > 1 {
		r = chi.NewRouter()
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "assignment later in a loop body reaches earlier reads",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	for i := 0; i < len(os.Args); i++ {
		r.Get("/x", xH)
		r = strippedRouter()
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "assignment in a for post statement reaches the body",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	for i := 0; i < len(os.Args); r = strippedRouter() {
		r.Get("/x", xH)
		i++
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "assignment in one switch case is not seen by another",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	switch len(os.Args) {
	case 1:
		r = strippedRouter()
	case 2:
		r.Get("/x", xH)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "router declared in an if init and mounted in the body",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	if sub := chi.NewRouter(); len(os.Args) > 1 {
		sub.Get("/s", xH)
		r.Mount("/sub", sub)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "router declared in a switch init and mounted in a case",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	switch sub := chi.NewRouter(); len(os.Args) {
	case 1:
		sub.Get("/s", xH)
		r.Mount("/sub", sub)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "router declared in a for init and mounted in the body",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	for sub := chi.NewRouter(); ; {
		sub.Get("/s", xH)
		r.Mount("/sub", sub)
		break
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount in an else branch",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", xH)
	if len(os.Args) > 1 {
	} else {
		r.Mount("/admin", admin)
	}
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount in a function literal",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", xH)
	func() { r.Mount("/admin", admin) }()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount in a labelled block keeps its route",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", xH)
L:
	{
		r.Mount("/admin", admin)
		if len(os.Args) > 5 {
			break L
		}
	}
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/admin/stats -> xH"},
		},
		{
			name: "mount in the function body keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	admin := chi.NewRouter()
	admin.Get("/stats", xH)
	r.Mount("/admin", admin)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/admin/stats -> xH"},
		},
		{
			name: "captured variable written in an if branch",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	mw := passThrough
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	if len(os.Args) > 1 {
		mw = stripAPI
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "captured variable written in a loop body",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	mw := passThrough
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	for i := 0; i < len(os.Args); i++ {
		mw = stripAPI
	}
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "captured parameter updated by a body-level mixed short declaration",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func reg(r *chi.Mux, mw func(http.Handler) http.Handler) {
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	mw, n := stripAPI, 1
	_ = n
	r.Get("/x", xH)
}
`,
		},
		{
			name: "captured parameter updated by plain assignment",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func reg(r *chi.Mux, mw func(http.Handler) http.Handler) {
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	mw = stripAPI
	r.Get("/x", xH)
}
`,
		},
		{
			name: "observer registered inside a branch stays with its router",
			content: `package p
import (
	"net/http"
	"os"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	other := chi.NewRouter()
	mw := passThrough
	if len(os.Args) > 1 {
		other.Use(func(next http.Handler) http.Handler { return mw(next) })
	}
	mw = stripAPI
	r.Get("/x", xH)
	other.Get("/o", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "call in an assignment target forwards its router argument",
			content: `package p
import "github.com/gofiber/fiber/v3"
func xH(c fiber.Ctx) error { return nil }
func register(app *fiber.App) int { app.Get("/x", xH); return 0 }
func main() {
	app := fiber.New()
	slots := map[int]int{}
	slots[register(app.Group("/api"))] = 1
	app.Listen(":1")
}
`,
		},
		{
			name: "two-level Group chain gives one route",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func main() {
	r := gin.New()
	r.Group("/a").Group("/b").GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/a/b/x -> xH"},
		},
		{
			name: "three-level Group chain gives one route",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func main() {
	r := gin.New()
	r.Group("/a").Group("/b").Group("/c").GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/a/b/c/x -> xH"},
		},
		{
			name: "chain ending in a Route callback joins both prefixes",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Route("/a", func(r chi.Router) {}).Route("/b", func(r chi.Router) { r.Get("/x", xH) })
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/a/b/x -> xH"},
		},
		{
			name: "route registered before a closure-written router is assigned keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func aH(w http.ResponseWriter, r *http.Request) {}
func bH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Get("/a", aH)
	x := chi.NewRouter()
	func() { x = chi.NewRouter() }()
	r = x
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/a -> aH"},
		},
		{
			name: "router reassigned after registering keeps earlier routes and follows the new value",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func aH(w http.ResponseWriter, r *http.Request) {}
func bH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Get("/a", aH)
	r = chi.NewRouter()
	r.Get("/b", bH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/a -> aH", "/b -> bH"},
		},
		{
			name: "captured middleware written after registering still suppresses",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func aH(w http.ResponseWriter, r *http.Request) {}
func bH(w http.ResponseWriter, r *http.Request) {}
func passThrough(next http.Handler) http.Handler { return next }
func stripAPI(next http.Handler) http.Handler { return http.StripPrefix("/api", next) }
func main() {
	r := chi.NewRouter()
	mw := passThrough
	r.Use(func(next http.Handler) http.Handler { return mw(next) })
	r.Get("/a", aH)
	mw = stripAPI
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "call whose callee is a call reaches a later StripPrefix wrap",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *http.ServeMux) func() { m.HandleFunc("/x", xH); return func() {} }
func main() {
	mux := http.NewServeMux()
	register(mux)()
	http.ListenAndServe(":1", http.StripPrefix("/api", mux))
}
`,
		},
		{
			name: "call whose callee is an index holding a registering call",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *http.ServeMux) int { m.HandleFunc("/x", xH); return 0 }
func main() {
	mux := http.NewServeMux()
	fs := []func(){func() {}}
	fs[register(mux)]()
	http.ListenAndServe(":1", http.StripPrefix("/api", mux))
}
`,
		},
		{
			name: "parenthesised callee reaches a later StripPrefix wrap",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *http.ServeMux) func() { m.HandleFunc("/x", xH); return func() {} }
func main() {
	mux := http.NewServeMux()
	(register(mux))()
	http.ListenAndServe(":1", http.StripPrefix("/api", mux))
}
`,
		},
		{
			name: "control call whose callee is a call on a served mux",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *http.ServeMux) func() { m.HandleFunc("/x", xH); return func() {} }
func main() {
	mux := http.NewServeMux()
	register(mux)()
	http.ListenAndServe(":1", mux)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "plain copy of a constant path is not followed",
			content: `package p
import "github.com/gin-gonic/gin"
const initial = "/a"
func xH() {}
func main() {
	r := gin.New()
	p := initial
	q := p
	r.GET(q, xH)
	r.Run()
}
`,
		},
		{
			name: "router whose address is passed to a wrapping helper gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func wrap(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	r.Get("/x", xH)
	wrap(&r)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "echo field write keeps later routes",
			content: `package p
import "github.com/labstack/echo/v4"
func xH(c echo.Context) error { return nil }
func main() {
	e := echo.New()
	e.HideBanner = true
	e.GET("/x", xH)
	e.Start(":1")
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "gin MaxMultipartMemory write keeps later routes",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func main() {
	r := gin.New()
	r.MaxMultipartMemory = 8 << 20
	r.GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "gin RedirectTrailingSlash write keeps later routes",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func main() {
	r := gin.New()
	r.RedirectTrailingSlash = false
	r.GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "mux NotFoundHandler write keeps later routes",
			content: `package p
import (
	"net/http"
	"github.com/gorilla/mux"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := mux.NewRouter()
	r.NotFoundHandler = http.NotFoundHandler()
	r.HandleFunc("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "inc-dec on a router field keeps later routes",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func main() {
	r := gin.New()
	r.MaxMultipartMemory++
	r.GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "function value alias hides its callers",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *http.ServeMux) { m.HandleFunc("/x", xH) }
func main() {
	mux := http.NewServeMux()
	reg := register
	reg(mux)
	http.ListenAndServe(":1", http.StripPrefix("/api", mux))
}
`,
		},
		{
			name: "pointer-receiver method call on a router keeps its routes",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Get("/x", xH)
	r.NotFound(xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "router stored in a map passed to a call",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func mutate(m map[string]*gin.Engine) {}
func main() {
	r := gin.New()
	m := map[string]*gin.Engine{"a": r}
	mutate(m)
	r.GET("/x", xH)
	r.Run()
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "router whose address is taken before registering gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func wrap(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	wrap(&r)
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "router whose address is taken stays unknown after a visible reassignment",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func wrap(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	wrap(&r)
	r = chi.NewRouter()
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "control router beside an addressed one keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func wrap(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	other := chi.NewRouter()
	wrap(&other)
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "method used as a value hides its callers",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{}
func (s *S) register(m *chi.Mux) { m.Get("/x", xH) }
func use(f func(*chi.Mux)) {}
func main() {
	s := &S{}
	use(s.register)
}
`,
		},
		{
			name: "unrelated parameter named like the function keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
func other(register int) {}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "composite-literal key named like the function keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
type T struct{ register int }
var t = T{register: 1}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "struct field named like the function keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
type T struct{ register int }
func get(t T) int { return t.register }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "function passed as an argument hides its callers",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
func use(f func(*chi.Mux)) {}
func main() { use(register) }
`,
		},
		{
			name: "function stored in a map hides its callers",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
var table = map[string]func(*chi.Mux){"a": register}
`,
		},
		{
			name: "function only ever called keeps its route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
func main() {
	r := chi.NewRouter()
	register(r)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "value ServeMux registered then served by address keeps its route",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	var mux http.ServeMux
	mux.HandleFunc("/x", xH)
	http.ListenAndServe(":80", &mux)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "gin router registered then its address taken keeps its route",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func keep(r **gin.Engine) {}
func main() {
	r := gin.New()
	r.GET("/x", xH)
	keep(&r)
	r.Run()
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "gin router address taken before registering gives no route",
			content: `package p
import "github.com/gin-gonic/gin"
func xH() {}
func keep(r **gin.Engine) {}
func main() {
	r := gin.New()
	keep(&r)
	r.GET("/x", xH)
	r.Run()
}
`,
		},
		{
			name: "chi sub-router address taken before mounting gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func keep(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	sub := chi.NewRouter()
	keep(&sub)
	sub.Get("/s", xH)
	r.Mount("/sub", sub)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "chi sub-router address taken after mounting gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func keep(r **chi.Mux) {}
func main() {
	r := chi.NewRouter()
	sub := chi.NewRouter()
	sub.Get("/s", xH)
	r.Mount("/sub", sub)
	keep(&sub)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "captured struct value with a stripping method suppresses",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func reg(r *chi.Mux, w W) {
	r.Use(func(n http.Handler) http.Handler { return w.Wrap(n) })
	r.Get("/x", xH)
}
`,
		},
		{
			name: "captured pointer with a stripping method suppresses",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func reg(r *chi.Mux, w *W) {
	r.Use(func(n http.Handler) http.Handler { return w.Wrap(n) })
	r.Get("/x", xH)
}
`,
		},
		{
			name: "captured package variable with a stripping method suppresses",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
var pw W
func reg(r *chi.Mux) {
	r.Use(func(n http.Handler) http.Handler { return pw.Wrap(n) })
	r.Get("/x", xH)
}
`,
		},
		{
			name: "local shadow of a stripping helper resolves as the helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	stripAPI := func(n http.Handler) http.Handler { return n }
	r.Use(func(n http.Handler) http.Handler { return stripAPI(n) })
	r.Get("/x", xH)
}
`,
		},
		{
			name: "stored closure capturing a stripping middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	mw := stripAPI
	wrapped := func(n http.Handler) http.Handler { return mw(n) }
	r.Use(wrapped)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "stored closure capturing a non-stripping middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	mw := pass
	wrapped := func(n http.Handler) http.Handler { return mw(n) }
	r.Use(wrapped)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "stored closure reassigned to a non-stripping one",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	wrapped := func(n http.Handler) http.Handler { return stripAPI(n) }
	wrapped = func(n http.Handler) http.Handler { return n }
	r.Use(wrapped)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "router address taken inside an if gives no later route",
			content: `package p
import (
	"os"
	"github.com/gin-gonic/gin"
)
func xH() {}
func keep(r **gin.Engine) {}
func main() {
	r := gin.New()
	if len(os.Args) > 1 {
		keep(&r)
	}
	r.GET("/x", xH)
	r.Run()
}
`,
		},
		{
			name: "router address taken inside a loop body gives no later route",
			content: `package p
import (
	"os"
	"github.com/gin-gonic/gin"
)
func xH() {}
func keep(r **gin.Engine) {}
func main() {
	r := gin.New()
	for i := 0; i < len(os.Args); i++ {
		keep(&r)
	}
	r.GET("/x", xH)
	r.Run()
}
`,
		},
		{
			name: "control captured value with a non-stripping method keeps the route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux, w W) {
	r.Use(func(n http.Handler) http.Handler { return w.Wrap(n) })
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "middleware argument: function literal",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: named function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.Use(stripAPI)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: variable holding a named function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	mw := stripAPI
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: variable holding a function literal",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	mw := func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: method value on a value parameter",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux, w W) {
	r.Use(w.Wrap)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: method value on a pointer parameter",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux, w *W) {
	r.Use(w.Wrap)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: method value on a captured receiver",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux, w W) {
	func() { r.Use(w.Wrap) }()
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: method value on a package variable",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.Use(pw.Wrap)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "middleware argument: method value on a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux, s S) {
	r.Use(s.w.Wrap)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "middleware argument: call returning a middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.Use(mk())
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "middleware argument: conversion of a stripping function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.Use(middleware(stripAPI))
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "middleware argument: With of a named stripping function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type W struct{}
func (W) Wrap(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
type S struct{ w W }
type middleware func(http.Handler) http.Handler
func mk() func(http.Handler) http.Handler { return stripAPI }
var pw W
func reg(r *chi.Mux) {
	r.With(stripAPI).Get("/y", xH)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "With of a non-stripping middleware keeps both routes",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	r.With(pass).Get("/y", xH)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]", "/y -> xH [unplaced]"},
		},
		{
			name: "With middleware written after a deferred registration",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	mw := pass
	register := func() { r.With(mw).Get("/x", xH) }
	mw = stripAPI
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use middleware written after a deferred registration",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	mw := pass
	register := func() { r.Use(mw); r.Get("/x", xH) }
	mw = stripAPI
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With inside a closure called before the reassignment",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	mw := pass
	register := func() { r.With(mw).Get("/x", xH) }
	register()
	mw = stripAPI
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With of two middlewares, the second written later",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	a, b := pass, pass
	register := func() { r.With(a, b).Get("/x", xH) }
	b = stripAPI
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Group callback Use with a later write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	mw := pass
	r.Group(func(r chi.Router) {
		r.Use(func(n http.Handler) http.Handler { return mw(n) })
		r.Get("/x", xH)
	})
	mw = stripAPI
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "mount of a With sub-router gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	sub := chi.NewRouter()
	sub.Get("/s", xH)
	r.Mount("/a", sub.With(pass))
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "control mount of the plain sub-router",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func main() {
	r := chi.NewRouter()
	sub := chi.NewRouter()
	sub.Get("/s", xH)
	r.Mount("/a", sub)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/a/s -> xH"},
		},
		{
			name: "With closure called before the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.With(m).Get("/x", xH) }
	register()
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With closure called after the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.With(m).Get("/x", xH) }
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With closure called before and after the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.With(m).Get("/x", xH) }
	register()
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With closure never called",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.With(m).Get("/x", xH) }
	_ = register
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "With closure passed to another function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func run(f func()) { f() }
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.With(m).Get("/x", xH) }
	run(register)
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use closure called before the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.Use(m); r.Get("/x", xH) }
	register()
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use closure called after the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.Use(m); r.Get("/x", xH) }
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use closure called before and after the write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.Use(m); r.Get("/x", xH) }
	register()
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	register()
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use closure never called",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.Use(m); r.Get("/x", xH) }
	_ = register
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Use closure passed to another function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func run(f func()) { f() }
func main() {
	r := chi.NewRouter()
	m := func(n http.Handler) http.Handler { return n }
	register := func() { r.Use(m); r.Get("/x", xH) }
	run(register)
	m = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "package-level mux forwarded to a helper and served behind StripPrefix",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
var m = http.NewServeMux()
func reg(r *http.ServeMux) { r.HandleFunc("/x", xH) }
func main() {
	reg(m)
	http.ListenAndServe(":1", http.StripPrefix("/api", m))
}
`,
		},
		{
			name: "control package-level mux forwarded to a helper and served plainly",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
var m = http.NewServeMux()
func reg(r *http.ServeMux) { r.HandleFunc("/x", xH) }
func main() {
	reg(m)
	http.ListenAndServe(":1", m)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "Route callback middleware stays inside the callback",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Get("/public", xH)
	r.Route("/api", func(sub chi.Router) {
		sub.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
		sub.Get("/x", xH)
	})
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/public -> xH"},
		},
		{
			name: "Route callback sibling beside a stripping callback is kept",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Route("/api", func(sub chi.Router) {
		sub.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
		sub.Get("/x", xH)
	})
	r.Route("/b", func(sub chi.Router) { sub.Get("/y", xH) })
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/b/y -> xH"},
		},
		{
			name: "Route callback under a stripping parent gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
	r.Route("/api", func(sub chi.Router) {
		sub.Get("/x", xH)
	})
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "Group callback middleware stays inside the callback",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Get("/public", xH)
	r.Group(func(sub chi.Router) {
		sub.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
		sub.Get("/x", xH)
	})
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/public -> xH"},
		},
		{
			name: "Group callback sibling beside a stripping callback is kept",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Group(func(sub chi.Router) {
		sub.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
		sub.Get("/x", xH)
	})
	r.Group(func(sub chi.Router) { sub.Get("/y", xH) })
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/y -> xH"},
		},
		{
			name: "Group callback under a stripping parent gives no route",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	r.Use(func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) })
	r.Group(func(sub chi.Router) {
		sub.Get("/x", xH)
	})
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "closure capturing a closure that captures the middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := func(n http.Handler) http.Handler { return n }
	inner := func(n http.Handler) http.Handler { return mw(n) }
	r.Use(func(n http.Handler) http.Handler { return inner(n) })
	mw = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "closure capture three levels deep",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := func(n http.Handler) http.Handler { return n }
	inner := func(n http.Handler) http.Handler { return mw(n) }
	middle := func(n http.Handler) http.Handler { return inner(n) }
	r.Use(func(n http.Handler) http.Handler { return middle(n) })
	mw = func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
		},
		{
			name: "closure capture three levels deep with a non-stripping write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	mw := func(n http.Handler) http.Handler { return n }
	inner := func(n http.Handler) http.Handler { return mw(n) }
	middle := func(n http.Handler) http.Handler { return inner(n) }
	r.Use(func(n http.Handler) http.Handler { return middle(n) })
	mw = func(n http.Handler) http.Handler { return n }
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "closure capture cycle terminates",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	r := chi.NewRouter()
	var a, b func(http.Handler) http.Handler
	a = func(n http.Handler) http.Handler { return b(n) }
	b = func(n http.Handler) http.Handler { return a(n) }
	r.Use(func(n http.Handler) http.Handler { return a(n) })
	r.Get("/x", xH)
	http.ListenAndServe(":1", r)
}
`,
			want: []string{"/x -> xH"},
		},
		{
			name: "review 2a mux served from a closure inside StripPrefix",
			content: `package p
import "net/http"
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
	api := http.NewServeMux()
	api.HandleFunc("/users", users)
	http.Handle("/api/", http.StripPrefix("/api", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { api.ServeHTTP(w, r) })))
}
`,
			want: []string{"/api/ (inline)"},
		},
		{
			name: "review 2a control mux served from a closure without StripPrefix",
			content: `package p
import "net/http"
func users(w http.ResponseWriter, r *http.Request) {}
func main() {
	api := http.NewServeMux()
	api.HandleFunc("/users", users)
	http.Handle("/api/", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { api.ServeHTTP(w, r) }))
}
`,
			want: []string{"/api/ (inline)", "/users -> users"},
		},
		{
			name: "review 2b spread slice holding a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	mws := []func(http.Handler) http.Handler{stripAPI}
	r.Use(mws...)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "review 2b control spread slice of non-stripping middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func reg(r *chi.Mux) {
	mws := []func(http.Handler) http.Handler{pass}
	r.Use(mws...)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "review 2c stripping closure stored in a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func reg(r *chi.Mux, s *S) {
	s.strip = func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
	r.Use(s.strip)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "review 2c control non-stripping closure stored in a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func reg(r *chi.Mux, s *S) {
	s.strip = func(h http.Handler) http.Handler { return h }
	r.Use(s.strip)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "review 2d package router without constructor mounted here",
			content: `package p
import "github.com/gofiber/fiber/v2"
func users(c *fiber.Ctx) error { return nil }
var api *fiber.App
func main() {
	root := fiber.New()
	root.Mount("/api", api)
	api.Get("/users", users)
	root.Listen(":1")
}
`,
		},
		{
			name: "review 2d control package router without constructor, not mounted",
			content: `package p
import "github.com/gofiber/fiber/v2"
func users(c *fiber.Ctx) error { return nil }
var api *fiber.App
func reg() { api.Get("/users", users) }
`,
			want: []string{"/users -> users [unplaced]"},
		},
		{
			name: "package echo router without constructor stays placed",
			content: `package p
import "github.com/labstack/echo/v4"
func h(c echo.Context) error { return nil }
var pe *echo.Echo
func reg() { pe.GET("/pe", h) }
`,
			want: []string{"/pe -> h"},
		},
		{
			name: "stripping field assigned in a function walked after its use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func reg(r *chi.Mux, s *S) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func set(s *S) { s.strip = func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) } }
`,
		},
		{
			name: "field assigned a stripping helper after its use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() { s.strip = stripAPI }
`,
		},
		{
			name: "field given a stripping helper in a composite literal",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
var conf = S{strip: stripAPI}
func routes(r *chi.Mux, s S) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "field never given a stripping value",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() { s.strip = pass }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "field overwritten with a pass-through before use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	s.strip = stripAPI
	s.strip = pass
	r.Use(s.strip)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "slice built by append of a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes(r *chi.Mux) {
	var mws []func(http.Handler) http.Handler
	mws = append(mws, stripAPI)
	r.Use(mws...)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "slice built by append of a non-stripping middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes(r *chi.Mux) {
	var mws []func(http.Handler) http.Handler
	mws = append(mws, pass)
	r.Use(mws...)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "slice received as a parameter",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes(r *chi.Mux, mws []func(http.Handler) http.Handler) {
	r.Use(mws...)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "slice given a stripping helper by index after its use",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes(r *chi.Mux) {
	mws := make([]func(http.Handler) http.Handler, 1)
	r.Use(mws...)
	mws[0] = stripAPI
	r.Get("/x", xH)
}
`,
		},
		{
			name: "undeclared receiver needs a package declaration",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes() { api.Get("/remote", xH) }
`,
		},
		{
			name: "undeclared receiver behind a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes() {
	api.Use(stripAPI)
	api.Get("/x", xH)
}
`,
		},
		{
			name: "undeclared receiver mounted here",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func routes() {
	root := chi.NewRouter()
	root.Mount("/api", api)
	api.Get("/x", xH)
	http.ListenAndServe(":1", root)
}
`,
		},
		{
			name: "undeclared receiver wrapped by StripPrefix in an earlier function",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func serve() { http.ListenAndServe(":1", http.StripPrefix("/api", api)) }
func routes() { api.HandleFunc("/x", xH) }
`,
		},
		{
			name: "undeclared receiver passed to a stripping helper in an earlier function",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func wrap(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
func serve() { http.ListenAndServe(":1", wrap(api)) }
func routes() { api.HandleFunc("/x", xH) }
`,
		},
		{
			name: "local stripping closure stored into a field in a later function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() {
	strip := func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
	s.strip = strip
}
`,
		},
		{
			name: "local non-stripping closure stored into a field in a later function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() {
	strip := func(h http.Handler) http.Handler { return h }
	s.strip = strip
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "literal parameter shadowing a mux inside StripPrefix",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	m := http.NewServeMux()
	m.HandleFunc("/keep", xH)
	http.Handle("/api/", http.StripPrefix("/api", http.HandlerFunc(func(w http.ResponseWriter, m *http.Request) {})))
	http.ListenAndServe(":1", m)
}
`,
			want: []string{"/api/ (inline)", "/keep -> xH"},
		},
		{
			name: "literal using the outer mux inside StripPrefix",
			content: `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func main() {
	m := http.NewServeMux()
	m.HandleFunc("/keep", xH)
	http.Handle("/api/", http.StripPrefix("/api", http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { m.ServeHTTP(w, r) })))
	http.ListenAndServe(":1", m)
}
`,
			want: []string{"/api/ (inline)"},
		},
		{
			name: "local reassigned to a stripping helper before it is stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func (s *S) init() {
	strip := pass
	strip = stripAPI
	s.strip = strip
}
`,
		},
		{
			name: "local given a stripping helper in a branch before it is stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func (s *S) init() {
	strip := pass
	if s != nil {
		strip = stripAPI
	}
	s.strip = strip
}
`,
		},
		{
			name: "var-declared stripping local stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() {
	var strip = func(h http.Handler) http.Handler { return http.StripPrefix("/api", h) }
	s.strip = strip
}
`,
		},
		{
			name: "forwarded router rewritten by a closure and served behind StripPrefix",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func register(m *chi.Mux) { m.Get("/x", xH) }
func main() {
	r := chi.NewRouter()
	later := func() { register(r) }
	func() { r = chi.NewRouter() }()
	later()
	http.ListenAndServe(":1", http.StripPrefix("/api", r))
}
`,
		},
		{
			name: "field written from a parameter a caller fills with a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
func wire(s *S) { s.set(stripAPI) }
`,
		},
		{
			name: "closure storing an enclosing local into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() {
	strip := func(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
	func() { s.strip = strip }()
}
`,
		},
		{
			name: "alias chain stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init() {
	a := stripAPI
	b := a
	s.strip = b
}
`,
		},
		{
			name: "field written from a parameter in a file without stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "field written only with an imported middleware beside a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init() { s.strip = middleware.Logger }
func other(m *http.ServeMux) http.Handler { return stripAPI(m) }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "field written from a non-stripping parameter in a file with stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
func wire(s *S) { s.set(pass) }
`,
		},
		{
			name: "local shadowing a harmless function stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func (s *S) init() {
	pass := stripAPI
	s.strip = pass
}
`,
		},
		{
			name: "method and function sharing a name stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func pass(n http.Handler) http.Handler { return n }
type T struct{}
func (T) pass(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init(t T) { s.strip = t.pass }
`,
		},
		{
			name: "unshadowed harmless function stored into a field beside stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func (s *S) init() { s.strip = pass }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "StripPrefix only in a comment beside an untracked field write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
// StripPrefix is not used here.
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "StripPrefix only in a string beside an untracked field write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
var note = "StripPrefix"
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "StripPrefix called beside an untracked field write",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func other(m *http.ServeMux) http.Handler { return http.StripPrefix("/b", m) }
func (s *S) set(mw func(http.Handler) http.Handler) { s.strip = mw }
`,
		},
		{
			name: "literal capturing a stripping local stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() {
	mw := middleware.StripPrefix("/api")
	s.strip = func(h http.Handler) http.Handler { return mw(h) }
}
`,
		},
		{
			name: "copy of an escaped router reassigned keeps its route",
			content: `package p
import "github.com/gin-gonic/gin"
func h() {}
func keep(r **gin.Engine) {}
func main() {
	r := gin.New()
	keep(&r)
	s := r
	s = gin.New()
	s.GET("/x", h)
	s.Run()
}
`,
			want: []string{"/x -> h"},
		},
		{
			name: "literal using a stripping package variable stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
var mw = middleware.StripPrefix("/api")
func (s *S) init() { s.strip = func(h http.Handler) http.Handler { return mw(h) } }
`,
		},
		{
			name: "literal using a stripping package variable of another name stored into a field",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
var apiStrip = middleware.StripPrefix("/api")
func (s *S) init() { s.strip = func(h http.Handler) http.Handler { return apiStrip(h) } }
`,
		},
		{
			name: "method with a router parameter called through a package value",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h(w http.ResponseWriter, r *http.Request) {}
type S struct{}
var s S
func (S) reg(m *chi.Mux) { m.Get("/x", h) }
func main() {
	r := chi.NewRouter()
	s.reg(r)
	http.ListenAndServe(":1", http.StripPrefix("/api", r))
}
`,
		},
		{
			name: "method promoted from an embedded struct forwards its router",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func h(w http.ResponseWriter, r *http.Request) {}
type S struct{}
func (S) reg(m *chi.Mux) { m.Get("/x", h) }
type Wrapper struct{ S }
func main() {
	r := chi.NewRouter()
	var w Wrapper
	w.reg(r)
	http.ListenAndServe(":1", http.StripPrefix("/api", r))
}
`,
		},
		{
			name: "closed middleware literal with an inner handler beside stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ mw func(http.Handler) http.Handler }
func (s *S) init() {
	s.mw = func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			n := len(r.URL.Path)
			_ = n
			next.ServeHTTP(w, r)
		})
	}
}
func (s *S) routes(r *chi.Mux) {
	r.Use(s.mw)
	r.Get("/x", xH)
}
func other(m *http.ServeMux) http.Handler { return http.StripPrefix("/b", m) }
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "literal using an outer local beside a nested parameter of the same name",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init() {
	mw := stripAPI
	s.strip = func(n http.Handler) http.Handler {
		_ = func(mw int) {}
		return mw(n)
	}
}
`,
		},
		{
			name: "literal using an outer local before a later local of the same name",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init() {
	mw := stripAPI
	s.strip = func(n http.Handler) http.Handler {
		x := mw(n)
		mw := 1
		_ = mw
		return x
	}
}
`,
		},
		{
			name: "nested literal using its outer literal's parameter beside stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func (s *S) init() {
	s.strip = func(next http.Handler) http.Handler {
		f := func() http.Handler { return next }
		return f()
	}
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "known receiver with its own same-name method keeps another type's route",
			content: `package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
type A struct{}
type B struct{}
func (A) reg(m *http.ServeMux) { m.HandleFunc("/keep", h) }
func (B) reg(x http.Handler) {}
func main() {
	m := http.NewServeMux()
	A{}.reg(m)
	http.ListenAndServe(":1", m)
	other := http.NewServeMux()
	B{}.reg(other)
	http.ListenAndServe(":2", http.StripPrefix("/api", other))
}
`,
			want: []string{"/keep -> h"},
		},
		{
			name: "unknown receiver with a same-name method reaches every method of that name",
			content: `package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
type A struct{}
type B struct{}
func (A) reg(m *http.ServeMux) { m.HandleFunc("/keep", h) }
func (B) reg(x http.Handler) {}
func main() {
	m := http.NewServeMux()
	A{}.reg(m)
	http.ListenAndServe(":1", m)
	other := http.NewServeMux()
	x.reg(other)
	http.ListenAndServe(":2", http.StripPrefix("/api", other))
}
`,
		},
		{
			name: "package variable initialised with a stripping helper used as middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
var mw = stripAPI
`,
		},
		{
			name: "package variable initialised with a harmless function used as middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
func pass(n http.Handler) http.Handler { return n }
var mw = pass
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "package variable initialised with an imported middleware used as middleware",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
var mw = middleware.Logger
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "method expression call forwards its router argument",
			content: `package p
import "net/http"
func h(w http.ResponseWriter, r *http.Request) {}
type S struct{}
func (S) reg(m *http.ServeMux) { m.HandleFunc("/x", h) }
func main() {
	mux := http.NewServeMux()
	S.reg(S{}, mux)
	http.ListenAndServe(":1", mux)
}
`,
			want: []string{"/x -> h"},
		},
		{
			name: "package middleware variable written after its use in the same function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = pass
func reg(r *chi.Mux) {
	r.Use(mw)
	mw = stripAPI
	r.Get("/x", xH)
}
`,
		},
		{
			name: "package middleware variable written in init and used elsewhere",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = pass
func init() { mw = stripAPI }
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "package middleware variable written in a later function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = pass
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
func later() { mw = stripAPI }
`,
		},
		{
			name: "local shadowing a package middleware variable elsewhere",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = pass
func other() {
	mw := stripAPI
	_ = mw
}
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "package middleware variable from an imported middleware call",
			content: `package p
import (
	"net/http"
	"time"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = middleware.Timeout(5 * time.Second)
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "field from an imported middleware call beside stripping code",
			content: `package p
import (
	"net/http"
	"time"
	"github.com/go-chi/chi/v5"
	"github.com/go-chi/chi/v5/middleware"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) init() { s.strip = middleware.Timeout(5 * time.Second) }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "package middleware variable from a same-file call result beside stripping code",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
func newMW() func(http.Handler) http.Handler { return pass }
var mw = newMW()
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "package variable from an imported chain of a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = chi.Chain(stripAPI).Handler
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "package variable from an imported call taking a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = chi.Chain(stripAPI)
func reg(r *chi.Mux) {
	r.Use(mw...)
	r.Get("/x", xH)
}
`,
		},
		{
			name: "field from an imported call taking a stripping helper",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
type S struct{ strip func(http.Handler) http.Handler }
func (s *S) routes(r *chi.Mux) {
	r.Use(s.strip)
	r.Get("/x", xH)
}
func (s *S) init() { s.strip = chi.Chain(stripAPI).Handler }
`,
		},
		{
			name: "package variable from an imported call taking a harmless function",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = chi.Chain(pass)
func reg(r *chi.Mux) {
	r.Use(mw...)
	r.Get("/x", xH)
}
`,
			want: []string{"/x -> xH [unplaced]"},
		},
		{
			name: "package variable written after a block-local shadow",
			content: `package p
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func xH(w http.ResponseWriter, r *http.Request) {}
func stripAPI(n http.Handler) http.Handler { return http.StripPrefix("/api", n) }
func pass(n http.Handler) http.Handler { return n }
var mw = pass
func init() {
	{
		mw := pass
		_ = mw
	}
	mw = stripAPI
}
func reg(r *chi.Mux) {
	r.Use(mw)
	r.Get("/x", xH)
}
`,
		},
	}, nil)
}

// Each middleware is exercised on a served router and a parameter. The
// unrelated prefix helper must not change either registration's placement.
func TestGoRouteMiddlewareArguments(t *testing.T) {
	const clock = `clock "time"`
	const source = `package site
import (
	"net/http"
	%s
	"github.com/go-chi/chi/v5"
	"example.test/policy"
)
func metrics(http.ResponseWriter, *http.Request) {}
func subtree(h http.Handler) http.Handler { return http.StripPrefix("/assets", h) }
type Site struct { filter func(http.Handler) http.Handler }
%s
func install(app *Site, incoming *chi.Mux) {
	local := chi.NewRouter()
	local.Use(%s)
	local.Get("/live", metrics)
	http.ListenAndServe(":9000", local)
	incoming.Use(%s)
	incoming.Get("/stats", metrics)
}
`
	var cases []goRouteAccuracyCase
	for _, tc := range []struct{ name, imports, setup, use string }{
		{"options", "", `var guard = policy.New(policy.Options{Audit:true, Attempts:3})`, "guard"},
		{"constant", clock, `const wait = 2 * clock.Minute
var guard = policy.Limit(wait)`, "guard"},
		{"anonymous config", clock, `var limits struct{ Interval clock.Duration }
var guard = policy.Limit(limits.Interval)`, "guard"},
		{"named config", clock, `type Limits struct{ Count int }
func (a *Site) setup(l Limits) { a.filter = policy.Cap(l.Count, clock.Second) }`, "app.filter"},
		{"parameter", clock, `func (a *Site) setup(d clock.Duration) { a.filter = policy.Limit(d) }`, "app.filter"},
		{"local", clock, `func (a *Site) setup() { delay := clock.Millisecond; a.filter = policy.Limit(delay) }`, "app.filter"},
		{"token", "", `var key *policy.Key
var guard = policy.Verify(key)`, "guard"},
	} {
		cases = append(cases, goRouteAccuracyCase{
			name:    tc.name,
			content: fmt.Sprintf(source, tc.imports, tc.setup, tc.use, tc.use),
			want:    []string{"/live -> metrics", "/stats -> metrics [unplaced]"},
		})
	}
	runGoRouteSnapshotCases(t, cases, nil)
}

// The same field name on another receiver is a pass-through. The Go
// fallback also reports the two unstripped paths through the first field.
func TestGoRouteMiddlewareFieldCalls(t *testing.T) {
	const source = `package public
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type Files struct { adapt func(http.Handler) http.Handler }
type Index struct { adapt func(http.Handler) http.Handler }
func render(http.ResponseWriter, *http.Request) {}
func assets(h http.Handler) http.Handler { return http.StripPrefix("/static", h) }
func keep(h http.Handler) http.Handler { return h }
func config(f *Files, i *Index) { f.adapt = assets; i.adapt = keep }
func bind(r *chi.Mux, f *Files, i *Index) {
	r.Use(func(next http.Handler) http.Handler { return f.adapt(next) })
	r.Get("/file", render)
	local := chi.NewRouter()
	local.Use(func(next http.Handler) http.Handler {
		first := f.adapt
		var apply = first
		return apply(next)
	})
	local.Get("/download", render)
	http.ListenAndServe(":8080", local)
	open := chi.NewRouter()
	open.Use(func(next http.Handler) http.Handler { apply := i.adapt; return apply(next) })
	open.Get("/index", render)
	http.ListenAndServe(":8081", open)
}
`
	runGoRouteSnapshotCases(t, []goRouteAccuracyCase{{
		name:    "calls through middleware fields",
		content: source,
		want:    []string{"/index -> render"},
	}}, nil)
}

// Check the actual symbol, not only the selector printed in the evidence.
// A bare method name is ambiguous, and an imported selector or a parameter
// cannot be resolved to a same-named function in this file.
func TestGoRouteHandlerBindings(t *testing.T) {
	const source = `package api
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/gofiber/fiber/v2"
	"example.test/views"
)
type Public struct { Mux *chi.Mux }
type Private struct{}
func (*Public) Show(http.ResponseWriter, *http.Request) {}
func (*Private) Show(http.ResponseWriter, *http.Request) {}
func Detail(http.ResponseWriter, *http.Request) {}
func list(http.ResponseWriter, *http.Request) {}
func bind(p *Public, q *Private, r *chi.Mux, Detail http.HandlerFunc) {
	p.Mux.Get("/private", q.Show)
	r.Get("/unknown", Detail)
	r.Get("/external", views.Detail)
}
func routes(r *chi.Mux) {
	{ Detail := list; r.Get("/alias", Detail) }
	r.Get("/detail", Detail)
}
func load(c *fiber.Ctx) error { return nil }
func create(app *fiber.App, load fiber.Handler) { app.Post("/deferred", load) }
type Index struct{}
func (*Index) Get(string, http.HandlerFunc) {}
func lookup(idx *Index) { idx.Get("/lookup", Detail) }
`
	checkGoRouteOwners(t, "handler aliases and method receivers", source, "", []string{
		"/alias list [unplaced]", "/detail Detail [unplaced]", "/private Private.Show [unplaced]",
		"/unknown (inline) bind [unplaced]", "/external (inline) bind [unplaced]", "/deferred (inline) create [unplaced]",
	})
}

func checkGoRouteOwners(t *testing.T, name, source, peer string, want []string) {
	t.Helper()
	repo := t.TempDir()
	writeFile(t, repo, "site.go", source)
	if peer != "" {
		writeFile(t, repo, "catalog.go", peer)
	}
	checkGoRouteEngines(t, name, want, func(t *testing.T) []string {
		return goRouteSnapshotSet(t, repo, true)
	})
}

func TestGoRouteCrossFileHandlers(t *testing.T) {
	t.Run("receiver in sibling file", func(t *testing.T) {
		repo := t.TempDir()
		writeFile(t, repo, "router.go", `package p
import "github.com/go-chi/chi/v5"
var api = chi.NewRouter()
`)
		writeFile(t, repo, "routes.go", `package p
import "net/http"
func xH(w http.ResponseWriter, r *http.Request) {}
func routes() { api.Get("/remote", xH) }
`)
		t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
		if got := goRouteSnapshotSet(t, repo, false); strings.Join(got, "\n") != "/remote -> xH" {
			t.Fatalf("sibling router registration = %q, want /remote -> xH", got)
		}
	})

	const peer = `package site
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type Routes struct { *chi.Mux }
type Store struct{}
func (*Store) Show(http.ResponseWriter, *http.Request) {}
func catalog(http.ResponseWriter, *http.Request) {}
`
	const source = `package site
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"example.test/views"
)
func install(dynamic string, forward http.HandlerFunc) {
	mux := chi.NewRouter()
	mux.Get("/catalog", catalog)
	mux.Get("/export", views.Download)
	mux.Get("/forward", forward)
	h := views.New()
	mux.Get("/method", h.Index)
	mux.Get("/inline", func(w http.ResponseWriter, req *http.Request) { catalog(w, req) })
	mux.Get(dynamic, views.Download)
	http.ListenAndServe(":9001", mux)
}
func health(http.ResponseWriter, *http.Request) {}
func attach(routes *Routes, store *Store, dynamic string, incoming <-chan http.HandlerFunc) {
	routes.Get("/items", catalog)
	routes.Get("/image", views.Download)
	routes.Get("/show", store.Show)
	routes.Get("/health", health)
	routes.Get(dynamic, catalog)
	handler := health
	ptr := &handler
	http.HandleFunc("/status", *ptr)
	routes.Get("/copy", (*ptr))
	http.HandleFunc("/received", <-incoming)
}
type Current struct{}
type Saved struct{}
func (Current) Open(http.ResponseWriter, *http.Request) {}
func (Saved) Open(http.ResponseWriter, *http.Request) {}
func display[T, K any](http.ResponseWriter, *http.Request) {}
func archive(routes *Routes, tab Current, table []http.HandlerFunc, value any) {
    routes.Get("/tab", tab.Open)
    routes.Get("/typed", display[int, string])
    routes.Get("/table", table[0])
    routes.Get("/asserted", value.(http.HandlerFunc))
}
`
	checkGoRouteOwners(t, "cross-file handler registrations", source, peer, []string{
		"/catalog catalog", "/export (inline) install", "/forward (inline) install",
		"/method (inline) install", "/inline (inline) install",
		"/items catalog", "/image (inline) attach", "/show Store.Show", "/health health",
		"/status (inline) attach", "/copy (inline) attach", "/received (inline) attach",
		"/tab (inline) archive", "/typed (inline) archive", "/table (inline) archive", "/asserted (inline) archive",
	})
}

func TestGoRouteCapturedHandler(t *testing.T) {
	const source = `package dashboard
import "github.com/gin-gonic/gin"
func before(*gin.Context) {}
func after(*gin.Context) {}
func setup() {
	engine := gin.New()
	target := before
	bind := func() { engine.GET("/moved", target) }
	target = after
	bind()
	current := after
	stable := func() { engine.GET("/stable", current) }
	stable()
	engine.GET("/direct", target)
}
`
	checkGoRouteOwners(t, "captured handler reassignment", source, "", []string{
		"/moved (inline) setup", "/stable after", "/direct after",
	})
}

func TestGoRouteStoredMiddleware(t *testing.T) {
	const source = `package site
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
type Filter struct { strip func(http.Handler) http.Handler }
type Rules struct { auth func(http.Handler) http.Handler }
var filter Filter
func trim(next http.Handler) http.Handler { return http.StripPrefix("/internal", next) }
func layer(next http.Handler) http.Handler { alias := filter.strip; return alias(next) }
func init() { filter.strip = trim }
var global = layer
func ready(http.ResponseWriter, *http.Request) {}
func install(conf *Rules, a, b, c, d *chi.Mux) {
	conf.auth = layer
	a.Use(conf.auth)
	a.Get("/field", ready)
	b.Use(global)
	b.Get("/global", ready)
	c.Use(layer)
	c.Get("/direct", ready)
	d.Get("/health", ready)
}
`
	runGoRouteSnapshotCases(t, []goRouteAccuracyCase{{
		name:    "stored stripping helpers",
		content: source,
		want:    []string{"/health -> ready [unplaced]"},
	}}, nil)
}

// Adjacent mux arguments distinguish a receiver offset from a missing handler.
func TestGoRouteMethodArguments(t *testing.T) {
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	const source = `package pages
import "net/http"
func page(http.ResponseWriter, *http.Request) {}

type Endpoints struct{}

func (*Endpoints) mount(version int, open, inner *http.ServeMux, audit bool) {
	open.HandleFunc("/info", page)
	inner.HandleFunc("/settings", page)
}

func register() {
	open := http.NewServeMux()
	private := http.NewServeMux()
	%s
	http.ListenAndServe(":8090", open)
	http.ListenAndServe(":8091", http.StripPrefix("/admin", private))
}
`
	for _, tc := range []struct{ name, call string }{
		{"pointer method expression with adjacent mux arguments", "(*Endpoints).mount(&Endpoints{}, 2, open, private, true)"},
		{"stored method expression", "f := (*Endpoints).mount; f(&Endpoints{}, 2, open, private, true)"},
		{"bound method value", "f := (&Endpoints{}).mount; f(2, open, private, true)"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got := goRouteSnapshotDetailSet(t, fmt.Sprintf(source, tc.call), "")
			if len(got) != 1 || got[0] != "/info -> page" {
				t.Fatalf("got %q, want only /info -> page on the served mux", got)
			}
		})
	}
}

// Keep the call-only files isolated. A second call must not be needed to
// recognize a parenthesized method or a comment before the argument list.
func TestGoRouteParsedRegistrations(t *testing.T) {
	const base = `package pages
import (
	"net/http"
	"github.com/go-chi/chi/v5"
)
func page(http.ResponseWriter, *http.Request) {}
`
	const parens = base + `func mount(r *chi.Mux) { (r.Get)("/info", page) }`
	const comment = base + `func mount(r *chi.Mux) { r.Get /* public */ ("/info", page) }`
	const hint = "\n// Example: Get(\n"
	info := []string{"/info -> page [unplaced]"}
	const middleware = base + `
func trim(h http.Handler) http.Handler { return http.StripPrefix("/pages", h) }
func keep(h http.Handler) http.Handler { return h }
`
	runGoRouteSnapshotCases(t, []goRouteAccuracyCase{
		{name: "parenthesized selector", content: parens, want: info},
		{name: "parenthesized selector with unrelated comment", content: parens + hint, want: info},
		{name: "comment before arguments", content: comment, want: info},
		{name: "comment before arguments with unrelated comment", content: comment + hint, want: info},
		{
			name: "positional router fields",
			content: middleware + `
type PageSet struct {
	Start, End int
	Search, List *chi.Mux
}

func register() {
	search := chi.NewRouter()
	search.Use(trim)
	view := &PageSet{1, 3, /* search */ (search), chi.NewRouter()}
	view.Search.Get("/search", page)
	view.List.Get("/list", page)
}
`,
			want: []string{"/list -> page [unplaced]"},
		},
		{
			name: "unnamed holder calls",
			content: middleware + `
type Folder struct { Index *chi.Mux }

func (*Folder) touch() {}
func visit(_ *Folder) {}

func register(s, t, clean *Folder) {
	s.Index.Use(trim)
	s.touch()
	s.Index.Get("/private", page)

	t.Index.Use(trim)
	visit(t)
	t.Index.Get("/wrapped", page)

	clean.touch()
	visit(clean)
	clean.Index.Get("/open", page)
}
`,
			want: []string{"/open -> page [unplaced]"},
		},
		{
			name: "aliased holder arguments",
			content: middleware + `
type Folder struct { Index *chi.Mux }

func copyIndex(dst, src *Folder) { dst.Index = src.Index }
func reset(dst, view *Folder) {
	dst.Index = chi.NewRouter()
	dst.Index.Use(trim)
}

func register(s, changed, clean *Folder) {
	s.Index.Use(trim)
	copyIndex(s, s)
	s.Index.Get("/private", page)

	saved := changed.Index
	alias := changed
	reset(changed, alias)
	changed.Index.Get("/wrapped", page)
	saved.Get("/saved", page)

	copyIndex(changed, clean)
	changed.Index.Get("/public", page)
}
`,
			want: []string{"/saved -> page [unplaced]", "/public -> page [unplaced]"},
		},
		{
			name: "pointer aliases and helper replacements",
			content: middleware + `
type Shelf struct {
	Web *http.ServeMux
	API *chi.Mux
}

func routes(s, other *Shelf) {
	saved := s
	s = &Shelf{Web: http.NewServeMux()}
	_ = http.StripPrefix("/v1", s.Web)
	s.Web.HandleFunc("/wrapped", page)
	saved.Web.HandleFunc("/saved", page)

	before := saved.API
	setup(saved)
	saved.API.Get("/hidden", page)
	before.Get("/before", page)
	other.API.Get("/open", page)
}

func setup(s *Shelf) {
	s.API = chi.NewRouter()
	s.API.Use(trim)
}
`,
			want: []string{"/saved -> page [unplaced]", "/before -> page [unplaced]", "/open -> page [unplaced]"},
		},
		{
			name: "linked and separate router holders",
			content: `package host

import (
	"net/http"
	"github.com/go-chi/chi/v5"
)

type Book struct {
	Index *chi.Mux
	Preview *chi.Mux
}

func page(http.ResponseWriter, *http.Request) {}
func cut(h http.Handler) http.Handler { return http.StripPrefix("/docs", h) }
func pass(h http.Handler) http.Handler { return h }

func (b Book) setup() {
	b.Index.Use(cut)
	b.Preview.Use(pass)
}
func (b Book) list() {
	b.Index.Get("/value", page)
	b.Preview.Get("/preview", page)
}
func (b *Book) detail() { b.Index.Get("/mixed", page) }
func links(b *Book) { b.Index.Get("/linked", page) }
func enable(b *Book) { b.Index.Use(cut) }
func wrapped(b Book) http.Handler { return http.StripPrefix("/v1", b.Index) }
func show(b *Book) { b.Index.Get("/wrapped", page) }

func install(private, public *Book) {
	private.setup()
	private.list()
	private.detail()
	links(private)
	public.Index.Get("/public", page)

	local := Book{Index: chi.NewRouter()}
	enable(&local)
	local.Index.Get("/address", page)

	files := &Book{Index: chi.NewRouter()}
	show(files)
	_ = wrapped(*files)

	kept := Book{Index: chi.NewRouter()}
	copy := kept
	copy.Index = chi.NewRouter()
	copy.Index.Use(cut)
	kept.Index.Get("/kept", page)

	shared := &Book{Index: chi.NewRouter()}
	other := *shared
	other.Index.Use(cut)
	shared.Index.Get("/shared", page)
}
`,
			want: []string{"/preview -> page [unplaced]", "/public -> page [unplaced]", "/kept -> page [unplaced]"},
		},
		{
			name: "split middleware and registration selectors",
			content: middleware + `
func mount(a, b, c *chi.Mux) {
	a.
		Use(func(h http.Handler) http.Handler { return http.StripPrefix("/a", h) })
	a.Get("/a", page)
	b./* filter */Use(trim)
	b.Get("/b", page)
	c.
		Use(keep)
	c.
		Get("/show", page)
	c./* view */Post("/edit", page)
}
`,
			want: []string{"/show -> page [unplaced]", "/edit -> page [unplaced]"},
		},
		{
			name: "dereferenced router receivers",
			content: `package pages
import (
	"net/http"
	"github.com/go-chi/chi/v5"
	"github.com/gofiber/fiber/v3"
)
func page(http.ResponseWriter, *http.Request) {}
func show(fiber.Ctx) error { return nil }
func mount(c *chi.Mux, f *fiber.App, hidden *chi.Mux) {
	root := chi.NewRouter()
	(*root).Get("/local", page)
	root.Get("/plain", page)
	http.ListenAndServe(":8080", root)
	(*c).Get("/read", page)
	(*f).Get("/app", show)
	(*hidden).Use(func(h http.Handler) http.Handler { return http.StripPrefix("/v2", h) })
	(*hidden).Get("/secret", page)
}
`,
			want: []string{"/local -> page", "/plain -> page", "/read -> page [unplaced]", "/app -> show [unplaced]"},
		},
		{
			name: "closure replaces router fields and holders",
			content: base + `
type Shelf struct { Root, Sibling *chi.Mux; Files *http.ServeMux }
func (s *Shelf) mount(other *Shelf) {
	s.Root.Get("/old", page)
	alias := s.Root
	alias.Get("/alias", page)
	s.Files.HandleFunc("/stale", page)
	s.Sibling.Get("/sibling", page)
	other.Root.Get("/other", page)
	func() {
		s.Root = chi.NewRouter()
		s.Files = http.NewServeMux()
		_ = s.Sibling
		local := &Shelf{}
		local.Root = chi.NewRouter()
	}()
	http.ListenAndServe(":8080", s.Root)
	http.ListenAndServe(":8081", s.Files)
}
func (s *Shelf) reload() {
	s.Root.Get("/holder", page)
	func() { s = &Shelf{Root: chi.NewRouter()} }()
	http.ListenAndServe(":8082", s.Root)
}
func refresh(original *Shelf) {
	copy := original
	copy.Root.Get("/copied", page)
	func() { copy = &Shelf{Root: chi.NewRouter()} }()
	http.ListenAndServe(":8083", copy.Root)
}
`,
			want: []string{"/sibling -> page [unplaced]", "/other -> page [unplaced]"},
		},
		{
			name: "same-file middleware installation",
			content: middleware + `
func install(public, private *chi.Mux) {
	public.Use(keep)
	private.Use(func(h http.Handler) http.Handler { return http.StripPrefix("/members", h) })
}
func forward(x, y *chi.Mux) { install(y, x) }
type Book struct { Index *chi.Mux }
func fields(open, closed *Book) {
	install(open.Index, closed.Index)
	open.Index.Get("/front", page)
	closed.Index.Get("/back", page)
}
func mount(a, b, c, d *chi.Mux) {
	install(a, b)
	a.Get("/public", page)
	b.Get("/private", page)
	forward(c, d)
	c.Get("/members", page)
	d.Get("/news", page)
}
`,
			want: []string{"/public -> page [unplaced]", "/news -> page [unplaced]", "/front -> page [unplaced]"},
		},
		{
			name: "captured Use methods and local factories",
			content: middleware + `
func mount(a, b, c, d, e, f, g *chi.Mux) {
	use := a.Use
	use(func(h http.Handler) http.Handler { return http.StripPrefix("/a", h) })
	a.Get("/captured", page)
	use = e.Use
	copyUse := use
	use = b.Use
	copyUse(trim)
	e.Get("/copy", page)
	use(keep)
	b.Get("/stable", page)
	factory := func() func(http.Handler) http.Handler {
		return func(h http.Handler) http.Handler { return http.StripPrefix("/c", h) }
	}
	makeFilter := factory
	c.Use(makeFilter())
	c.Get("/factory", page)
	pass := func() func(http.Handler) http.Handler {
		return func(h http.Handler) http.Handler { return h }
	}
	d.Use(pass())
	d.Get("/open", page)
	f.Use(func() func(http.Handler) http.Handler { return trim }())
	f.Get("/immediate", page)
	layer := trim
	current := func() func(http.Handler) http.Handler { return layer }
	layer = keep
	g.Use(current())
	g.Get("/updated", page)
}
`,
			want: []string{"/stable -> page [unplaced]", "/open -> page [unplaced]", "/updated -> page [unplaced]"},
		},
	}, nil)
}

// The provider emits an unplaced route with a lowered confidence, a pattern
// resolution and a ROUTE_PREFIX_UNRESOLVED warning, and never matches it to
// an HTTP client call by path.
func TestGoRouteRecallSnapshotMarksUnplacedRoutes(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "server.go", `package api

import "net/http"

type Server struct {
	mux *http.ServeMux
}

func (s *Server) routes() {
	s.mux.HandleFunc("/login", s.handleLogin)
	s.mux.Handle("/static/", http.FileServer(http.Dir(".")))
}

func (s *Server) handleLogin(w http.ResponseWriter, r *http.Request) {}

func ping() {
	http.Get("http://localhost/login")
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	found := map[string]RelationRecord{}
	sawRouteCall := false
	for _, relation := range snapshot.Relations {
		if relation.Type == "HANDLES_ROUTE" {
			found[lastSegment(relation.FromID)+" "+relation.ToID] = relation
		}
		if relation.Type == "CALLS" && strings.HasSuffix(relation.ToID, "handleLogin") {
			isRouteBridge := false
			isRouteHandlerCall := false
			for _, evidence := range relation.Evidence {
				if evidence.Kind == "route_endpoint_match" {
					isRouteBridge = true
				}
				if evidence.Kind == "go_route_handler_call" {
					isRouteHandlerCall = true
				}
			}
			if isRouteBridge || lastSegment(relation.FromID) == "ping" {
				t.Fatalf("client call matched to an unplaced route: %#v", relation)
			}
			if lastSegment(relation.FromID) != "Server.routes" || !isRouteHandlerCall {
				t.Fatalf("unexpected CALLS edge to handleLogin: %#v", relation)
			}
			sawRouteCall = true
		}
	}
	if !sawRouteCall {
		t.Fatalf("missing expected CALLS Server.routes -> Server.handleLogin with go_route_handler_call evidence")
	}
	for key, confidence := range map[string]float64{
		"Server.handleLogin " + externalID("route", "/login"): 0.66,
		"Server.routes " + externalID("route", "/static/"):    0.5,
	} {
		relation, ok := found[key]
		if !ok {
			t.Fatalf("missing %s in %v", key, found)
		}
		if relation.Confidence != confidence || relation.Resolution != "pattern" || len(relation.WarningCodes) != 1 || relation.WarningCodes[0] != "ROUTE_PREFIX_UNRESOLVED" {
			t.Fatalf("%s not marked unplaced: %#v", key, relation)
		}
	}
}

// Routes main emits today keep main's metadata: a receiver declared in
// another file, a returned ServeMux, a ServeMux passed as the last argument
// of a wrapper call, and a field ServeMux served directly. A JavaScript file
// sharing path literals keeps exactly main's routes.
func TestGoRouteTrail3687KeepsMainMetadata(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "a.go", "package p\n\nimport \"github.com/gin-gonic/gin\"\n\nvar router = gin.New()\n")
	writeFile(t, repo, "b.go", `package p

import (
	"net/http"

	"github.com/go-chi/chi/v5"
)

func xH() {}

func h(w http.ResponseWriter, r *http.Request) {}

type S struct{ mux *http.ServeMux }

type R struct{ Mux *chi.Mux }

func (r *R) reg() { r.Mux.Get("/newfound", h) }

func reg() { router.GET("/remote", xH) }

func regLocal() {
	router := newThing()
	router.GET("/localctl", xH)
}

func New() http.Handler {
	m := http.NewServeMux()
	m.HandleFunc("/returned", h)
	return m
}

func serve() {
	mux := http.NewServeMux()
	mux.HandleFunc("/wrapped", h)
	hd := cors(1, mux)
	http.ListenAndServe(":1", hd)
	api := http.NewServeMux()
	api.HandleFunc("/suppressed", h)
	http.ListenAndServe(":2", http.StripPrefix("/api", api))
	u := http.NewServeMux()
	u.HandleFunc("/unplaced", h)
	http.ListenAndServe(":3", wrap(u))
}

func (s *S) run() {
	s.mux.HandleFunc("/field", h)
	http.ListenAndServe(":80", s.mux)
}
`)
	writeFile(t, repo, "client.js", `const app = require("express")();
function h(req, res) {}
app.get("/suppressed", h);
app.get("/unplaced", h);
app.get("/wrapped", h);
app.get("/newfound", h);
app.get("/onlyjs", h);
`)
	routes := func(t *testing.T) []string {
		snapshot, err := BuildProviderSnapshot(t.Context(), repo, "main-metadata")
		if err != nil {
			t.Fatal(err)
		}
		var out []string
		for _, r := range snapshot.Relations {
			if r.Type != "HANDLES_ROUTE" {
				continue
			}
			file := "go"
			if strings.Contains(r.FromID, "client.js") {
				file = "js"
			}
			out = append(out, fmt.Sprintf("%s %s %.2f %s %v", file, strings.TrimPrefix(r.ToID, "external:route:"), r.Confidence, r.Resolution, r.WarningCodes))
		}
		sort.Strings(out)
		return out
	}
	t.Setenv("ENTIRE_GRAPH_ENGINE", "rust")
	got := routes(t)
	// A warm run (caches written by the first) gives the same routes.
	if warm := routes(t); strings.Join(warm, "\n") != strings.Join(got, "\n") {
		t.Fatalf("warm run differs:\n  cold %q\n  warm %q", got, warm)
	}
	// The non-Go output is the same on both engines.
	jsOnly := func(all []string) []string {
		var out []string
		for _, l := range all {
			if strings.HasPrefix(l, "js ") {
				out = append(out, l)
			}
		}
		return out
	}
	t.Run("go", func(t *testing.T) {
		t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
		if goJS := jsOnly(routes(t)); strings.Join(goJS, "\n") != strings.Join(jsOnly(got), "\n") {
			t.Fatalf("non-Go routes differ between engines:\n  rust %q\n  go   %q", jsOnly(got), goJS)
		}
	})
	t.Run("rust", func(t *testing.T) {
		// The values main gives for these files.
		want := []string{
			"go /field 0.86 exact []",
			"go /newfound 0.66 pattern [ROUTE_PREFIX_UNRESOLVED]",
			"go /remote 0.86 exact []",
			"go /returned 0.66 pattern [ROUTE_PREFIX_UNRESOLVED]",
			"go /unplaced 0.66 pattern [ROUTE_PREFIX_UNRESOLVED]",
			"go /wrapped 0.86 exact []",
			"js /newfound 0.82 exact []",
			"js /onlyjs 0.82 exact []",
			"js /suppressed 0.82 exact []",
			"js /unplaced 0.82 exact []",
			"js /wrapped 0.82 exact []",
		}
		if strings.Join(got, "\n") != strings.Join(want, "\n") {
			t.Fatalf("routes:\n  got  %q\n  want %q", got, want)
		}
	})
}
