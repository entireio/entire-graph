package sem

import (
	"regexp"
	"slices"
	"testing"
)

// The same files exercise both worker counts in TestRustMixedLanguageWorkerOrder.
func writeParserResolutionFixtures(t *testing.T, repo string) {
	t.Helper()
	for path, source := range map[string]string{
		"nested.py": `def outer():
    class Local:
        def run(self): pass
    def make():
        return Local()
    def shadow(Local):
        return Local()
    def rebind(factory):
        Local = factory
        return Local()
    return make
`,
		"One.kt":     "class A { fun run(): Int { return 1 } }\nclass B { fun run(): Int { return 2 }}\n",
		"Comment.kt": "class Comment { fun run(): Int { return 1 } /* hi */ }\n",
		"Multi.kt":   "class Multi {\n fun run(): Int { return 1 }\n}\n",
		"Invalid.kt": "class Invalid { fun run(): Int { return 1 } fun bad( }\n",
		"status.py":  "def get_build_status():\n    return 1\n",
		"checks.py": `from status import get_build_status

def current():
    return 1

class Checks:
    def get_build_status(self):
        return get_build_status()
    def current(self):
        return current()

class Shadow:
    def get_build_status(self, get_build_status):
        return get_build_status()
    def current(self):
        return self.current()
`,
		"unrelated.py": `class ExternalMailer:
    def send(self): pass
class Client:
    def send(self): pass
def get_status():
    return 1
`,
		"service.py": `from third_party import ExternalMailer
from unrelated import Client as Delivery

class Service:
    def __init__(self, m: ExternalMailer, d: Delivery):
        self.mailer = m
        self.client = Client()
        self.delivery = d
    def get_status(self):
        return get_status()
    def wrong(self):
        self.mailer.send()
        self.client.send()
    def deliver(self):
        self.delivery.send()
`,
		"rebind.py": `class LocalMailer:
    def send(self): pass

class Alternate:
    def send(self): pass

LocalMailer = Alternate

class Rebound:
    def __init__(self):
        self.sender = LocalMailer()
    def invoke(self):
        self.sender.send()
`,
		"primary.py": "class Mailer:\n    def send(self): pass\n",
		"backup.py":  "class Mailer:\n    def send(self): pass\n",
		"annotated.py": `from primary import Mailer

class Annotated:
    def __init__(self, m: Mailer):
        from backup import Mailer
        self.sender = m
    def invoke(self):
        self.sender.send()

class ClassScope:
    from backup import Mailer
    def __init__(self, m: Mailer):
        self.sender = m
        self.default = Mailer()
    def invoke(self):
        self.sender.send()
    def fallback(self):
        self.default.send()
`,
		"notifications.py": `class Mailer:
    def send(self):
        pass

class Other:
    def send(self):
        pass

class Notifications:
    def __init__(self, mailer: Mailer):
        self.mailer = mailer
        self.backup = Other()
    def notify(self):
        self.mailer.send()
    def retry(self):
        self.backup.send()

class MethodAssignment:
    def invoke(self):
        self.mailer = Mailer(); self.mailer.send()
    def other(self):
        self.mailer.send()
    def early(self):
        self.before.send()
        self.before = Mailer()
    def replaced(self):
        self.sender = Mailer()
        self.sender = Other()
        self.sender.send()
    def unknown(self, replacement):
        self.client = Mailer()
        self.client = replacement
        self.client.send()

class Loop:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        for self.sender in [Other()]:
            self.sender.send()

class WithTarget:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        with Other() as self.sender:
            self.sender.send()

class Comprehension:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        [self.sender for self.sender in [Other()]]
        self.sender.send()

class LocalAndField:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        sender = Other()
        self.sender.send()
        sender.send()

class ClassShadow:
    Mailer = Other
    def __init__(self, m: Mailer):
        self.sender = m
        self.default = Mailer()
    def invoke(self):
        self.sender.send()
    def fallback(self):
        self.default.send()

def outer(Mailer):
    class Inner:
        def __init__(self, m: Mailer):
            self.sender = m
            self.default = Mailer()
        def invoke(self):
            self.sender.send()
            self.default.send()

class OuterContainer:
    class NestedMailer:
        def send(self): pass

class Missing:
    def __init__(self, m: NestedMailer):
        self.sender = m
    def invoke(self):
        self.sender.send()

class Captured:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        def reset():
            self.sender = Other()
        reset()
        self.sender.send()

class Separate:
    def __init__(self):
        self.sender = Mailer()
    def notify(self):
        def reset(self):
            self.sender = Other()
        self.sender.send()

class Reassigned:
    def __init__(self):
        self.sender = Mailer()
    def invoke(self):
        self.sender, x = Other(), 0
        self.sender.send()

class Ambiguous:
    def __init__(self, mailer: Mailer):
        self.mailer = mailer
        self.mailer = Other()
    def ignored(self):
        self.mailer.send()
`,
		"middleware/bind.go": `package middleware
type Handler struct{}
func (Handler) Middleware() {}
type Other struct{}
func (Other) Middleware() {}
type Handlers struct { Handler *Handler }
type Router struct{}
func (Router) Use(fn func()) {}
func bind(m Router, hs *Handlers) { m.Use(hs.Handler.Middleware) }
func direct(m Router, h *Handler) { m.Use(h.Middleware) }
func comment(m Router, h *Handler) { m.Use(/* hi */ h.Middleware) }
func inlineComment(m Router, h *Handler) { m.Use(h./* note */Middleware) }
func split(m Router, h *Handler) { m.Use(h.
    Middleware) }
func generic[Handler interface{ Middleware() }](m Router, h Handler) { m.Use(h.Middleware) }
func grouped[T, Handler interface{ Middleware() }](m Router, h Handler) { m.Use(h.Middleware) }
func concrete[T any](m Router, h Handler) { m.Use(h.Middleware) }
type Group[T interface{ Middleware() }] struct{}
func (g *Group[Handler]) register(m Router, h Handler) { m.Use(h.Middleware) }
type Pair[T, U interface{ Middleware() }] struct{}
func (g Pair[T, Handler]) registerPair(m Router, h Handler) { m.Use(h.Middleware) }
func localType(m Router) {
    type Handler = Other
    var h Handler
    m.Use(h.Middleware)
}
func typeSwitch(m Router, h Handler, x any) {
    switch h := x.(type) {
    case Other: m.Use(h.Middleware)
    }
}
func rangeAssign(m Router, h Handler, items []Handler) {
    for _, h = range items {
        m.Use(h.Middleware)
    }
}
func invoke(h Handler) { h.Middleware() }
func unknown(m Router, h any) { m.Use(h.Middleware) }
func shadow(m Router, h Handler) {
    if h := (Other{}); true { m.Use(h.Middleware) }
}
`,
		"gap/values.go": `package gap
type Worker struct{}
func (Worker) Process() {}
func Register(fn func()) {}
func MakeWorker() {}
var factory = MakeWorker
var worker = new(Worker)
var counter = new(0)
func install(w Worker) { Register(w.Process) }
`,
		"go.mod": "module example.com/resolution\n",
		"supportlib/make.go": `package supportlib
type Options struct{}
func Build() {}
`,
		"wire/set.go": `package wire
import "example.com/resolution/supportlib"
type Config struct{}
func Provider() {}
func Factory() int { return 1 }
func NewSet(values ...any) int { return len(values) }
var providers = NewSet(Provider, Factory(), new(Config), supportlib.Build, new(supportlib.Options))
`,
	} {
		writeFile(t, repo, path, source)
	}
}

