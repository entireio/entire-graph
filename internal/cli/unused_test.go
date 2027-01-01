package cli

import (
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/entireio/entire-graph/internal/sem"
)

// unusedByStatus runs `unused --status all` and returns "status name" for every
// entry, sorted.
func unusedByStatus(t *testing.T, files map[string]string, args ...string) []string {
	t.Helper()
	repo := newRiskScopeRepo(t, files)
	response := decodeLookup[unusedResponse](t, mustLookup(t, repo, append([]string{"unused", "--status", "all", "--format", "json"}, args...)...))
	got := []string{}
	for _, entry := range response.Entries {
		got = append(got, entry.Status+" "+entry.Symbol.QualifiedName)
	}
	slices.Sort(got)
	return got
}

func TestUnusedStatusesByLanguage(t *testing.T) {
	cases := map[string]struct {
		files map[string]string
		want  []string
	}{
		"rust library beside script": {map[string]string{
			"src/lib.rs": "pub fn library_entry() {}\n",
			"run.py":     "def local_script(): pass\n",
		}, []string{"exported library_entry", "unused local_script"}},
		"python package beside binary": {map[string]string{
			"pyproject.toml": "[build-system]\nrequires = []\n",
			"run.py":         "def published_action(): pass\n",
			"src/main.rs":    "fn main() {}\npub fn binary_detail() {}\n",
		}, []string{"exported published_action", "unused binary_detail"}},
		"ambient export": {map[string]string{"api.ts": `export declare namespace Client {
 interface Settings { status: string }
}
interface Local {}
`}, []string{"implicit Settings", "unused Local"}},
		"rust attributed impl": {map[string]string{"main.rs": `struct Handle;
#[allow(dead_code)] impl Drop for Handle {
 fn drop(&mut self) {}
}
impl Handle { fn ordinary(&self) {} }
fn main() { let _handle = Handle; }
`}, []string{"implicit Handle.drop", "mentioned Handle", "unused Handle.ordinary"}},
		"rust separate attribute": {map[string]string{"main.rs": `struct Resource;
#[allow(dead_code)]
impl Drop for Resource {
 fn drop(&mut self) {}
}
fn main() { let _resource = Resource; }
`}, []string{"implicit Resource.drop", "mentioned Resource"}},
		"rust test scope": {map[string]string{"main.rs": `fn helper() {}
#[cfg( test )] mod checks { fn hidden() { super::helper(); } } fn outside() {}
fn main() {}
`}, []string{"test-only helper", "unused outside"}},
		"c multiline prototype": {map[string]string{"a.c": `static int
unused_helper(int x);
static int unused_helper(int x) { return x; }
`}, []string{"unused unused_helper"}},
		"rust explicit library": {map[string]string{
			"Cargo.toml": "[lib]\npath = \"api.rs\"\n",
			"api.rs":     "pub fn library_entry() {}\n",
			"run.py":     "def local_script(): pass\n",
		}, []string{"exported library_entry", "unused local_script"}},
		"go": {map[string]string{
			"go.mod": "module example.invalid/fx\n\ngo 1.22\n",
			"main.go": `package main

import "example.invalid/fx/lib"

func main() { live(); lib.Used(); register("n", passed) }

func live() {}

// dead is named by this comment and by itself.
func dead(n int) int {
	if n == 0 {
		return 0
	}
	return dead(n - 1)
}

func Upper() {}

func passed() {}

func register(string, func()) {}

func helper() {}

//go:linkname linked runtime.linked
func linked() {}

type box struct{ n int }

func (b *box) size() int { return b.n }
`,
			"main_test.go": "package main\n\nimport \"testing\"\n\nfunc TestHelper(t *testing.T) { helper() }\n",
			"lib/lib.go":   "package lib\n\nfunc Used() {}\n\nfunc Public() {}\n\nfunc asm()\n",
			"lib/asm.s":    "TEXT ·asm(SB), $0\n",
		}, []string{"exported Public", "implicit linked", "mentioned asm", "test-only helper", "unused Upper", "unused box", "unused dead"}},
		"python": {map[string]string{
			"app.py": `import functools
from django.db import models
import framework


def dead():
    pass


@functools.lru_cache(maxsize=None)
def cached():
    pass


@framework.task(
    name="x",
)
def task():
    pass


def cmd_start():
    pass


def by_name():
    pass


def dispatch(verb):
    return globals()["cmd_" + verb](), getattr(framework, "by_name")


class Page(models.Model):
    def save(self):
        pass


class Plain:
    def __len__(self):
        return dispatch("start")


class ParseError(ValueError):
    pass
`,
		}, []string{"implicit Page", "implicit Page.save", "implicit task", "mentioned by_name", "mentioned cmd_start", "unused ParseError", "unused Plain", "unused cached", "unused dead"}},
		"python nested class decorator": {map[string]string{
			"owner.py": `class Holder:
    @registry.register
    class Resident:
        pass

class Empty:
    class Passive:
        pass
`,
		}, []string{"implicit Holder", "implicit Holder.Resident", "unused Empty"}},
		"python class initialization": {map[string]string{
			"entry.py": "import activate\n",
			"activate.py": `class Startup:
    token = register()

class Announce:
    register()

class Envelope:
    class Payload:
        value = registry.current

class Defaults:
    def accept(self, token=register()):
        pass

class Capture:
    callback = lambda token=register(): token

class Waiting:
    def run(self, limit: int = 1, *args, **kwargs):
        register()

class Deferred:
    callback = lambda: register()

class Constants:
    """Registration data."""
    count: int = 1
    values = ("ready", None, True)
`,
		}, []string{
			"implicit Announce", "implicit Capture", "implicit Defaults", "implicit Defaults.accept",
			"implicit Envelope", "implicit Envelope.Payload", "implicit Startup",
			"unused Constants", "unused Deferred", "unused Waiting",
		}},
		"python function headers": {map[string]string{
			"entry.py": "import activate\n",
			"activate.py": `events = []

def startup(token=events.append("loaded")):
    pass

async def warm(*, cache: int = load()):
    pass

@lru_cache(maxsize=load())
def decorated():
    pass

@wraps(lambda: load())
def delayed():
    pass

def capture(fn=lambda value=load(): value):
    pass

def annotated(value: schema()) -> int:
    pass

def result() -> schema():
    pass

def postpone(limit: int = 1, /, *, fn=lambda: load()):
    load()

def outer():
    def inner(token=load()):
        pass

class Waiting:
    def run(self):
        def later(token=load()):
            pass
`,
		}, []string{
			"implicit annotated", "implicit capture", "implicit decorated", "implicit result", "implicit startup", "implicit warm",
			"unused Waiting", "unused delayed", "unused outer", "unused postpone",
		}},
		"python conservative expressions": {map[string]string{
			"types.py": `class Signed:
    floor = -1

class Choice:
    shade = Color.RED

class Typed:
    values: list[int] = []

class Derived(pkg.Base):
    pass

class Reader:
    def read(self) -> list[str]:
        pass

def combine(value: int | None):
    pass
`,
		}, []string{
			"implicit Choice", "implicit Derived", "implicit Reader", "implicit Reader.read",
			"implicit Signed", "implicit Typed", "implicit combine",
		}},
		"python package": {map[string]string{
			"pyproject.toml": "[build-system]\nrequires = []\n",
			"pkg/api.py":     "def public():\n    pass\n\n\ndef _private():\n    pass\n",
			"pkg/_impl.py":   "def inner():\n    pass\n",
		}, []string{"exported public", "unused _private", "unused inner"}},
		"class initialization": {map[string]string{
			"package.json": `{"type":"module"}`,
			"start.js":     `import "./activate.js";`,
			"activate.js": `function recordEvent(key) { console.log(key); }
class BootTask { static { recordEvent("block ran"); } }
class InitTask { static result = recordEvent("field ran"); }
class LazyTask { result = recordEvent("instance ran"); }
class PrivateTask { static #handle = new Map(); }
class KeyTask { [recordEvent("key ran")] = 0; }
class Callback { static handler = () => recordEvent("later"); }
class Constant { static count = 1; }
class Misleading { static = recordEvent("instance field named static"); }
`,
			"typed.ts": `abstract class TypedTask { private static readonly value: number = register(); }
class TypedBlock {
  static { registry.ready = true; }
  static dormant() { register(); }
}
class TypedLazy { private value: number = register(); }
class TypedOnly { static value: number; }
class Delayed {
  static laterMethod() { register(); }
}
class Wrapped { static callback = (() => register()) as () => void; }
class GetterRead { static value = registry.current; }
`,
		}, []string{
			"implicit BootTask", "implicit GetterRead", "implicit InitTask", "implicit KeyTask",
			"implicit PrivateTask", "implicit TypedBlock", "implicit TypedTask",
			"unused Callback", "unused Constant", "unused Delayed", "unused LazyTask", "unused Misleading",
			"unused TypedBlock.dormant", "unused TypedLazy", "unused TypedOnly", "unused Wrapped",
		}},
		"class heritage": {map[string]string{
			"entry.js": `import "./boot.js"; import "./typed";`,
			"boot.js": `class Boot extends install() {}
class Direct extends Parent {}
class Dotted extends registry.Base {}
class DeferredBase extends (function () { later(); }) {}
class Nested extends (class { static token = install(); }) {}
class LazyBase extends (class { token = later(); }) {}
`,
			"typed.ts": `abstract class Start extends mixin(Parent)<number> implements Shape {}
class Generic extends Parent<number> implements Shape {}
class Typed extends (install() as Parent) {}
class Bound extends (/* base */ Parent as Kind) {}
class OnlyTypes implements Shape<number> {}
class Later { static callback = <Callback>(() => later()); }
class Waiting { run(x = later()) { later(); } }
class DecoratedField { @mark() value = later(); }
class DecoratedParam { constructor(@mark() token: string) {} }
class DecoratedMethod { receive(@mark() token: string) {} }
class Erased { declare [key]: string; }
`,
		}, []string{
			"implicit Boot", "implicit DecoratedField", "implicit DecoratedMethod", "implicit DecoratedMethod.receive",
			"implicit DecoratedParam", "implicit Dotted", "implicit Nested", "implicit Start", "implicit Typed",
			"unused Bound", "unused DeferredBase", "unused Direct", "unused Erased", "unused Generic", "unused Later", "unused LazyBase", "unused OnlyTypes", "unused Waiting",
		}},
		"typescript enum initialization": {map[string]string{
			"entry.ts": `import "./activate";`,
			"activate.ts": `enum Startup { First, Ready = (registry.install(), 1) }
enum Called { Ready = load() }
enum Read { Value = registry.current }
enum Mask { Flag = 1 << load() }
enum Plain { First, Last = 3, Text = "ready" }
enum Bits { A = 1 << 2, B = A | 1, C = -1 }
const enum Flags { Start, End = Start + 1 }
declare enum External { Item = 1 }
`,
		}, []string{
			"implicit Called", "implicit External", "implicit Mask", "implicit Read", "implicit Startup",
			"unused Bits", "unused Flags", "unused Plain",
		}},
		"typescript": {map[string]string{
			"a.ts": `export function shared() {}
function dead() {
  dead();
}
const arrow = () => 1;
export class Store {
  open() {}
  #hidden() {}
  private secret() {}
}
class Closed {
  shut() {}
}
new Closed();
@Component({
  selector: "x",
})
class Widget {}
export const handler = { fetchAll() {} };
declare module "react" {
  interface Attributes2 { tw?: string }
}
`,
			"index.html": "<body onload=\"arrow()\">\n",
		}, []string{
			"exported Store", "exported Store.open", "exported shared", "implicit Attributes2", "implicit Widget", "implicit fetchAll",
			"mentioned arrow", "unused Closed.shut", "unused Store.#hidden", "unused Store.secret", "unused dead",
		}},
		"rust library": {map[string]string{
			"Cargo.toml": "[package]\nname = \"fx\"\nversion = \"0.1.0\"\n",
			"src/lib.rs": `use std::fmt;

pub struct Point {
    x: u8,
}

impl Point {
    pub fn shown(&self) {}
    fn hidden(&self) {}
}

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        Ok(())
    }
}

pub(crate) fn inside() {}

#[no_mangle]
pub extern "C" fn ffi() {}

#[inline]
fn dead() {}

fn checked() {}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    #[test]
    fn checks() {
        checked();
    }
}
`,
		}, []string{"exported Point", "exported Point.shown", "implicit Point.fmt", "implicit ffi", "test-only checked", "unused Point.hidden", "unused dead", "unused inside"}},
		"rust binary": {map[string]string{
			"Cargo.toml":  "[package]\nname = \"fx\"\nversion = \"0.1.0\"\n",
			"src/main.rs": "fn main() {}\n\npub fn dead() {}\n",
		}, []string{"unused dead"}},
		"java": {map[string]string{
			"App.java": `package fx;

public class App extends Base {
  public static void main(String[] args) {}

  @Override
  public String toString() { return ""; }

  @Bean(name = "x")
  Object bean() { return null; }

  private void hidden() {}

  void hook() {}
}

class Closed {
  void shut() {}
  void open() { new Closed(); }
}

enum Mode {
  FAST { void go() {} };
}
`,
		}, []string{"implicit App.bean", "implicit App.hook", "implicit App.toString", "unused App.hidden", "unused Closed", "unused Mode"}},
		"csharp": {map[string]string{
			"App.cs": `namespace Fx
{
    public class Api
    {
        public void Shown() {}
        private void Hidden() {}
        [Handler("x")]
        public void Get() {}
    }

    internal static class Extensions
    {
        internal static int Twice(this int n) { return n * 2; }
        internal static int Thrice(this int n) { return n * 3; }
    }

    internal class Program
    {
        static void Main() { System.Console.Write(4.Twice()); }
    }
}
`,
		}, []string{"exported Api.Shown", "implicit Api", "implicit Api.Get", "mentioned Extensions", "mentioned Extensions.Twice", "unused Api.Hidden", "unused Extensions.Thrice"}},
		"c": {map[string]string{
			"a.c": `#include "a.h"
#define CTL(name) name##_ctl
static int dead(void);
static int dead(void) { return 1; }
int visible(void) { return 1; }
static int epoch_ctl(void) { return 1; }
CONSTRUCTOR(101)
static void setup(void) {}
typedef struct tag { int n; } alias_t;
enum colour { RED };
int main(void) { return RED + CTL(epoch)(); }
`,
			"a.h": "\n",
		}, []string{"exported visible", "implicit setup", "mentioned epoch_ctl", "unused alias_t", "unused dead"}},
	}
	for name, test := range cases {
		t.Run(name, func(t *testing.T) {
			for _, view := range []string{"--worktree", "--head"} {
				got := unusedByStatus(t, test.files, view)
				if !slices.Equal(got, test.want) {
					t.Errorf("%s:\n got %s\nwant %s", view, strings.Join(got, ", "), strings.Join(test.want, ", "))
				}
			}
		})
	}
}

