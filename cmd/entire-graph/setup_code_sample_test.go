package main

import (
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/entireio/entire-graph/internal/agentsetup"
)

// The managed-block markers, spelled out so a mistake in the constants under test cannot hide.
const (
	sampleBegin = "<!-- entire-agent:begin -->"
	sampleEnd   = "<!-- entire-agent:end -->"
)

// sampleBlock is a user's documentation of the managed block, with text that differs from the
// real block so a replacement inside the sample would show.
const sampleBlock = sampleBegin + "\n(the managed text goes here)\n" + sampleEnd + "\n"

// runSetup runs `setup` through the real entry point, a re-exec of this test binary's main(),
// against the files on disk.
func runSetup(t *testing.T, repo string) (string, error) {
	t.Helper()
	command := exec.Command(os.Args[0], "setup", "--repo", repo, "--no-claude-hook", "--no-statusline")
	command.Env = append(os.Environ(), runMainEnv+"=1", "HOME="+t.TempDir(), "CLAUDE_CONFIG_DIR="+t.TempDir())
	out, err := command.CombinedOutput()
	return string(out), err
}

func setupRepo(t *testing.T) string {
	t.Helper()
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	return repo
}

func readAll(t *testing.T, repo string) map[string]string {
	t.Helper()
	files := map[string]string{}
	for _, name := range []string{"AGENTS.md", "CLAUDE.md", filepath.Join(".entire", "agent-guide.md")} {
		content, err := os.ReadFile(filepath.Join(repo, name))
		if err != nil {
			if os.IsNotExist(err) {
				continue
			}
			t.Fatal(err)
		}
		files[name] = string(content)
	}
	return files
}

// TestSetupLeavesManagedMarkerSamplesInCodeBlocks is trail #3582's done-when check. A user who
// documents the managed block inside a fenced or indented code sample keeps that sample byte for
// byte, gets a real block outside it (or keeps the real block updated where it already is), and
// a second run changes nothing. Each case runs against AGENTS.md and against CLAUDE.md.
func TestSetupLeavesManagedMarkerSamplesInCodeBlocks(t *testing.T) {
	pointer := agentsetup.Pointer
	stale := sampleBegin + "\nAn older managed text.\n" + sampleEnd + "\n"
	appended := func(user string) (string, string) { return user, user + "\n" + pointer }
	updated := func(before, after string) (string, string) { return before + stale + after, before + pointer + after }

	cases := []struct {
		name string
		// user is the file as the user wrote it; want is the file after setup.
		user, want string
	}{}
	add := func(name string, user, want string) {
		cases = append(cases, struct{ name, user, want string }{name, user, want})
	}

	// The fixture of V_setup_fenced_markers: only a fenced sample, which equals the real block.
	user, want := appended("# Rules\n\nHow the managed block looks:\n\n```md\n" + pointer + "```\n\n## After\n- keep me B\n")
	add("fixture: backtick sample equal to the block", user, want)
	user, want = appended("# Rules\n\n```md\n" + sampleBlock + "```\n\nkeep\n")
	add("backtick fence", user, want)
	user, want = appended("# Rules\n\n~~~\n" + sampleBlock + "~~~\n\nkeep\n")
	add("tilde fence", user, want)
	user, want = appended("# Rules\n\nThe block looks like this:\n\n    " + sampleBegin + "\n    (the managed text goes here)\n    " + sampleEnd + "\n\nkeep\n")
	add("indented code", user, want)
	user, want = appended("# Rules\n\n````md\nA nested sample:\n```md\n" + sampleBlock + "```\n````\n\nkeep\n")
	add("nested fences", user, want)
	user, want = appended("# Rules\n\n- Add the block:\n\n  ```md\n  " + sampleBegin + "\n  (the managed text goes here)\n  " + sampleEnd + "\n  ```\n- keep\n")
	add("fence inside a list item", user, want)
	user, want = appended("# Rules\r\n\r\n```md\r\n" + strings.ReplaceAll(sampleBlock, "\n", "\r\n") + "```\r\n")
	add("crlf backtick fence", user, want)

	user, want = updated("# Rules\n\n```md\n"+sampleBlock+"```\n\n", "\n## After\n- keep me\n")
	add("sample before the real block", user, want)
	user, want = updated("# Rules\n\n", "\n## Example\n\n~~~\n"+sampleBlock+"~~~\n\n## After\n- keep me\n")
	add("sample after the real block", user, want)
	user, want = updated("# Rules\n\n    "+sampleBegin+"\n    "+sampleEnd+"\n\n", "\n- keep me\n")
	add("indented sample before the real block", user, want)
	user, want = updated("# Before\n- keep me A\n\n", "\n## After\n- keep me B\n")
	add("control: user sections around a real block survive", user, want)
	user, want = appended("# Rules\n\nNo sample here.\n")
	add("control: no markers at all", user, want)

	for _, file := range []string{"AGENTS.md", "CLAUDE.md"} {
		for _, tc := range cases {
			t.Run(file+"/"+tc.name, func(t *testing.T) {
				repo := setupRepo(t)
				path := filepath.Join(repo, file)
				if err := os.WriteFile(path, []byte(tc.user), 0o644); err != nil {
					t.Fatal(err)
				}
				if out, err := runSetup(t, repo); err != nil {
					t.Fatalf("setup failed: %v\n%s", err, out)
				}
				got, err := os.ReadFile(path)
				if err != nil {
					t.Fatal(err)
				}
				if string(got) != tc.want {
					t.Fatalf("%s after setup:\n got: %q\nwant: %q", file, got, tc.want)
				}

				first := readAll(t, repo)
				if out, err := runSetup(t, repo); err != nil {
					t.Fatalf("second setup failed: %v\n%s", err, out)
				}
				second := readAll(t, repo)
				for name, content := range first {
					if second[name] != content {
						t.Fatalf("second setup changed %s:\nbefore: %q\n after: %q", name, content, second[name])
					}
				}
			})
		}
	}
}

