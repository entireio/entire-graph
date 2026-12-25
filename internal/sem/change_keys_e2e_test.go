package sem

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

// changeKeyPair is one file edited between two commits. reported says
// whether the diff must report the file: a real change must always be
// reported, and a comment-only edit the change keys leave out must not.
type changeKeyPair struct {
	name, path, base, edited string
	reported                 bool
}

// changeKeyPairsReport commits each pair's base and edited file to its own
// repository and runs the diff through the native companion, so the change
// keys are read from files on disk exactly as `entire graph diff` reads them.
func changeKeyPairsReport(t *testing.T, pairs []changeKeyPair) {
	t.Helper()
	for _, pair := range pairs {
		t.Run(pair.name, func(t *testing.T) {
			if pair.base == pair.edited {
				t.Fatal("the pair edits nothing")
			}
			repo := t.TempDir()
			git(t, repo, "init")
			git(t, repo, "config", "user.name", "Entire Graph Test")
			git(t, repo, "config", "user.email", "graph@example.com")
			git(t, repo, "config", "commit.gpgsign", "false")
			git(t, repo, "config", "core.autocrlf", "false")
			put := func(content string) {
				full := filepath.Join(repo, pair.path)
				if err := os.MkdirAll(filepath.Dir(full), 0o755); err != nil {
					t.Fatal(err)
				}
				if err := os.WriteFile(full, []byte(content), 0o644); err != nil {
					t.Fatal(err)
				}
			}
			put(pair.base)
			git(t, repo, "add", ".")
			git(t, repo, "commit", "-m", "base")
			base := rev(t, repo, "HEAD")
			put(pair.edited)
			git(t, repo, "add", ".")
			git(t, repo, "commit", "-m", "edited")
			head := rev(t, repo, "HEAD")
			result, err := AnalyzeGitRange(context.Background(), repo, base, head, nil)
			if err != nil {
				t.Fatal(err)
			}
			changes := 0
			for _, file := range result.Files {
				if file.Path == pair.path {
					changes += len(file.Changes)
				}
			}
			suppressed := false
			for _, w := range result.Warnings {
				if w.FilePath == pair.path && w.Code == "E_PARSE_ERROR" {
					suppressed = true
				}
			}
			if pair.reported && changes == 0 && !suppressed {
				t.Fatalf("real change reported as no change: files %#v warnings %#v", result.Files, result.Warnings)
			}
			if !pair.reported && changes != 0 {
				t.Fatalf("comment-only edit reported: %#v", result.Files)
			}
		})
	}
}

func edit(base, from, to string) string {
	return strings.Replace(base, from, to, 1)
}

// Markdown: the comment text the keys leave out must never stand for text a
// reader renders or treats as code. Each row's edit is real unless marked.
func TestMarkdownChangeKeysNeverHideARealChangeEndToEnd(t *testing.T) {
	const bom = "\ufeff"
	md := func(name, base, from, to string) changeKeyPair {
		return changeKeyPair{name: name, path: "a.md", base: base, edited: edit(base, from, to), reported: true}
	}
	fence := "```\n<!-- a -->\n```\n\n# T\n"
	pairs := []changeKeyPair{
		// Controls: a comment block's text is left out, also after plain
		// front matter.
		{name: "comment text", path: "a.md", base: "# T\n\n<!-- a -->\n", edited: "# T\n\n<!-- b -->\n"},
		{name: "after plain front matter", path: "a.md", base: "---\ntitle: x\n---\n\n<!-- a -->\n", edited: "---\ntitle: x\n---\n\n<!-- b -->\n"},
		md("control fence", fence, "a", "b"),
		md("code span", "# T\n\n## One\n\nUse `<!-- a -->` here.\n", "a", "b"),
		// Leading bytes a reader may skip or read as space.
		md("bom fence", bom+fence, "a", "b"),
		md("bom front matter", bom+"---\n<!-- a -->\n---\n# T\n", "a", "b"),
		md("bom comment", bom+"<!-- a -->\n\n# T\n", "a", "b"),
		md("form feed", "\f"+fence, "a", "b"),
		md("vertical tab", "\v"+fence, "a", "b"),
		md("zero-width space", "\u200b"+fence, "a", "b"),
		md("no-break space", "\u00a0"+fence, "a", "b"),
		md("next line", "\u0085"+fence, "a", "b"),
		md("line separator", "# T\u2028```\n<!-- a -->\n```\n", "a", "b"),
		md("crlf before fence", "\r\n```\r\n<!-- a -->\r\n```\r\n\r\n# T\r\n", "a", "b"),
		md("blank line before fence", "\n```\n<!-- a -->\n```\n", "a", "b"),
		// Front matter that a reader without it reads as Markdown.
		md("front matter holding a fence", "---\n```\n---\n<!-- a -->\n```\n# T\n", "a", "b"),
		md("front matter holding a tilde fence", "---\n~~~\n---\n\n<!-- a -->\n~~~\n# T\n", "a", "b"),
		md("dots terminator", "---\n```\n...\n<!-- a -->\n```\n# T\n", "a", "b"),
		md("dots before dashes", "---\nk: v\n...\n<!-- a -->\n---\n# T\n", "a", "b"),
		md("toml front matter holding a fence", "+++\n```\n+++\n<!-- a -->\n```\n# T\n", "a", "b"),
		md("toml front matter", "+++\nk = 1\n+++\n\n<!-- a -->\n", "k = 1", "k = 2"),
		md("closer with trailing space", "---\nk: v\n--- \n<!-- a -->\n---\n# T\n", "a", "b"),
		md("opener with trailing space", "--- \nk: v\n---\n<!-- a -->\n---\n# T\n", "a", "b"),
		md("crlf front matter", "---\r\nk: v\r\n---\r\n\r\n```\r\n<!-- a -->\r\n```\r\n", "a", "b"),
		{name: "crlf front matter comment", path: "a.md", base: "---\r\nk: v\r\n---\r\n\r\n<!-- a -->\r\n", edited: "---\r\nk: v\r\n---\r\n\r\n<!-- b -->\r\n"},
		md("only front matter", "---\n<!-- a -->\n---\n", "a", "b"),
		md("only front matter key", "---\nk: v\n---\n", "v", "w"),
		md("unclosed front matter", "---\n```\n<!-- a -->\n```\n", "a", "b"),
		md("front matter holding html", "---\n<div>\n---\n\n<!-- a -->\n\n</div>\n", "a", "b"),
		// Text equal to the placeholder, and other control bytes.
		{name: "placeholder text", path: "a.md", base: "# T\n\n<!-- a -->\n", edited: "# T\n\n\x04<!---->\n", reported: true},
		{name: "placeholder text back", path: "a.md", base: "# T\n\n\x04<!---->\n", edited: "# T\n\n<!-- a -->\n", reported: true},
		md("nul byte", "# T\n\n<!-- a -->\nx\x00y\n", "a", "b"),
		md("escape byte", "# T\n\n<!-- a -->\nx\x1by\n", "a", "b"),
		md("delete byte", "# T\n\n<!-- a -->\nx\x7fy\n", "a", "b"),
		md("sentinel byte", "# T\n\n<!-- a -->\n\x04\n", "a", "b"),
	}
	changeKeyPairsReport(t, pairs)
}

