package sem

import (
	"bufio"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"strconv"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/identity"
)

func TestParserIdentityRevisionsSnapshotAndCaches(t *testing.T) {
	header := leanHeader(sourceContext{}, "same-release", profileSpec{})
	if header.IdentityRevision != identity.Revision() || header.IdentityRevision == "60" {
		t.Fatalf("identity=%q, want the derived %q", header.IdentityRevision, identity.Revision())
	}
	for _, version := range []string{searchSnapshotCacheVersion(), providerRecordsCacheVersion(), extractionVersion()} {
		if !strings.HasSuffix(version, "-"+identity.Core()) {
			t.Fatalf("cache version %q does not carry core revision %q", version, identity.Core())
		}
	}
}

// A rollback host can have the same provider version and tree as the
// previous build. Its old signatures can still contain unmasked defaults.
func TestGoRollbackCredentialCacheUpgrade(t *testing.T) {
	const previous = "72"
	requireCoreRevisionPast(t, previous, "multilingual credential masking")
	t.Setenv("ENTIRE_GRAPH_ENGINE", "go")
	value := strings.Join([]string{"meadow", "45", "ridge"}, "")
	repo := identityTestRepo(t, map[string]string{
		"app.py": "def client(contraseña='" + value + "'):\n    pass\n",
		"app.js": "function forest(пароль='" + value + "') {}\n",
		"app.tf": "service_密码 = \"" + value + "\"\n",
	})
	cache := t.TempDir()
	func() {
		old := identity.Current()
		old.Core = previous
		defer identity.SetForTest(old)()
		identityIndex(t, repo, cache)
		if !identityIndex(t, repo, cache).hit {
			t.Fatal("previous revision did not warm its own cache")
		}
	}()
	if run := identityIndex(t, repo, cache); run.hit || run.reused != 0 {
		t.Fatal("Go rollback reused pre-masking data")
	}
	if !identityIndex(t, repo, cache).hit {
		t.Fatal("freshly masked index was not reusable")
	}
}

// requireCoreRevisionPast checks that a cache written by a build before a
// correction can never be served by this one. Those builds had one global
// identity revision, previous, which named every cache directory. The core
// revision continues that counter and names every cache directory now
// (TestParserIdentityRevisionsSnapshotAndCaches), so it must be a decimal
// counter (a non-decimal previous revision can then never recur) above every
// decimal one. Setting core back to or below previous breaks this.
func requireCoreRevisionPast(t *testing.T, previous, correction string) {
	t.Helper()
	core, err := strconv.Atoi(identity.Core())
	if err != nil {
		t.Fatalf("core revision %q is not a decimal counter: %v", identity.Core(), err)
	}
	if before, err := strconv.Atoi(previous); err == nil && core <= before {
		t.Fatalf("%s was cached under global revision %d; core revision %d would serve it", correction, before, core)
	}
}

func TestDefaultExportIdentityCorrectionIsRevisioned(t *testing.T) {
	entities := javascriptDefaultExportEntities("helper.js", "export default classifier => classifier()\n")
	symbols := entitySymbols("local/example", "helper.js", "JavaScript", entities)
	if len(symbols) != 1 || symbols[0].ID != "local/example:JavaScript:helper.js:function:helper" {
		t.Fatalf("corrected default export symbols = %+v", symbols)
	}
	requireCoreRevisionPast(t, "js-ts-callable-scope-1", "default export identity correction")
}

// Issue #199: qualifying a Python nested callable by the enclosing CALLABLE
// re-keys every Python nested-callable symbol, so serving it from a cache
// written by the previous revision would keep publishing the phantom
// `C.helper`. The cache key carries IdentityRevision and nothing else in it
// changes (the cache is keyed on the git TREE of the source, which an edit to
// the parser does not touch), so the bump is the entire invalidation mechanism.
func TestPythonNestedCallableCorrectionIsRevisioned(t *testing.T) {
	entities, _, status := TreeSitterParser{}.ParseWithStatus("c.py",
		"class C:\n    def m(self):\n        def helper(v):\n            return v\n        return helper(1)\n")
	if status.ParseError {
		t.Fatalf("unexpected parse error: %s", status.Detail)
	}
	symbols := entitySymbols("local/example", "c.py", "Python", entities)
	corrected := false
	for _, symbol := range symbols {
		if symbol.ID == "local/example:Python:c.py:function:C.m.helper" {
			corrected = true
		}
		if symbol.ID == "local/example:Python:c.py:method:C.helper" {
			t.Errorf("phantom class member still emitted: %s", symbol.ID)
		}
	}
	if !corrected {
		t.Fatalf("corrected Python nested callable missing; symbols = %s", symbolIDs(symbols))
	}
	requireCoreRevisionPast(t, "2", "Python nested-callable correction")
}