func TestPythonSelfPrefix(t *testing.T) {
	for _, prefix := range []string{"self.", "return self \t. ", "(self\n .\n  "} {
		if !pythonSelfPrefix(prefix) {
			t.Errorf("missed self in %q", prefix)
		}
	}
	for _, prefix := range []string{"", "self", "path.", "myself.", "_self.", "2self.", "self.x."} {
		if pythonSelfPrefix(prefix) {
			t.Errorf("unexpected self in %q", prefix)
		}
	}
}

func TestGoValuePrefilter(t *testing.T) {
	for _, src := range []string{"various := 0", "func variant() {}", "\n\tfmt.Println(1)", "Bind(h.Use())", "Bind(x.y + z)"} {
		if goVarDeclaration.MatchString(src) || goMethodArgument.MatchString(src) {
			t.Errorf("unexpected value candidate %q", src)
		}
	}
	for _, src := range []string{"\nvar x = F", "package p; var(x = F)", "/* hi */ var x = F"} {
		if !goVarDeclaration.MatchString(src) {
			t.Errorf("missed declaration %q", src)
		}
	}
	for _, src := range []string{"Bind(h.Use)", "Bind(h./* note */Use)", "Bind(h.\nUse)", "Bind(/* comment */ h.Use)", "Bind(\n// comment\n hs.Handler.Use,\n)", "Bind(x, h.Use /* comment */)"} {
		if !goMethodArgument.MatchString(src) {
			t.Errorf("missed argument %q", src)
		}
	}
}