// Tokenizers that read a file's first line, each with a byte order mark in
// front of it: the mark must not move or hide what that line holds.
func TestFirstLineTokenizersWithAByteOrderMarkEndToEnd(t *testing.T) {
	const bom = "\ufeff"
	pair := func(name, path, base, from, to string, reported bool) changeKeyPair {
		return changeKeyPair{name: name, path: path, base: base, edited: edit(base, from, to), reported: reported}
	}
	pairs := []changeKeyPair{
		pair("powershell code", "a.ps1", bom+"Write-Output old\nfunction M {\n    return 1\n}\n", "old", "new", true),
		pair("powershell first comment", "a.ps1", bom+"# old\nWrite-Output x\nfunction M {\n    return 1\n}\n", "old", "new", true),
		pair("powershell block", "a.ps1", bom+"<# a #>Write-Output old\nfunction M {\n    return 1\n}\n", "old", "new", true),
		pair("powershell here-string", "a.ps1", bom+"$s = @\"\n# old\n\"@\nfunction M {\n    return $s\n}\n", "old", "new", true),
		pair("powershell requires", "a.ps1", bom+"#Requires -Version 5\nfunction M {\n    return 1\n}\n", "5", "7", true),
		pair("fixed fortran label", "a.f", bom+"100   X = 1\n      END\n", "100   X", "10    X", true),
		pair("fixed fortran comment column", "a.f", bom+"C     X = 1\n      END\n", "X = 1", "X = 2", true),
		pair("fixed fortran continuation", "a.f", bom+"      X = 1\n     &+ 2\n      END\n", "+ 2", "+ 3", true),
		pair("python coding", "a.py", bom+"# -*- coding: utf-8 -*-\ndef f():\n    return 1\n", "utf-8", "latin-1", true),
		pair("python code", "a.py", bom+"def f():\n    return 1\n", "1", "2", true),
		pair("shell shebang", "a.sh", bom+"#!/bin/bash\nf() {\n  echo 1\n}\n", "echo 1", "echo 2", true),
		pair("robot first cell", "a.robot", bom+"*** Keywords ***\nDo One\n    Log    one\n", "one", "two", true),
		pair("cobol", "a.cob", bom+"       IDENTIFICATION DIVISION.\n       PROGRAM-ID. A.\n       PROCEDURE DIVISION.\n           DISPLAY 'one'.\n", "one", "two", true),
		pair("go", "a.go", bom+"package p\n\nfunc F() int {\n\treturn 1\n}\n", "1", "2", true),
		pair("apex", "Foo.cls", bom+"public class Foo {\n    public Integer m() {\n        return 1;\n    }\n}\n", "1", "2", true),
		pair("xaml", "a.xaml", bom+"<Window x:Class=\"A.Main\">\n  <Button Content=\"one\" />\n</Window>\n", "one", "two", true),
	}
	changeKeyPairsReport(t, pairs)
}