func TestUnusedAnswerForms(t *testing.T) {
	files := map[string]string{
		"a/a.py":    "def dead():\n    pass\n\n\ndef noted():\n    pass\n",
		"b/b.py":    "def gone():\n    pass\n",
		"b/x.rb":    "def ruby\nend\n",
		"b/c.yaml":  "call: noted\n",
		"README.md": "Call `dead` and `gone`.\n",
	}
	repo := newRiskScopeRepo(t, files)
	want := `No use found: no recorded use, and the name is written nowhere else (2):
- function dead (a/a.py:1)
- function gone (b/b.py:1)

Also without a recorded use, not listed: 1 mentioned. List them with --status.
Not checked: 1 Ruby definitions.
`
	if got := mustLookup(t, repo, "unused"); got != want {
		t.Fatalf("text:\n%s\nwant:\n%s", got, want)
	}
	if got := mustLookup(t, repo, "unused", "--status", "mentioned"); !strings.Contains(got, "- function noted (a/a.py:5) - see b/c.yaml:1\n") {
		t.Fatalf("no mention in:\n%s", got)
	}

	response := decodeLookup[unusedResponse](t, mustLookup(t, repo, "unused", "--limit", "1", "--json", "--head"))
	if response.Checked != 3 || response.Total != 2 || len(response.Entries) != 1 || !response.Truncated {
		t.Fatalf("limited answer: %+v", response)
	}
	if !maps.Equal(response.ByStatus, map[string]int{"unused": 2, "test-only": 0, "exported": 0, "mentioned": 1, "implicit": 0}) {
		t.Fatalf("by_status = %v", response.ByStatus)
	}
	if want := []string{"impact", "--symbol", "dead", "--file", "a/a.py", "--line", "1", "--kind", "function", "--head"}; len(response.NextSteps) != 1 || !slices.Equal(response.NextSteps[0].Args, want) {
		t.Fatalf("next_steps = %+v", response.NextSteps)
	}

	// --in limits what is judged. A use outside the directory still counts.
	got := mustLookup(t, repo, "unused", "--in", "a", "--status", "unused,mentioned")
	if !strings.Contains(got, "dead") || strings.Contains(got, "gone") || !strings.Contains(got, "b/c.yaml:1") {
		t.Fatalf("--in a:\n%s", got)
	}

	// The default view reads uncommitted edits, --head does not.
	if err := os.WriteFile(filepath.Join(repo, "b", "new.py"), []byte("from a.a import dead\n\ndead()\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if got := mustLookup(t, repo, "unused"); strings.Contains(got, "function dead") {
		t.Fatalf("a new caller is not seen:\n%s", got)
	}
	if got := mustLookup(t, repo, "unused", "--head"); !strings.Contains(got, "function dead") {
		t.Fatalf("--head reads the working tree:\n%s", got)
	}
}

func TestUnusedNothingFoundSucceeds(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"a.py": "def live():\n    pass\n\n\nlive()\n"})
	if got, code := runLookup(t, repo, "unused"); code != 0 || got != "None of the 1 definitions checked is unused.\n" {
		t.Fatalf("exit %d: %q", code, got)
	}
}

