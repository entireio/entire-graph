package agentsetup

import (
	"bytes"
	"errors"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func hostBytes(t *testing.T, repo, name string) []byte {
	t.Helper()
	data, err := os.ReadFile(filepath.Join(repo, name))
	if errors.Is(err, os.ErrNotExist) {
		return nil
	}
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func changeCodex(t *testing.T, repo string, uninstall bool) []HostChange {
	t.Helper()
	plan, err := SetupHost(repo, "codex", HostOptions{Uninstall: uninstall, DryRun: true})
	if err != nil {
		t.Fatal(err)
	}
	changes, err := SetupHost(repo, "codex", HostOptions{Uninstall: uninstall})
	if err != nil || !slices.Equal(plan, changes) {
		t.Fatalf("plan %v, got %v, %v", plan, changes, err)
	}
	return changes
}

func TestHostOwnershipRoundTrip(t *testing.T) {
	t.Parallel()
	brain := renderActivation(map[string]bool{"brain": true}, ModeStrict)
	graph, _ := graphRender()
	crlf := func(s string) string { return strings.ReplaceAll(s, "\n", "\r\n") }
	for _, tc := range []struct {
		name          string
		agents, guide []byte
	}{
		{"new files", nil, nil},
		{"empty file", []byte{}, nil},
		{"ends in LF", []byte("Local\n\n"), nil},
		{"no final newline", []byte("\xef\xbb\xbfNotes\r\nExtra spaces  "), nil},
		{"CRLF", []byte("Local\r\n\r\n"), nil},
		{"shared guide", nil, []byte(graph)},
		{"shared pointer", []byte(Pointer), nil},
		{"already active", []byte(Pointer), []byte(graph)},
		{"strict Brain", []byte("Notes\n"), []byte(brain)},
		{"shared CRLF pointer and guide", []byte("Notes\r\n" + crlf(Pointer) + "footer"), []byte(crlf(brain))},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			before := map[string][]byte{"AGENTS.md": tc.agents, Path: tc.guide}
			for name, data := range before {
				if data != nil {
					path := filepath.Join(repo, name)
					mkdirAllForTest(t, filepath.Dir(path))
					writeFileForTest(t, path, string(data))
				}
			}
			if changes := changeCodex(t, repo, true); len(changes) != 0 {
				t.Fatalf("claimed files before install: %v", changes)
			}
			changeCodex(t, repo, false)
			preview, err := Preview(repo, "graph", Options{})
			if err != nil || string(hostBytes(t, repo, Path)) != preview {
				t.Fatalf("installed guide differs from preview: %v", err)
			}
			if bytes.Contains(tc.guide, []byte(`"enabled":["brain"]`)) && !strings.Contains(preview, `"enabled":["graph","brain"],"mode":"strict"`) {
				t.Fatal("lost Brain activation or strict mode")
			}
			infos := statAllForTest(t, repo, []string{"AGENTS.md", Path})
			if changes := changeCodex(t, repo, false); len(changes) != 0 {
				t.Fatalf("reinstalled current files: %v", changes)
			}
			requireSameInodes(t, repo, infos)
			changeCodex(t, repo, true)
			for name, want := range before {
				got := hostBytes(t, repo, name)
				if (got == nil) != (want == nil) || !bytes.Equal(got, want) {
					t.Errorf("%s was not restored (got %d bytes, want %d)", name, len(got), len(want))
				}
			}
			_, err = os.Stat(filepath.Join(repo, ".entire"))
			if errors.Is(err, os.ErrNotExist) != (tc.guide == nil) {
				t.Fatalf("unexpected .entire directory state: %v", err)
			}
		})
	}
}

func TestHostOwnershipKeepsForeignEdits(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	agents := filepath.Join(repo, "AGENTS.md")
	changeCodex(t, repo, false)
	installed := string(hostBytes(t, repo, "AGENTS.md"))
	// The example contains a byte-for-byte copy of a real ownership record.
	// Only the live, parsed marker pair authorizes removal.
	example := "~~~\n" + installed + "~~~\n"
	writeFileForTest(t, agents, example+installed+"After\n")
	writeFileForTest(t, filepath.Join(repo, ".entire", "notes"), "Keep")
	changeCodex(t, repo, true)
	if got := string(hostBytes(t, repo, "AGENTS.md")); got != example+"After\n" {
		t.Fatalf("changed foreign content: %q", got)
	}
	if got := string(hostBytes(t, repo, ".entire/notes")); got != "Keep" {
		t.Fatal("removed a foreign file")
	}
	if changes := changeCodex(t, repo, true); len(changes) != 0 {
		t.Fatal("acted on an ownership record inside a code sample")
	}
}