// TestSetupStillRefusesUnsafeManagedMarkers keeps the refusals: a lone marker outside code is
// refused as before, and a marker inside a fence that is never closed, where setup cannot tell a
// sample from the block, is refused rather than replaced. A refused run writes nothing.
func TestSetupStillRefusesUnsafeManagedMarkers(t *testing.T) {
	cases := []struct{ name, user, want string }{
		{"lone begin marker", "# Rules\n\n" + sampleBegin + "\nkeep\n", "malformed Entire agent managed markers"},
		{"lone end marker beside a fenced sample", "```\n" + sampleBlock + "```\n\n" + sampleEnd + "\n", "malformed Entire agent managed markers"},
		{"marker inside an unclosed fence", "# Rules\n\n```md\n" + sampleBlock + "\nkeep\n", "never closed"},
		{"unclosed tilde fence after a sample", "~~~\n" + sampleBlock + "~~~\n\n~~~\nopen\n", "never closed"},
	}
	for _, file := range []string{"AGENTS.md", "CLAUDE.md"} {
		for _, tc := range cases {
			t.Run(file+"/"+tc.name, func(t *testing.T) {
				repo := setupRepo(t)
				path := filepath.Join(repo, file)
				if err := os.WriteFile(path, []byte(tc.user), 0o644); err != nil {
					t.Fatal(err)
				}
				out, err := runSetup(t, repo)
				if err == nil || !strings.Contains(out, tc.want) {
					t.Fatalf("setup did not refuse with %q: %v\n%s", tc.want, err, out)
				}
				got, readErr := os.ReadFile(path)
				if readErr != nil {
					t.Fatal(readErr)
				}
				if string(got) != tc.user {
					t.Fatalf("a refused setup changed %s:\n%q", file, got)
				}
				if files := readAll(t, repo); len(files) != 1 {
					t.Fatalf("a refused setup wrote other files: %v", files)
				}
			})
		}
	}
}

// TestSetupLeavesLegacyMarkerSamplesInCodeBlocks: the migration that removes a legacy
// per-product block must not delete a fenced sample of one.
func TestSetupLeavesLegacyMarkerSamplesInCodeBlocks(t *testing.T) {
	for _, file := range []string{"AGENTS.md", "CLAUDE.md"} {
		t.Run(file, func(t *testing.T) {
			repo := setupRepo(t)
			user := "# Rules\n\n```md\n<!-- entire-graph:begin -->\nold graph block\n<!-- entire-graph:end -->\n```\n"
			path := filepath.Join(repo, file)
			if err := os.WriteFile(path, []byte(user), 0o644); err != nil {
				t.Fatal(err)
			}
			if out, err := runSetup(t, repo); err != nil {
				t.Fatalf("setup failed: %v\n%s", err, out)
			}
			got, err := os.ReadFile(path)
			if err != nil {
				t.Fatal(err)
			}
			if want := user + "\n" + agentsetup.Pointer; string(got) != want {
				t.Fatalf("%s after setup:\n got: %q\nwant: %q", file, got, want)
			}
		})
	}
}
