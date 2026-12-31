package cli

import (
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
		}, []string{"exported Api", "exported Api.Shown", "implicit Api.Get", "mentioned Extensions", "mentioned Extensions.Twice", "unused Api.Hidden", "unused Extensions.Thrice"}},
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
	want := `Unused: no recorded use, and the name is written nowhere else (2):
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