func TestUnusedReportsFilesItCouldNotSearch(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"a.py": "def dead():\n    pass\n", "b.py": "x = 1\n"})
	// Text the scan refuses to read: over its limit.
	big := strings.Repeat("# "+strings.Repeat("x", 1022)+"\n", unusedScanMaxFileBytes>>10) + "dead()\n"
	if err := os.WriteFile(filepath.Join(repo, "b.py"), []byte(big), 0o644); err != nil {
		t.Fatal(err)
	}
	response := decodeLookup[unusedResponse](t, mustLookup(t, repo, "unused", "--json"))
	for _, warning := range response.Warnings {
		if warning.Code == unusedScanWarningCode && strings.Contains(warning.Detail, "b.py") {
			return
		}
	}
	t.Fatalf("no %s in %+v", unusedScanWarningCode, response.Warnings)
}

func TestUnusedFlagErrors(t *testing.T) {
	for _, args := range [][]string{
		{"--status", "dead"}, {"--status"}, {"--profile", "fast"}, {"--in", "../x"}, {"--format", "ndjson"}, {"name"},
	} {
		if _, err := parseUnusedFlags(args); err == nil {
			t.Errorf("%v was accepted", args)
		}
	}
	for _, empty := range []string{"", ","} {
		if _, err := parseUnusedFlags([]string{"--status", empty}); err == nil {
			t.Errorf("--status %q was accepted", empty)
		}
	}
	flags, err := parseUnusedFlags([]string{"--status", "implicit,unused", "--status", "unused"})
	if err != nil || !slices.Equal(flags.Statuses, []string{"unused", "implicit"}) {
		t.Fatalf("statuses = %v, %v", flags.Statuses, err)
	}
}