func TestGoValueReferenceContract(t *testing.T) {
	const relation = "X-ENTIRE:REFERENCES"
	caps := Capabilities()
	if !slices.Contains(caps.SupportedRelationTypes, relation) || !slices.Contains(caps.RelationSupportByLanguage["Go"], relation) || !scipReferenceRelation(relation) {
		t.Fatalf("missing %s capability or SCIP projection", relation)
	}
	repo := t.TempDir()
	writeFile(t, repo, "handler.go", "package example\nfunc Handle() {}\nvar handler = Handle\n")
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		// Profile capabilities span all languages. The Rust engine also
		// supports JavaScript references in fast, while Go remains full-only.
		wantCapability := profile == ProfileFull || profile == ProfileFast && (Capabilities().Engine == "rust")
		if slices.Contains(caps.RelationSupportByProfile[string(profile)], relation) != wantCapability {
			t.Errorf("unexpected %s support in %s", relation, profile)
		}
		snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
		if err != nil {
			t.Fatal(err)
		}
		wantGo := profile == ProfileFull
		if slices.Contains(snapshot.Header.RelationSet, relation) != wantGo ||
			slices.Contains(snapshot.Header.SkippedRelations, relation) == wantGo {
			t.Errorf("unexpected Go %s header in %s", relation, profile)
		}
		found := slices.ContainsFunc(snapshot.Relations, func(r RelationRecord) bool { return r.Type == relation })
		if found != wantGo {
			t.Errorf("Go %s in %s = %t, want %t", relation, profile, found, wantGo)
		}
	}
}