func TestHostOwnershipPreservesAppendedLines(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ before, after, want string }{
		{"# Before", "Do the review\n", "# Before\nDo the review\n"},
		{"# Before", "\nDo the review\n", "# Before\nDo the review\n"},
		{"# Before\r\n", "Next\r\n", "# Before\r\nNext\r\n"},
		{"", "Next", "Next"},
	} {
		repo := t.TempDir()
		path := filepath.Join(repo, "AGENTS.md")
		writeFileForTest(t, path, tc.before)
		changeCodex(t, repo, false)
		writeFileForTest(t, path, string(hostBytes(t, repo, "AGENTS.md"))+tc.after)
		changeCodex(t, repo, true)
		if got := string(hostBytes(t, repo, "AGENTS.md")); got != tc.want {
			t.Errorf("got %q, want %q", got, tc.want)
		}
	}
}

func TestHostOwnershipCRLFCheckout(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct {
		before  string
		convert []string
	}{
		{"", []string{Path}},
		{"Line\r\n", []string{"AGENTS.md"}},
		{"No final newline", []string{Path, "AGENTS.md"}},
		{strings.ReplaceAll(Pointer, "\n", "\r\n"), []string{Path, "AGENTS.md"}},
	} {
		repo := t.TempDir()
		writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), tc.before)
		changeCodex(t, repo, false)
		for _, name := range tc.convert {
			text := strings.ReplaceAll(string(hostBytes(t, repo, name)), "\r\n", "\n")
			writeFileForTest(t, filepath.Join(repo, name), strings.ReplaceAll(text, "\n", "\r\n"))
		}
		if changes := changeCodex(t, repo, false); len(changes) != 0 {
			t.Fatalf("reinstalled after CRLF conversion: %v", changes)
		}
		changeCodex(t, repo, true)
		if got := string(hostBytes(t, repo, "AGENTS.md")); got != tc.before || hostBytes(t, repo, Path) != nil {
			t.Fatalf("CRLF checkout left instructions behind: %q", got)
		}
	}
}

func TestHostOwnershipRequiresGuideBody(t *testing.T) {
	t.Parallel()
	const meta = activationPrefix + `{"schema_version":1,"enabled":["graph"]}` + activationSuffix + "\n"
	for name, content := range map[string]string{
		"metadata only": meta,
		"example":       "~~~html\n" + meta + "~~~\n",
		"hand edits":    "Local guidance\n" + meta,
	} {
		repo := t.TempDir()
		guide := filepath.Join(repo, Path)
		mkdirAllForTest(t, filepath.Dir(guide))
		writeFileForTest(t, guide, content)
		for _, dry := range []bool{true, false} {
			if _, err := SetupHost(repo, "codex", HostOptions{DryRun: dry}); err == nil {
				t.Fatalf("accepted %s without a generated guide", name)
			}
		}
		if string(hostBytes(t, repo, Path)) != content || hostBytes(t, repo, "AGENTS.md") != nil {
			t.Fatalf("wrote over %s", name)
		}
		graph, _ := graphRender()
		writeFileForTest(t, guide, graph)
		changeCodex(t, repo, false)
		writeFileForTest(t, guide, content)
		if _, err := SetupHost(repo, "codex", HostOptions{}); err == nil {
			t.Fatalf("reinstalled against %s", name)
		}
		changeCodex(t, repo, true)
		if string(hostBytes(t, repo, Path)) != content || hostBytes(t, repo, "AGENTS.md") != nil {
			t.Fatalf("failed to release the pointer and preserve %s", name)
		}
	}
}

func TestHostOwnershipTransfersToSharedSetup(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	changeCodex(t, repo, false)
	if _, err := InstallReported(repo, graphRender); err != nil {
		t.Fatal(err)
	}
	before := statAllForTest(t, repo, installTargetsForTest)
	if changes := changeCodex(t, repo, true); len(changes) != 0 {
		t.Fatalf("claimed shared setup output: %v", changes)
	}
	requireSameInodes(t, repo, before)
}

func TestHostOwnershipChecksBorrowedFiles(t *testing.T) {
	t.Parallel()
	t.Run("borrowed pointer edited", func(t *testing.T) {
		repo := t.TempDir()
		path := filepath.Join(repo, "AGENTS.md")
		writeFileForTest(t, path, Pointer)
		changeCodex(t, repo, false)
		edited := strings.Replace(string(hostBytes(t, repo, "AGENTS.md")), "Read .entire", "Keep .entire", 1)
		writeFileForTest(t, path, edited)
		before := statAllForTest(t, repo, []string{Path, "AGENTS.md"})
		if _, err := SetupHost(repo, "codex", HostOptions{Uninstall: true}); err == nil {
			t.Fatal("removed the guide of an edited pointer")
		}
		requireSameInodes(t, repo, before)
	})
	t.Run("borrowed guide removed", func(t *testing.T) {
		repo := t.TempDir()
		guide := filepath.Join(repo, Path)
		mkdirAllForTest(t, filepath.Dir(guide))
		graph, _ := graphRender()
		writeFileForTest(t, guide, graph)
		changeCodex(t, repo, false)
		if err := os.Remove(guide); err != nil {
			t.Fatal(err)
		}
		if _, err := SetupHost(repo, "codex", HostOptions{}); err == nil {
			t.Fatal("reported a successful install without a guide")
		}
		changeCodex(t, repo, true)
		if hostBytes(t, repo, "AGENTS.md") != nil || hostBytes(t, repo, Path) != nil {
			t.Fatal("failed to release the pointer independently of the missing guide")
		}
	})
}