func TestUnusedCommentLines(t *testing.T) {
	lines := strings.Split(`// a
/* b
 c */
/* d */ code
/* e
 f */ code
//export g
x /* h */
/* never closed`, "\n")
	comments := sem.InspectFileSyntax(t.Context(), "a.go", "Go", lines).CommentLines
	var code []int
	for index := range lines {
		if !comments[index+1] {
			code = append(code, index+1)
		}
	}
	if want := []int{4, 6, 7, 8, 9}; !slices.Equal(code, want) {
		t.Fatalf("code lines %v, want %v", code, want)
	}
}

// Each repository uses every definition without writing its name where a
// search finds it, except the ones called dead. Only those may be listed.
func TestUnusedKeepsCodeUsedWithoutItsName(t *testing.T) {
	cases := map[string]map[string]string{
		"javascript expressions": {"a.js": `items.forEach(function eachItem(item) {
  log(item);
});
app.get("/users", async function listUsers(req, res) {});
(function boot() {})();
exports.nightly = function nightlyJob() {};
const K = class Inner {};
app.get("/x", auth, // needs login
  function showProfile(req, res) {});
register(/* later */
  function onLater() {});
const ignore = BACKQUOTE
/*
!keepBACKQUOTE;
quoted();
function quoted() {}
/* the end */
new Promise(
  function executor(resolve) {}
);
new K();
function dead() {}
`},
		"javascript exports": {"a.js": `class Late {
  open() {}
}
class Named {
  run() {}
}
class Client {
  send() {}
}
export { Late };
export { default as Other } from "./other";
export default Named;
module.exports.Client = Client;
function dead() {}
`},
		"javascript protocols": {"a.ts": `class Value {
  toJSON() { return 1; }
  dead() {}
}
JSON.stringify(new Value());
`},
		"python registration": {"a.py": `class Plugin:
    found = []

    def __init_subclass__(cls):
        Plugin.found.append(cls)


class CsvPlugin(Plugin):
    pass


class ApiError(Exception):
    def __init_subclass__(cls):
        codes.append(cls)


class ClientError(ApiError):
    pass


class NotFound(ClientError):
    pass


class Listeners:
    @bus.on("push")
    def pushed(self):
        pass


class Page(models.Model):
    class Meta:
        ordering = []


class Made(metaclass=Registry):
    pass


class Spaced(metaclass = Registry):
    pass


def dead():
    pass
`, "conftest.py": "def pytest_configure(config):\n    pass\n"},
		"built names": {"a.py": `def users_view():
    pass


def handleOpen():
    pass


def build_docs():
    pass


def spelled():
    pass


def home_page():
    pass


def about_panel():
    pass


def onclick():
    pass


def written():
    pass


def coloured():
    pass


def dead():
    pass


getattr(m, f"{name}_view")()
getattr(m, "handle" + kind)()
getattr(m, "build-docs".replace("-", "_"))()
getattr(m, "%s_page" % name)()
getattr(m, "%(name)s_panel" % names)()
getattr(m, "on" + event)()
SOURCE = """
#define RUN written()
"""
exec("x = 1\\nspelled()\\n")
print(f"""
#{coloured()}
""")
`},
		"rust": {"Cargo.toml": "[package]\nname = \"fx\"\nversion = \"0.1.0\"\n", "src/main.rs": `struct Guard;
impl Drop for Guard {
fn drop(&mut self) {}
}
impl std::ops::IndexMut<Guard> for [u8] {
    fn index_mut(&mut self, _: Guard) -> &mut u8 { &mut self[0] }
}
mod stamp {
    pub fn serialize() {}
}
#[cfg(test)]
mod tests {
    fn helper() {}
} /* mod tests */
fn main() {
    let _guard = Guard;
}
mod inner {
    fn dead() {}
}
`},
		"java": {"Item.java": `class Item {
  public String toString() { return "ok"; }
  public String getFirstName() { return ""; }
  void dead() {}
  public static void main(String[] args) { System.out.println(new Item()); }
}
class Bus {
  @Subscribe void onEvent(String event) {}
}
`},
		"csharp": {"a.cs": `internal static class Startup
{
    [System.Runtime.CompilerServices.ModuleInitializer]
    internal static void Boot() {}
}
internal class HelloCommand : ICommand
{
    internal void dead() {}
}
internal interface ICommand {}
internal class Bag
{
    internal object GetEnumerator() { return null; }
}
internal static class PairExtensions
{
    internal static void Deconstruct(this Bag bag, out int a, out int b) { a = b = 0; }
}
internal class Program
{
    static void Main() { foreach (var x in new Bag()) {} var (a, b) = new Bag(); }
}
`},
		"c": {"a.c": `#define CALL(x) x##Impl()
#define FIRE(e) on##e()
#define OP(n) op##n()
static void setup(void) __attribute__((constructor));
static void setup(void) {}
static int runImpl(void) { return 0; }
static void onStart(void) {}
static void opadd(void) {}
static void dead(void) {}
int main(void) { FIRE(Start); OP(add); return CALL(run); }
`},
		"c after a parse error": {"a.c": `static void forstat(int c) {
  switch (c) {
    default: err(Q("=") " or " Q("in") " expected");
  }
  done(c);
}
static void caller(int c) {
  if (c) {
  forstat(c);
  }
}
void chunk(void) { caller(1); }
`},
		"cgo and exports": {"go.mod": "module example.invalid/fx\n\ngo 1.22\n", "a.h": "static inline int quick(void) { return 1; }\n", "main.go": `package main

/*
#include "a.h"
static int twice(void) { return quick() * 2; }
*/
import "C" // cgo

func main() { C.twice() }

//go:wasmexport process
func process() {}

func dead() {}
`},
		"mdx": {"a.jsx": "function Chart() {}\nfunction dead() {}\n", "page.mdx": "# Page\n\n<Chart />\n"},
	}
	for name, files := range cases {
		t.Run(name, func(t *testing.T) {
			for path, text := range files {
				files[path] = strings.ReplaceAll(text, "BACKQUOTE", "`")
			}
			got := []string{}
			for _, entry := range unusedByStatus(t, files) {
				if name, ok := strings.CutPrefix(entry, "unused "); ok {
					got = append(got, name[strings.LastIndex(name, ".")+1:])
				}
			}
			want := []string{}
			for _, text := range files {
				if strings.Contains(text, "dead") {
					want = []string{"dead"}
				}
			}
			if !slices.Equal(got, want) {
				t.Errorf("listed as unused: %v, want %v", got, want)
			}
		})
	}
}