func TestParserResolution(t *testing.T) {
	repo := t.TempDir()
	writeParserResolutionFixtures(t, repo)
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	if fails := snap.Header.PartialFailures; len(fails) != 1 || fails[0].FilePath != "Invalid.kt" || fails[0].Code != "E_PARSE_ERROR" {
		t.Errorf("unexpected diagnostics: %+v", fails)
	}
	names := map[string]string{}
	for _, f := range snap.Files {
		names[f.ID] = f.Path
	}
	var kotlin []string
	for _, s := range snap.Symbols {
		names[s.ID] = s.QualifiedName
		if s.FilePath == "primary.py" || s.FilePath == "backup.py" {
			names[s.ID] = s.FilePath + "." + s.QualifiedName
		}
		if s.Language == "Kotlin" && s.Kind == "method" && s.FilePath != "Invalid.kt" {
			kotlin = append(kotlin, s.QualifiedName)
		}
	}
	slices.Sort(kotlin)
	if !slices.Equal(kotlin, []string{"A.run", "B.run", "Comment.run", "Multi.run"}) {
		t.Errorf("Kotlin declarations: %v", kotlin)
	}

	if !slices.ContainsFunc(snap.Header.Warnings, func(w ProviderWarning) bool {
		return w.FilePath == "gap/values.go" && w.Code == GoGrammarGapCode
	}) {
		t.Errorf("expected grammar gap for valid new(0), got %+v", snap.Header.Warnings)
	}
	want := map[string]string{
		"Annotated.invoke CALLS primary.py.Mailer.send":        "self.sender.send",
		"ClassScope.invoke CALLS backup.py.Mailer.send":        "self.sender.send",
		"ClassScope.fallback CALLS primary.py.Mailer.send":     "self.default.send",
		"concrete X-ENTIRE:REFERENCES Handler.Middleware":      "h.Middleware",
		"gap/values.go X-ENTIRE:REFERENCES MakeWorker":         "MakeWorker",
		"gap/values.go USES_TYPE Worker":                       "Worker",
		"install X-ENTIRE:REFERENCES Worker.Process":           "w.Process",
		"Checks.current CALLS current":                         "current",
		"Checks.get_build_status CALLS get_build_status":       "get_build_status",
		"LocalAndField.invoke CALLS Mailer.send":               "self.sender.send",
		"LocalAndField.invoke CALLS Other.send":                "sender.send",
		"ClassShadow.fallback CALLS Mailer.send":               "self.default.send",
		"Separate.notify CALLS Mailer.send":                    "self.sender.send",
		"MethodAssignment.invoke CALLS Mailer.send":            "self.mailer.send",
		"Notifications.notify CALLS Mailer.send":               "self.mailer.send",
		"Notifications.retry CALLS Other.send":                 "self.backup.send",
		"Service.deliver CALLS Client.send":                    "self.delivery.send",
		"inlineComment X-ENTIRE:REFERENCES Handler.Middleware": "h./* note */Middleware",
		"split X-ENTIRE:REFERENCES Handler.Middleware":         "h.\n    Middleware",
		"comment X-ENTIRE:REFERENCES Handler.Middleware":       "h.Middleware",
		"rangeAssign X-ENTIRE:REFERENCES Handler.Middleware":   "h.Middleware",
		"bind X-ENTIRE:REFERENCES Handler.Middleware":          "hs.Handler.Middleware",
		"direct X-ENTIRE:REFERENCES Handler.Middleware":        "h.Middleware",
		"wire/set.go X-ENTIRE:REFERENCES Provider":             "Provider",
		"wire/set.go X-ENTIRE:REFERENCES Build":                "supportlib.Build",
		"wire/set.go USES_TYPE Config":                         "Config",
		"wire/set.go USES_TYPE Options":                        "supportlib.Options",
	}

	want["outer X-ENTIRE:REFERENCES make"] = "make"

	invoked := map[string]bool{"invoke CALLS Handler.Middleware": false, "wire/set.go CALLS NewSet": false, "wire/set.go CALLS Factory": false}
	// Missing.invoke has no binding for the bare NestedMailer annotation.
	// Guard its actual qualified method name so the check cannot
	// silently stop covering the nested declaration after a rename.
	nestedSend := "OuterContainer.NestedMailer.send"

	if _, ok := findSymbolByQualifiedName(snap.Symbols, nestedSend); !ok {
		t.Errorf("missing nested method %s", nestedSend)
	}
	guardedCalls := []string{
		nestedSend, "primary.py.Mailer.send", "backup.py.Mailer.send", "LocalMailer.send",
		"ExternalMailer.send", "get_status", "Client.send", "Handler.Middleware",
		"Other.Middleware", "Mailer.send", "Other.send", "Provider", "Build", "current", "get_build_status",
	}
	for _, r := range snap.Relations {
		from, to := names[r.FromID], names[r.ToID]
		key := from + " " + r.Type + " " + to
		if key == "outer CALLS make" {
			t.Error("returning the nested function does not invoke it")
		}
		if key == "Inner.__init__ CONSTRUCTS Mailer" {
			t.Errorf("constructor shadowed by enclosing parameter: %s", key)
		}
		if detail, ok := want[key]; ok {
			if len(r.Evidence) != 1 || r.Evidence[0].Detail != detail {
				t.Errorf("%s evidence = %+v", key, r.Evidence)
			}
			delete(want, key)
		} else if _, ok := invoked[key]; ok {
			invoked[key] = true
		} else if r.Type == goValueReference || r.Type == "CALLS" && slices.Contains(guardedCalls, to) {
			t.Errorf("unexpected binding: %s", key)
		}
	}
	for key := range want {
		t.Errorf("missing %s", key)
	}
	for key, ok := range invoked {
		if !ok {
			t.Errorf("missing %s", key)
		}
	}
}

func TestPythonClosureConstructor(t *testing.T) {
	repo := t.TempDir()
	writeParserResolutionFixtures(t, repo)
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFast}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	names := map[string]string{}
	for _, sym := range snap.Symbols {
		names[sym.ID] = sym.Name
	}
	var constructors []string
	for _, rel := range snap.Relations {
		if rel.Type == "CONSTRUCTS" && names[rel.ToID] == "Local" {
			constructors = append(constructors, names[rel.FromID])
		}
	}
	if !slices.Equal(constructors, []string{"make"}) {
		t.Fatalf("Local constructors: %v", constructors)
	}
}

// Cheap candidates only. The parser confirms package scope and distinguishes
// method values from unrelated selectors, comments and strings.
var goVarDeclaration = regexp.MustCompile(`(?:^|[;\n]|\*/)\s*var\b`)
var goMethodArgument = regexp.MustCompile(`(?:[,(]|\*/|//[^\n]*\n)\s*[\pL_][\pL\p{Nd}_]*\s*(?:\.\s*[\pL_][\pL\p{Nd}_]*\s*)?\.\s*(?:/[*/]|[\pL_][\pL\p{Nd}_]*\s*(?:[,)]|/[*/]))`)