// Issue #259: the same argument for Swift, Kotlin, Rust and PHP. The Python
// half shipped at revision 3, so a build carrying only that half wrote records
// under the revision-3 namespace with these four languages still phantom-laden.
// Landing this correction at revision 3 would serve those records back and the
// fix would be invisible for exactly the languages it covers, so it takes its
// own bump.
func TestRemainingNestedCallableCorrectionsAreRevisioned(t *testing.T) {
	for _, testCase := range []struct {
		language  string
		path      string
		src       string
		corrected string
		phantom   string
	}{{
		language:  "Swift",
		path:      "c.swift",
		src:       "class C {\n    func m() -> Int {\n        func helper(_ v: Int) -> Int {\n            return v\n        }\n        return helper(1)\n    }\n}\n",
		corrected: "local/example:Swift:c.swift:function:C.m.helper",
		phantom:   "local/example:Swift:c.swift:method:C.helper",
	}, {
		language:  "Kotlin",
		path:      "c.kt",
		src:       "class C {\n    fun m(): Int {\n        fun helper(v: Int): Int {\n            return v\n        }\n        return helper(1)\n    }\n}\n",
		corrected: "local/example:Kotlin:c.kt:function:C.m.helper",
		phantom:   "local/example:Kotlin:c.kt:method:C.helper",
	}, {
		language:  "Rust",
		path:      "c.rs",
		src:       "impl C {\n    pub fn m(&self) -> i32 {\n        fn helper(v: i32) -> i32 {\n            v\n        }\n        helper(1)\n    }\n}\n",
		corrected: "local/example:Rust:c.rs:function:C.m.helper",
		phantom:   "local/example:Rust:c.rs:method:C.helper",
	}, {
		language:  "PHP",
		path:      "c.php",
		src:       "<?php\nclass C\n{\n    public function m()\n    {\n        function helper($v)\n        {\n            return $v;\n        }\n\n        return helper(1);\n    }\n}\n",
		corrected: "local/example:PHP:c.php:function:C.m.helper",
		phantom:   "local/example:PHP:c.php:method:C.helper",
	}} {
		t.Run(testCase.language, func(t *testing.T) {
			entities, _, status := TreeSitterParser{}.ParseWithStatus(testCase.path, testCase.src)
			if status.ParseError {
				t.Fatalf("unexpected parse error: %s", status.Detail)
			}
			symbols := entitySymbols("local/example", testCase.path, testCase.language, entities)
			corrected := false
			for _, symbol := range symbols {
				if symbol.ID == testCase.corrected {
					corrected = true
				}
				if symbol.ID == testCase.phantom {
					t.Errorf("phantom class member still emitted: %s", symbol.ID)
				}
			}
			if !corrected {
				t.Fatalf("corrected nested callable missing; symbols = %s", symbolIDs(symbols))
			}
		})
	}
	requireCoreRevisionPast(t, "3", "Swift/Kotlin/Rust/PHP nested-callable corrections")
}

// Fence tracking removes phantom sections (headings inside fences) and phantom
// closing fences, which renumbers later code_fence_N names: a re-key.
func TestMarkdownFenceCorrectionIsRevisioned(t *testing.T) {
	assertMarkdownEntities(t, strings.Join([]string{
		"# Title",
		"```bash",
		"# not a heading",
		"```",
		"## Real",
		"~~~python",
		"## also not a heading",
		"```",
		"~~~",
		"```text``` is inline code, not a fence",
		"```",
		"# kept: a fence that never closes is not a fence",
	}, "\n"),
		"section:Title@1",
		"code_fence:code_fence_1_bash@2",
		"section:Real@5",
		"code_fence:code_fence_2_python@6",
		"section:kept:-a-fence-that-never-closes-is-not-a-fence@12",
	)
	requireCoreRevisionPast(t, "14", "Markdown fence correction")
}