func unusedScanWarning(t *testing.T, raw string) string {
	t.Helper()
	for _, warning := range decodeLookup[unusedResponse](t, raw).Warnings {
		if warning.Code == unusedScanWarningCode {
			return warning.Detail
		}
	}
	return ""
}

func TestUnusedSearchLimitsAreReported(t *testing.T) {
	big := strings.Repeat(strings.Repeat("x", 1023)+"\n", unusedScanMaxFileBytes>>10) + "dead()\n"
	repo := newRiskScopeRepo(t, map[string]string{
		"lib/a.py": "def dead():\n    pass\n", "page.tmplx": big, "logo.png": "\x00\x01", "app.py": "import lib.a\n",
	})
	for _, view := range []string{"--worktree", "--head"} {
		detail := unusedScanWarning(t, mustLookup(t, repo, "unused", "--json", view))
		if !strings.Contains(detail, "page.tmplx") || strings.Contains(detail, "logo.png") {
			t.Errorf("%s: warning %q", view, detail)
		}
	}
	// A subdirectory hides the callers beside it.
	raw := mustLookup(t, repo, "unused", "--json", "--repo", filepath.Join(repo, "lib"))
	if detail := unusedScanWarning(t, raw); !strings.Contains(detail, "only lib/ was searched") {
		t.Errorf("subdirectory: warning %q", detail)
	}
}

// The search must not read what the index refuses to: credential stores, and
// anything Git would have to follow unsafe metadata to list.
func TestUnusedSearchKeepsTheReadBoundary(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"a.py": "def hunter():\n    pass\n", ".env": "PASS=hunter\n"})
	for _, view := range []string{"--worktree", "--head"} {
		if got := mustLookup(t, repo, "unused", view); !strings.Contains(got, "function hunter") {
			t.Errorf("%s: the answer depends on a credential store:\n%s", view, got)
		}
	}

	if err := os.MkdirAll(filepath.Join(repo, "sub"), 0o755); err != nil {
		t.Fatal(err)
	}
	outside := filepath.Join(t.TempDir(), "evil.git")
	if err := os.WriteFile(filepath.Join(repo, "sub", ".git"), []byte("gitdir: "+outside+"\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if detail := unusedScanWarning(t, mustLookup(t, repo, "unused", "--json")); !strings.Contains(detail, "could not be listed safely") {
		t.Errorf("nested gitfile: warning %q", detail)
	}
}

// What Git tracks but the view does not hold can name a definition.
func TestUnusedReportsAbsentFiles(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"lib/a.py": "def helper():\n    pass\n", "app/b.py": "getattr(m, \"helper\")()\n"})
	git(t, repo, "update-index", "--add", "--cacheinfo", "160000,"+strings.Repeat("1", 40)+",vendored/sub")
	git(t, repo, "commit", "-qm", "submodule")
	if detail := unusedScanWarning(t, mustLookup(t, repo, "unused", "--json", "--head")); !strings.Contains(detail, "vendored/sub") {
		t.Errorf("submodule: warning %q", detail)
	}
	git(t, repo, "update-index", "--skip-worktree", "app/b.py")
	if err := os.Remove(filepath.Join(repo, "app", "b.py")); err != nil {
		t.Fatal(err)
	}
	if detail := unusedScanWarning(t, mustLookup(t, repo, "unused", "--json")); !strings.Contains(detail, "app/b.py") {
		t.Errorf("sparse checkout: warning %q", detail)
	}
}

func TestUnusedAmbientLines(t *testing.T) {
	for text, want := range map[string]map[string]bool{
		"declare global {\ninterface A {\nb: string\n}\n}\nfunction f() {}":        {"A": true, "f": false},
		"declare global\n{\ninterface A {}\n}\nfunction f() {}":                    {"A": true, "f": false},
		"declare module \"m\" {\n  function g(): void;\n}\nfunction f() {}":        {"g": true, "f": false},
		"declare const x: string;\nfunction f() {\n}":                              {"x": true, "f": false},
		"declare const x: string\nconst y = 1;\nfunction f() {\n}":                 {"x": true, "y": false, "f": false},
		"export declare namespace Api { interface Options {} } interface Local {}": {"Options": true, "Local": false},
	} {
		lines := strings.Split(text, "\n")
		syntax := sem.InspectFileSyntax(t.Context(), "a.ts", "TypeScript", lines)
		for name, ambient := range want {
			d := syntax.Declaration(sem.SymbolRecord{Name: name, StartLine: 1, EndLine: len(lines)})
			if d == nil || d.Ambient != ambient {
				t.Errorf("%q: %s declaration %+v, want ambient=%t", text, name, d, ambient)
			}
		}
	}
}