func TestHostOwnershipRefusesModifiedOutput(t *testing.T) {
	t.Parallel()
	for _, tc := range []struct{ name, file, from, to string }{
		{"block", "AGENTS.md", "Read .entire", "Keep .entire"},
		{"metadata", "AGENTS.md", `"version":1`, `"version":2`},
		{"separator", "AGENTS.md", "\n\n<!--", "\n<!--"},
		{"guide", Path, "Graph", "Notes"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			repo := t.TempDir()
			writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), "Original")
			changeCodex(t, repo, false)
			current := string(hostBytes(t, repo, tc.file))
			writeFileForTest(t, filepath.Join(repo, tc.file), strings.Replace(current, tc.from, tc.to, 1))
			infos := statAllForTest(t, repo, []string{Path, "AGENTS.md"})
			for _, opts := range []HostOptions{{}, {Uninstall: true}, {Uninstall: true, DryRun: true}} {
				if _, err := SetupHost(repo, "codex", opts); err == nil {
					t.Errorf("accepted modified %s with %+v", tc.file, opts)
				}
			}
			requireSameInodes(t, repo, infos)
		})
	}
}

func TestHostOwnershipRejectsLostFields(t *testing.T) {
	t.Parallel()
	for _, field := range []string{`,"guide":"restore-brain"`, `,"pointer":"annotate"`, `,"restore_crlf":true`} {
		t.Run(field, func(t *testing.T) {
			repo := t.TempDir()
			path := filepath.Join(repo, "AGENTS.md")
			writeFileForTest(t, path, Pointer)
			guide := filepath.Join(repo, Path)
			mkdirAllForTest(t, filepath.Dir(guide))
			brain := renderActivation(map[string]bool{"brain": true}, ModeStrict)
			writeFileForTest(t, guide, strings.ReplaceAll(brain, "\n", "\r\n"))
			changeCodex(t, repo, false)
			installed := string(hostBytes(t, repo, "AGENTS.md"))
			damaged := strings.Replace(installed, field, "", 1)
			if damaged == installed {
				t.Fatalf("missing %s in installed ownership record", field)
			}
			writeFileForTest(t, path, damaged)
			before := statAllForTest(t, repo, []string{Path, "AGENTS.md"})
			for _, opts := range []HostOptions{{}, {Uninstall: true}, {Uninstall: true, DryRun: true}} {
				if _, err := SetupHost(repo, "codex", opts); err == nil {
					t.Fatalf("accepted missing %s with %+v", field, opts)
				}
			}
			requireSameInodes(t, repo, before)
		})
	}
}

func TestHostOwnershipPreflight(t *testing.T) {
	t.Parallel()
	for name, content := range map[string]string{
		"invalid UTF8":          "\xff",
		"unclosed fence":        "~~~md\n",
		"malformed markers":     agentPointerBegin,
		"legacy end only":       "<!-- entire-brain:end -->",
		"legacy block":          "<!-- entire-graph:begin -->\nOld\n<!-- entire-graph:end -->",
		"different block":       agentPointerBegin + "\nOwn text\n" + agentPointerEnd,
		"oversize after append": strings.Repeat("x", maxInstructionFileBytes),
	} {
		t.Run(name, func(t *testing.T) {
			repo := t.TempDir()
			writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), content)
			if _, err := SetupHost(repo, "codex", HostOptions{}); err == nil {
				t.Fatal("accepted unsafe instruction file")
			}
			if string(hostBytes(t, repo, "AGENTS.md")) != content || hostBytes(t, repo, Path) != nil {
				t.Fatal("wrote before completing preflight")
			}
		})
	}
}

func TestHostOwnershipRefusesAnotherOwner(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	owner := hostOwnership{Version: 1, Host: "other", Pointer: createFile, Guide: shareGuide}
	block := strings.Replace(Pointer, agentPointerBegin, agentPointerBegin+owner.annotation(), 1)
	writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), block)
	guide, _ := graphRender()
	mkdirAllForTest(t, filepath.Join(repo, ".entire"))
	writeFileForTest(t, filepath.Join(repo, Path), guide)
	before := statAllForTest(t, repo, []string{Path, "AGENTS.md"})
	for _, opts := range []HostOptions{{}, {DryRun: true}, {Uninstall: true}, {Uninstall: true, DryRun: true}} {
		changes, err := SetupHost(repo, "codex", opts)
		if err == nil || !strings.Contains(err.Error(), "AGENTS.md is already owned by another host") || len(changes) != 0 {
			t.Errorf("%+v: got %v, %v", opts, changes, err)
		}
	}
	requireSameInodes(t, repo, before)
	if string(hostBytes(t, repo, "AGENTS.md")) != block || string(hostBytes(t, repo, Path)) != guide {
		t.Fatal("changed another host's instructions")
	}
}