// A fence closes only on a run at least as long as the one that opened it, so a
// four-backtick fence can show a three-backtick example, comment lines and all.
// Windows line endings close a fence the same way.
func TestMarkdownLongerFenceHoldsAShorterOne(t *testing.T) {
	assertMarkdownEntities(t, strings.Join([]string{
		"````markdown",
		"```bash",
		"# nested example",
		"```",
		"````",
		"```sh\r",
		"# crlf comment\r",
		"```\r",
		"## After\r",
	}, "\n"),
		"code_fence:code_fence_1_markdown@1",
		"code_fence:code_fence_2_sh@6",
		"section:After@9",
	)
}

// Fence state must never hide a heading the scan without it found. Both ends of
// a fence may be indented up to three columns relative to its container.
// A list fence ends at its closer or with its item. A top-level fence counts
// only when a later delimiter closes it.
func TestMarkdownFenceStateNeverHidesLaterHeadings(t *testing.T) {
	for _, testCase := range []struct {
		name    string
		content string
		want    []string
	}{{
		name:    "indented opener, unindented closer",
		content: "  ```sh\necho hi\n```\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@4"},
	}, {
		name:    "four-space delimiter inside a fence is code",
		content: "```sh\n    ```\n# still code\n```\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@5"},
	}, {
		name:    "four-space opener is indented code",
		content: "    ```sh\n# Heading\n",
		want:    []string{"section:Heading@2"},
	}, {
		name:    "tab opener is indented code",
		content: "\t```sh\n# Heading\n",
		want:    []string{"section:Heading@2"},
	}, {
		name:    "fence on a bullet's first line",
		content: "- ```sh\n  echo hi\n  ```\n\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@5"},
	}, {
		name:    "unclosed fence ends with its list item",
		content: "- ```sh\n  echo hi\n\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@4"},
	}, {
		name:    "an outdented delimiter after an unclosed list fence opens the next fence",
		content: "- ```sh\n  echo hi\n\n```\nfirst example\n```\n## Between\n```\nsecond example\n```\n## End\n",
		want: []string{
			"code_fence:code_fence_1_sh@1", "code_fence:code_fence_2_text@4", "section:Between@7",
			"code_fence:code_fence_3_text@8", "section:End@11",
		},
	}, {
		name:    "fence on a list item's continuation line closes at the item's column",
		content: "- item\n  ```sh\n  echo hi\n    ```\n\n## After\n```go\ncode\n```\n## End\n",
		want:    []string{"code_fence:code_fence_1_sh@2", "section:After@6", "code_fence:code_fence_2_go@7", "section:End@10"},
	}, {
		name:    "marker alone gives the item one column of padding",
		content: "-\n  ~~~sh\n  echo hi\n    ~~~\n## After\n~~~go\ncode\n~~~\n",
		want:    []string{"code_fence:code_fence_1_sh@2", "section:After@5", "code_fence:code_fence_2_go@6"},
	}, {
		name:    "a blank line after an empty marker ends the item",
		content: "-\n \t\n  ~~~sh\n# comment\n  ~~~\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@3", "section:After@6"},
	}, {
		name:    "trailing whitespace on an empty ordered marker does not add padding",
		content: "10)   \r\n    ~~~sh\r\n    ~~~\r\n## After\r\n",
		want:    []string{"code_fence:code_fence_1_sh@2", "section:After@4"},
	}, {
		name:    "tab after a marker reaches the next tab stop",
		content: "-\t~~~sh\n\techo hi\n\t~~~\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@4"},
	}, {
		name:    "tab-indented closer inside an item releases the following fence",
		content: "- ~~~sh\n\techo hi\n\t~~~\n  ~~~go\n  code\n  ~~~\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "code_fence:code_fence_2_go@4", "section:After@7"},
	}, {
		name:    "first line of a nested item on the same line as its parent",
		content: "- 1. ~~~sh\n     echo hi\n     ~~~\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@4"},
	}, {
		name:    "unclosed fence on a continuation line ends with its list item",
		content: "1. step\n   ```sh\n   echo hi\n## Next\n```\nfoo\n```\n",
		want:    []string{"code_fence:code_fence_1_sh@2", "section:Next@4", "code_fence:code_fence_2_text@5"},
	}, {
		name:    "numbered steps with fences indented under them",
		content: "1. Install:\n\n   ```sh\n   npm i\n   ```\n\n2. Run:\n\n   ```sh\n   # comment\n   ```\n\n## Next\n",
		want:    []string{"code_fence:code_fence_1_sh@3", "code_fence:code_fence_2_sh@9", "section:Next@13"},
	}, {
		name:    "five spaces after a list marker start indented code, not a fence",
		content: "-     ```sh\n      # x\n      ```\n## After\n",
		want:    []string{"section:After@4"},
	}, {
		name:    "fence after a list has ended is top-level again",
		content: "- item\n\n```sh\n# comment\n```\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@3", "section:After@6"},
	}, {
		name:    "fence on a nested ordered item closes at the item's column",
		content: "- item\n  1. ```js\n     # x\n     ```\n## After\n```\ncode\n```\n",
		want:    []string{"code_fence:code_fence_1_js@2", "section:After@5", "code_fence:code_fence_2_text@6"},
	}, {
		name:    "thematic break does not start a list",
		content: "- - -\n  ~~~sh\n# comment\n  ~~~\n## After\n",
		want:    []string{"code_fence:code_fence_1_sh@2", "section:After@5"},
	}, {
		name:    "an earlier long closer cannot close a later long opener",
		content: "~~~~sh\n~~~~\n~~~~go\n## After\n~~~js\ncode\n~~~\n",
		want:    []string{"code_fence:code_fence_1_sh@1", "section:After@4", "code_fence:code_fence_2_js@5"},
	}, {
		name:    "top-level fence that never closes is an ordinary line",
		content: "## Before\n```sh\n# Heading\n",
		want:    []string{"section:Before@1", "section:Heading@3"},
	}} {
		t.Run(testCase.name, func(t *testing.T) {
			assertMarkdownEntities(t, testCase.content, testCase.want...)
		})
	}
}

