package cli

import (
	"fmt"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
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
		"python package": {map[string]string{
			"pyproject.toml": "[build-system]\nrequires = []\n",
			"pkg/api.py":     "def public():\n    pass\n\n\ndef _private():\n    pass\n",
			"pkg/_impl.py":   "def inner():\n    pass\n",
		}, []string{"exported public", "unused _private", "unused inner"}},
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
	comments := newCommentLines("a.go", "Go")
	var code []int
	for index := range lines {
		if !comments.skip(lines, index) {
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


class Listeners:
    @bus.on("push")
    def pushed(self):
        pass


class Page(models.Model):
    class Meta:
        ordering = []


class Made(metaclass=Registry):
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


def coloured():
    pass


def dead():
    pass


getattr(m, f"{name}_view")()
getattr(m, "handle" + kind)()
getattr(m, "build-docs".replace("-", "_"))()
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
} // mod tests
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
internal class Program
{
    static void Main() { foreach (var x in new Bag()) {} }
}
`},
		"c": {"a.c": `#define CALL(x) x##Impl()
#define FIRE(e) on##e()
static void setup(void) __attribute__((constructor));
static void setup(void) {}
static int runImpl(void) { return 0; }
static void onStart(void) {}
static void dead(void) {}
int main(void) { FIRE(Start); return CALL(run); }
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
import "C"

func main() { C.twice() }

//go:wasmexport process
func process() {}

func dead() {}
`},
		"mdx": {"a.jsx": "function Chart() {}\nfunction dead() {}\n", "page.mdx": "# Page\n\n<Chart />\n"},
	}
	for name, files := range cases {
		t.Run(name, func(t *testing.T) {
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