func TestHostOwnershipRefusesWrongFileTypes(t *testing.T) {
	t.Parallel()
	for _, name := range []string{".entire", "AGENTS.md", Path} {
		t.Run(name, func(t *testing.T) {
			repo := t.TempDir()
			path := filepath.Join(repo, name)
			want := name + " must be a regular file"
			if name == ".entire" {
				writeFileForTest(t, path, "local file")
				want = ".entire must be a directory"
			} else {
				mkdirAllForTest(t, path)
			}
			if _, err := SetupHost(repo, "codex", HostOptions{}); err == nil || err.Error() != want {
				t.Errorf("got %v, want %q", err, want)
			}
		})
	}
}

func TestHostOwnershipRefusesAliases(t *testing.T) {
	t.Parallel()
	for _, name := range []string{"AGENTS.md", Path, ".entire"} {
		t.Run(name, func(t *testing.T) {
			repo := t.TempDir()
			changeCodex(t, repo, false)
			file := filepath.Join(repo, name)
			if err := os.Rename(file, file+".other"); err != nil {
				t.Fatal(err)
			}
			if err := os.Symlink(filepath.Base(file)+".other", file); err != nil {
				t.Skipf("cannot create symlinks: %v", err)
			}
			for _, remove := range []bool{false, true} {
				if _, err := SetupHost(repo, "codex", HostOptions{Uninstall: remove}); err == nil {
					t.Errorf("followed %s alias", name)
				}
			}
			if hostBytes(t, repo, "AGENTS.md") == nil || hostBytes(t, repo, Path) == nil {
				t.Fatal("removed a linked target")
			}
		})
	}
	t.Run("hard link", func(t *testing.T) {
		repo := t.TempDir()
		changeCodex(t, repo, false)
		if err := os.Link(filepath.Join(repo, Path), filepath.Join(repo, "saved")); err != nil {
			t.Fatal(err)
		}
		if _, err := SetupHost(repo, "codex", HostOptions{Uninstall: true}); err == nil {
			t.Fatal("accepted a hard-linked guide")
		}
	})
}

func TestHostOwnershipRollback(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	root, err := os.OpenRoot(repo)
	if err != nil {
		t.Fatal(err)
	}
	defer root.Close()
	// The instructions changed after planning but before the second write.
	// Undo the guide and its directory without clobbering the new text.
	writeFileForTest(t, filepath.Join(repo, "AGENTS.md"), "Later edit")
	guide, _ := graphRender()
	_, err = applyHostChanges(root, nil, true, HostOptions{},
		hostEdit{Path, nil, []byte(guide)}, hostEdit{"AGENTS.md", nil, []byte(Pointer)})
	if err == nil || !strings.Contains(err.Error(), "AGENTS.md changed") {
		t.Fatalf("expected concurrent change refusal, got %v", err)
	}
	if _, err := root.Stat(".entire"); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("left partial output: %v", err)
	}
	if string(hostBytes(t, repo, "AGENTS.md")) != "Later edit" {
		t.Fatal("overwrote another writer's changes")
	}
}

func TestHostOwnershipRechecksSharedGuide(t *testing.T) {
	t.Parallel()
	for _, remove := range []bool{false, true} {
		repo := t.TempDir()
		path := filepath.Join(repo, Path)
		mkdirAllForTest(t, filepath.Dir(path))
		guide, _ := graphRender()
		writeFileForTest(t, path, guide)
		root, err := os.OpenRoot(repo)
		if err != nil {
			t.Fatal(err)
		}
		defer root.Close()
		dir, err := hostDirectory(root)
		if err != nil {
			t.Fatal(err)
		}
		borrowed := hostEdit{Path, []byte(guide), []byte(guide)}
		if remove {
			if err := os.Remove(path); err != nil {
				t.Fatal(err)
			}
		} else {
			writeFileForTest(t, path, "Changed")
		}
		_, err = applyHostChanges(root, dir, false, HostOptions{}, borrowed,
			hostEdit{"AGENTS.md", nil, []byte(Pointer)})
		if err == nil || !strings.Contains(err.Error(), Path+" changed") || hostBytes(t, repo, "AGENTS.md") != nil {
			t.Fatalf("published a pointer to a changed guide: %v", err)
		}
	}
}