func assertMarkdownEntities(t *testing.T, content string, want ...string) {
	t.Helper()
	var got []string
	for _, entity := range markdownEntities(content, nil) {
		got = append(got, fmt.Sprintf("%s:%s@%d", entity.Kind, entity.Name, entity.StartLine))
	}
	if strings.Join(got, " ") != strings.Join(want, " ") {
		t.Fatalf("markdown entities =\n  %s\nwant\n  %s", strings.Join(got, "\n  "), strings.Join(want, "\n  "))
	}
}

// TestRustStreamHeaderReportsDerivedIdentityRevision checks the header the
// companion actually writes. The Rust engine reads the same revision files as
// the Go host (internal/identity/revisions) and derives the same string, so
// there is no copy to keep equal; this proves the build wired both to them.
func TestRustStreamHeaderReportsDerivedIdentityRevision(t *testing.T) {
	binary := os.Getenv("ENTIRE_GRAPH_RUST_BINARY")
	if binary == "" {
		t.Skip("set ENTIRE_GRAPH_RUST_BINARY to check the header the companion writes")
	}
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "main.go", "package main\n\nfunc main() {}\n")
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "initial")
	cmd := exec.CommandContext(t.Context(), binary, "--profile", "fast", repo)
	stdout, err := cmd.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	line, err := bufio.NewReader(stdout).ReadBytes('\n')
	if err != nil {
		t.Fatalf("read standalone stream header: %v", err)
	}
	_ = cmd.Process.Kill()
	_ = cmd.Wait()
	var header struct {
		IdentityRevision string `json:"identity_revision"`
	}
	if err := json.Unmarshal(line, &header); err != nil {
		t.Fatalf("parse standalone stream header %q: %v", line, err)
	}
	if header.IdentityRevision != IdentityRevision() {
		t.Fatalf("standalone Rust stream header identity_revision = %q, Go IdentityRevision = %q", header.IdentityRevision, IdentityRevision())
	}
}