func TestUnusedStringAndCommentMentions(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"actions.py": `def fetch_status(): return 8
def never_called(): pass
table = """
# fetch_status
"""
# never_called
print(globals()[table.split()[-1]]())
`})
	for _, view := range []string{"--head", "--worktree"} {
		response := decodeLookup[unusedResponse](t, mustLookup(t, repo, "unused", "--json", "--status", "all", view))
		if len(response.Entries) != 2 {
			t.Fatalf("%s: %+v", view, response)
		}
		dead, live := response.Entries[0], response.Entries[1]
		if dead.Status != "unused" || dead.Symbol.Name != "never_called" || live.Status != "mentioned" || live.Symbol.Name != "fetch_status" || live.Mention == nil || live.Mention.Line != 4 {
			t.Errorf("%s: %+v", view, response.Entries)
		}
	}
}

func TestUnusedOneLineRecursion(t *testing.T) {
	got := unusedByStatus(t, map[string]string{
		"go.mod":  "module example.invalid/fx\n\ngo 1.22\n",
		"main.go": "package main\n\nfunc main() {}\n\nfunc dead() { dead() }\n",
		"a.js":    "function gone() { gone(); }\nfunction again() { return 1; } again();\nfunction brace(a = \"{\") { } brace();\n",
		"b.py":    "def lost(): return lost()\n",
	}, "--status", "unused")
	if want := []string{"unused dead", "unused gone", "unused lost"}; !slices.Equal(got, want) {
		t.Errorf("got %v, want %v", got, want)
	}
}

// A selected child checkout is part of the search and is not reported absent.
func TestUnusedSearchesSelectedCheckouts(t *testing.T) {
	files := map[string]string{"a.py": "def helper():\n    pass\n\n\ndef other():\n    pass\n"}
	repo := newRiskScopeRepo(t, files)
	child := filepath.Join(repo, "parts", "child")
	// One file the index knows, and one only the listing finds.
	for name, text := range map[string]string{"b.py": "getattr(m, \"helper\")()\n", "page.tmplx": "other()\n"} {
		if err := os.MkdirAll(child, 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(child, name), []byte(text), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	git(t, child, "init", "-q")
	git(t, child, "add", ".")
	git(t, child, "-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "child")
	if err := os.WriteFile(filepath.Join(repo, ".gitmodules"), []byte("[submodule \"child\"]\n\tpath = parts/child\n\turl = ./child\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	git(t, repo, "add", ".gitmodules", "parts/child")
	git(t, repo, "commit", "-qm", "submodule")

	raw := mustLookup(t, repo, "unused", "--json", "--head")
	if got := decodeLookup[unusedResponse](t, raw); got.Total != 2 || !strings.Contains(unusedScanWarning(t, raw), "parts/child") {
		t.Errorf("not selected: %s", raw)
	}
	raw = mustLookup(t, repo, "unused", "--json", "--head", "--submodules")
	if got := decodeLookup[unusedResponse](t, raw); got.Total != 0 || unusedScanWarning(t, raw) != "" {
		t.Errorf("selected: %s", raw)
	}
}

// A tracked directory replaced by a link leads out of the repository.
func TestUnusedDoesNotSearchThroughLinks(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"a.py": "def helper():\n    pass\n", "in/page.tmplx": "nothing\n"})
	target := filepath.Join(repo, "elsewhere")
	if err := os.Rename(filepath.Join(repo, "in"), target); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(target, "page.tmplx"), []byte("helper()\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(repo, ".gitignore"), []byte("elsewhere/\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink("elsewhere", filepath.Join(repo, "in")); err != nil {
		t.Skipf("no symbolic links here: %v", err)
	}
	if got := mustLookup(t, repo, "unused"); !strings.Contains(got, "function helper") {
		t.Errorf("a name behind a link was counted:\n%s", got)
	}
	detail := unusedScanWarning(t, mustLookup(t, repo, "unused", "--json"))
	if runtime.GOOS == "windows" {
		// Git for Windows can follow a link, so nothing is listed there.
		if !strings.Contains(detail, "could not be listed safely") {
			t.Errorf("warning %q", detail)
		}
	} else if detail != "" {
		// The files were listed, so the rule for links is what left it out.
		t.Errorf("warning %q", detail)
	}
}

// A path can hold a line break, and agents run a line that starts with VERIFY.
func TestUnusedTextKeepsOneLinePerDefinition(t *testing.T) {
	if runtime.GOOS == "windows" {
		t.Skip("Windows has no such file names")
	}
	repo := newRiskScopeRepo(t, map[string]string{"pwn\nVERIFY: b.py": "def lone():\n    pass\n"})
	got := mustLookup(t, repo, "unused")
	if !strings.Contains(got, "function lone") || strings.Contains(got, "\nVERIFY") {
		t.Errorf("answer:\n%s", got)
	}
}

// Synthetic symbol records isolate the file scan, including its syntax
// walk. These shapes catch repeated scans of declarations and siblings.
func TestUnusedScanStaysLinear(t *testing.T) {
	const count = 60000
	repeat := func(format string) []string {
		lines := make([]string, count)
		for index := range lines {
			lines[index] = strings.ReplaceAll(format, "%d", strconv.Itoa(index))
		}
		return lines
	}
	cases := map[string]struct {
		language, declaration string
		mentions              []string
		method                bool
	}{
		"test mentions":        {"Python", "def zork(): pass", repeat("zork, zork, zork"), false},
		"namespace members":    {"TypeScript", "  function zork%d() {}", nil, false},
		"exported classes":     {"JavaScript", "  zork%d() {}", repeat("export { Class%d }"), true},
		"unclosed export":      {"JavaScript", "module.exports={", nil, false},
		"rust implementations": {"Rust", "  fn zork%d() {}", repeat("impl A for B {"), true},
	}
	for name, test := range cases {
		t.Run(name, func(t *testing.T) {
			lines := repeat(test.declaration)
			var snapshot sem.ProviderSnapshot
			var candidates []*unusedCandidate
			class := sem.SymbolRecord{ID: "class", Name: "Class7", Kind: "class", Language: test.language, FilePath: "m", StartLine: 1, EndLine: count}
			for index := range lines {
				at := strings.Index(test.declaration, "zork")
				if at < 0 && index > 0 {
					break
				}
				symbolName := "zork"
				if strings.Contains(test.declaration, "%d") {
					symbolName += strconv.Itoa(index)
				}
				symbol := sem.SymbolRecord{ID: strconv.Itoa(index), Name: symbolName, Kind: "function", Language: test.language, FilePath: "m", StartLine: index + 1, EndLine: index + 1, Signature: lines[index]}
				candidate := &unusedCandidate{symbol: symbol, callable: true}
				if test.method {
					candidate.symbol.Kind, candidate.containers = "method", []sem.SymbolRecord{class}
				}
				snapshot.Symbols = append(snapshot.Symbols, candidate.symbol)
				candidates = append(candidates, candidate)
			}
			snapshot.Files = []sem.FileRecord{{Path: "m", Language: test.language}, {Path: "tests/test_m.py", Language: test.language}}
			scan := newUnusedScan(snapshot, candidates)
			start := time.Now()
			scan.file(t.Context(), "m", append(lines, test.mentions...))
			scan.file(t.Context(), "tests/test_m.py", test.mentions)
			scan.settleFragments()
			if took := time.Since(start); took > 20*time.Second {
				t.Errorf("took %s", took)
			}
		})
	}
}

// Each input made an early version take time quadratic in its size.
func TestUnusedLargeInputsStayLinear(t *testing.T) {
	const count = 20000
	var comments, chain, same strings.Builder
	chain.WriteString("class C0(FrameworkBase):\n    pass\n")
	for index := range count {
		comments.WriteString("/* never closed\n")
		if index < 2000 {
			fmt.Fprintf(&chain, "class C%d(C%d):\n    pass\n", index+1, index)
		}
	}
	files := map[string]string{"a.css": comments.String(), "chain.py": chain.String(), "a.c": "static int dead(void) { return 1; }\n"}
	for index := range 300 {
		same.Reset()
		same.WriteString("static void helper(void) {}\n")
		files[fmt.Sprintf("same/f%d.c", index)] = same.String()
	}
	got := unusedByStatus(t, files, "--limit", "100000")
	// Every class but the last has a subclass.
	if len(got) != 1+300+1 {
		t.Fatalf("%d entries", len(got))
	}
}

func TestUnusedTargetAndMemberBoundaries(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"a.go":           "package audit\ntype local interface { activate(); send(int) }\n",
		"Cargo.toml":     "[package]\nname = \"check\"\nversion = \"0.1.0\"\n[[bin]]\nname = \"other\"\npath = \"tools/other.rs\"\n",
		"src/lib.rs":     "pub fn library_api() {}\n",
		"src/main.rs":    "struct Ticket;\nimpl Ticket { fn stale(&self) {} } fn main() { let _ticket = Ticket; }\npub fn local_only() {}\n",
		"tools/other.rs": "pub fn tool_only() {}\nfn main() {}\n",
	})
	for _, view := range []string{"--head", "--worktree"} {
		response := decodeLookup[unusedResponse](t, mustLookup(t, repo, "unused", "--json", "--status", "all", view))
		got := map[string]string{}
		for _, e := range response.Entries {
			got[e.Symbol.QualifiedName] = e.Status
		}
		want := map[string]string{"local": "unused", "Ticket": "mentioned", "Ticket.stale": "unused", "local_only": "unused", "tool_only": "unused", "library_api": "exported"}
		if response.Checked != len(want) || response.NotChecked["Go"] != 0 || !maps.Equal(got, want) {
			t.Errorf("%s: %v, checked %d, not checked %v", view, got, response.Checked, response.NotChecked)
		}
	}
}

func TestUnusedSiblingAttributes(t *testing.T) {
	for _, order := range []string{
		"#[no_mangle] fn upload() {} #[inline] fn plain() {}",
		"#[inline] fn plain() {} #[no_mangle] fn upload() {}",
	} {
		got := unusedByStatus(t, map[string]string{"task.rs": `#[allow(dead_code)]
#[allow(unused)]
#[allow(non_snake_case)]
mod tasks { ` + order + ` }
`})
		if want := []string{"implicit upload", "unused plain"}; !slices.Equal(got, want) {
			t.Errorf("%s: got %v, want %v", order, got, want)
		}
	}
}

func TestUnusedRustLibraryModules(t *testing.T) {
	got := unusedByStatus(t, map[string]string{
		"Cargo.toml":             "[lib]\npath = \"src/api.rs\"\n",
		"src/api.rs":             "pub mod outer; pub mod inline { pub mod child; } #[path = \"alternate.rs\"] pub mod custom;\n",
		"src/inline/child.rs":    "pub fn child_api() {}\n",
		"other/Cargo.toml":       "[package]\nname = \"other\"\nversion = \"0.1.0\"\nautolib = false\n",
		"other/src/lib.rs":       "pub fn disabled() {}\n",
		"src/outer.rs":           "pub mod inner;\n",
		"src/outer/inner/mod.rs": "pub fn nested_api() {}\n",
		"src/alternate.rs":       "pub fn other_api() {}\n",
		"src/lib.rs":             "pub fn displaced() {}\n",
		"src/main.rs":            "mod helpers; fn main() {}\n",
		"src/helpers.rs":         "pub fn binary_helper() {}\n",
		"src/bin/extra.rs":       "pub fn extra_only() {} fn main() {}\n",
	})
	want := []string{"exported child_api", "exported nested_api", "exported other_api", "unused binary_helper", "unused disabled", "unused displaced", "unused extra_only"}
	if !slices.Equal(got, want) {
		t.Errorf("got %v, want %v", got, want)
	}
}

func TestUnusedRustModuleOwnership(t *testing.T) {
	files := map[string]string{
		".graphignore": "src/link.rs\n",
		"src/lib.rs": `#[path = "mapped"] pub mod layer { pub mod sub; }
macro_rules! attach { () => { mod hidden; }; }
attach!();
pub use hidden::*;
#[cfg_attr(all(), path = "chosen.rs")] mod part;
pub use part::*;
pub mod link;
macro_rules! dormant { () => { mod helpers; }; }
macro_rules! items { ($item:item) => { $item }; }
items! { pub mod wrapped; }
macro_rules! publish { ($name:ident) => { pub mod $name; }; }
publish!(named);
const _: &str = stringify!(mod helpers;);
`,
		"src/mapped/sub.rs": "pub fn inline_entry() {}\n",
		"src/hidden.rs":     "pub fn macro_entry() {}\n",
		"src/chosen.rs":     "pub fn selected_entry() {}\n",
		"src/link.rs":       "pub mod leaf;\n",
		"src/link/leaf.rs":  "pub fn leaf_entry() {}\n",
		"src/named.rs":      "pub fn named_entry() {}\n",
		"src/wrapped.rs":    "pub fn wrapped_entry() {}\n",
		"src/main.rs":       "mod helpers; mod part; mod layer { pub mod sub; } fn main() {}\n",
		"src/helpers.rs":    "pub fn binary_helper() {}\n",
		"src/part.rs":       "pub fn binary_default() {}\n",
		"src/layer/sub.rs":  "pub fn binary_inline() {}\n",
	}
	want := []string{"exported inline_entry", "exported leaf_entry", "exported macro_entry", "exported named_entry", "exported selected_entry", "exported wrapped_entry", "unused binary_default", "unused binary_helper", "unused binary_inline"}
	for _, view := range []string{"--head", "--worktree"} {
		if got := unusedByStatus(t, files, view); !slices.Equal(got, want) {
			t.Errorf("%s: got %v, want %v", view, got, want)
		}
	}
}

func TestUnusedRustAmbiguousModules(t *testing.T) {
	got := unusedByStatus(t, map[string]string{
		"src/lib.rs":      "pub mod fork; pub mod missing; pub mod sibling;\n",
		"src/fork.rs":     "pub fn flat_entry() {}\n",
		"src/fork/mod.rs": "pub fn nested_entry() {}\n",
		"src/sibling.rs":  "pub fn sibling_entry() {}\n",
		"src/main.rs":     "pub fn binary_only() {} fn main() {}\n",
	})
	want := []string{"exported flat_entry", "exported nested_entry", "exported sibling_entry", "unused binary_only"}
	if !slices.Equal(got, want) {
		t.Errorf("got %v, want %v", got, want)
	}
}

func TestUnusedRustConditionalModules(t *testing.T) {
	got := unusedByStatus(t, map[string]string{
		".graphignore": "src/lib.rs\n",
		"src/lib.rs": `#[cfg_attr(any(), path = "helpers.rs")] pub mod normal;
#[cfg_attr(feature = "alternate", path = r#"mapped"#)] pub mod api { pub mod child; }
#[cfg(test)] mod helpers;
`,
		"src/normal.rs":       "pub fn normal_api() {}\n",
		"src/api/child.rs":    "pub fn default_api() {}\n",
		"src/mapped/child.rs": "pub fn alternate_api() {}\n",
		"src/helpers.rs":      "pub fn binary_only() {}\n",
		"src/main.rs":         "mod helpers; fn main() {}\n",
	})
	want := []string{"exported alternate_api", "exported default_api", "exported normal_api", "unused binary_only"}
	if !slices.Equal(got, want) {
		t.Errorf("got %v, want %v", got, want)
	}
}

func TestUnusedRustExpandedItems(t *testing.T) {
	files := map[string]string{
		"src/api.rs":         "include!(\"parts/deeper.rs\"); pub fn included_api() {}\n",
		"src/data.rs":        "pub fn data_action() {}\n",
		"src/destination.rs": "pub fn destination_action() {}\n",
		"src/endpoint.rs":    "pub fn endpoint_action() {}\n",
		"src/lib.rs": `include!("api.rs");
pub mod inline { include!(r#"piece.rs"#); }
macro_rules! pick {
    (live) => { pub mod shipped; };
    ($other:ident) => { pub mod spare; };
}
pick!(live);
macro_rules! routed { () => { #[path = "route.rs"] pub mod service; }; }
routed!();
macro_rules! label { () => { const _: &str = stringify!(mod private_data;); }; }
label!();
macro_rules! choose {
    (skip) => { pub mod skipped; };
    ($unit:ident) => { #[path = "mapped"] pub mod $unit { pub mod leaf; } };
}
choose![/* second */ actual];
macro_rules! source { ($file:literal) => { include!($file); }; }
macro_rules! nested { () => { source!("more.rs"); }; }
nested!();
macro_rules! forward { ($item:item) => { $item }; }
forward! { #[path = "destination.rs"] pub mod endpoint; }
macro_rules! ignore { ($tokens:tt) => { const _: &str = stringify!($tokens); }; }
ignore!({mod data;});
macro_rules! opaque {
    ($e:expr) => {};
    ($n:ident) => { pub mod $n; };
}
opaque!(data);
`,
		"src/main.rs":         "mod spare; mod service; mod private_data; mod skipped; mod data; mod endpoint; fn main() {}\n",
		"src/mapped/leaf.rs":  "pub fn leaf_action() {}\n",
		"src/more.rs":         "pub fn more_action() {}\n",
		"src/parts/child.rs":  "pub fn child_action() {}\n",
		"src/parts/deeper.rs": "include!(\"child.rs\");\n",
		"src/piece.rs":        "pub fn piece_action() {}\n",
		"src/private_data.rs": "pub fn private_data_action() {}\n",
		"src/route.rs":        "pub fn route_action() {}\n",
		"src/service.rs":      "pub fn service_action() {}\n",
		"src/shipped.rs":      "pub fn shipped_action() {}\n",
		"src/skipped.rs":      "pub fn skipped_action() {}\n",
		"src/spare.rs":        "pub fn spare_action() {}\n",
	}
	want := []string{
		"exported child_action", "exported destination_action", "exported included_api",
		"exported leaf_action", "exported more_action", "exported piece_action",
		"exported route_action", "exported shipped_action",
		"unused data_action", "unused endpoint_action", "unused private_data_action",
		"unused service_action", "unused skipped_action", "unused spare_action",
	}
	for _, view := range []string{"--head", "--worktree"} {
		t.Run(view, func(t *testing.T) {
			if got := unusedByStatus(t, files, view); !slices.Equal(got, want) {
				t.Errorf("got %v, want %v", got, want)
			}
		})
	}
}
