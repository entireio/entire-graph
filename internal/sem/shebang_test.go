package sem

import (
	"fmt"
	"runtime"
	"strings"
	"testing"
)

// Count at the provider boundary. Merely checking which records survive
// would miss a prefix probe for every discarded file, twice on index.
func TestEmptyUnknownFilesNeedNoReads(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)
	const unknown = 64
	for i := range unknown {
		name := fmt.Sprintf("data/%02d.unmapped", i)
		if runtime.GOOS != "windows" {
			switch i {
			case 0:
				name = "data/line\nbreak.unmapped"
			case 1:
				name += "\r"
			}
		}
		writeFile(t, repo, name, "")
	}
	writeFile(t, repo, "empty", "")
	writeFile(t, repo, "unsupported.for", "")
	writeFile(t, repo, "empty.py", "")
	writeFile(t, repo, "main.py", "def run():\n    return 1\n")
	// An unfamiliar suffix and mode 0644 do not rule out a script.
	const script = "#!/usr/bin/env python3\ndef tool():\n    return 2\n"
	writeFile(t, repo, "tool.unmapped", script)
	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "empty and routed files")
	// The two views must each trust their own listing.
	writeFile(t, repo, "tool.unmapped", "")
	writeFile(t, repo, "empty", script)

	for _, tc := range []struct {
		name, scriptPath string
		worktree         bool
	}{
		{"committed", "tool.unmapped", false},
		{"worktree", "empty", true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			sc, err := prepareSource(t.Context(), repo, ProviderSnapshotOptions{Worktree: tc.worktree})
			if err != nil {
				t.Fatal(err)
			}
			defer sc.close()
			if len(sc.paths) != unknown+5 {
				t.Fatalf("listing lost paths: %v", sc.paths)
			}
			read, prefix := sc.read, sc.readPrefix
			var reads, probes int
			sc.read = func(path string) (string, bool) {
				reads++
				return read(path)
			}
			sc.readPrefix = func(path string, limit int) (string, bool) {
				probes++
				return prefix(path, limit)
			}
			for i, path := range sc.paths {
				reads, probes = 0, 0
				got := readProviderFile(t.Context(), sc, profileSpec{}, 1024, i, path, true)
				switch path {
				case "empty.py", "main.py", tc.scriptPath:
					if got.file == nil || got.language != "Python" || reads != 1 || len(got.failures) != 0 {
						t.Fatalf("%s: file=%v reads=%d failures=%v", path, got.file, reads, got.failures)
					}
					if path == tc.scriptPath && (probes != 1 || !shebangRouted(sc, path)) {
						t.Fatal("script must be recognised by both snapshot and skip report")
					}
				default:
					if got.file != nil || shebangRouted(sc, path) || reads != 0 || probes != 0 {
						t.Fatalf("%s: file=%v reads=%d prefix probes=%d", path, got.file, reads, probes)
					}
					if path == "unsupported.for" {
						if len(got.failures) != 1 || got.failures[0].Code != "E_UNSUPPORTED_LANGUAGE" {
							t.Fatalf("unsupported file lost its diagnostic: %v", got.failures)
						}
					} else if len(got.failures) != 0 {
						t.Fatalf("unexpected failure for %s: %v", path, got.failures)
					}
				}
			}
			// The rollback engine performs an extra pass when a commands
			// table registers a handler. It must still count the handler.
			var emptyReads int
			sc.read = func(path string) (string, bool) {
				if sc.emptyFiles[path] {
					emptyReads++
				}
				return read(path)
			}
			counts, err := registrationCandidateCounts(t.Context(), sc, resolveProfile(ProfileFull), 1024, 1, map[string][]string{"run": {"start"}})
			if err != nil || counts["run"] != 1 || emptyReads != 0 {
				t.Fatalf("handler counts=%v empty reads=%d err=%v", counts, emptyReads, err)
			}
		})
	}
	report, err := CommittedSkipReport(t.Context(), repo, "", ProviderSnapshotOptions{}, nil)
	if err != nil || report.Total != unknown+1 || report.ByReason[SkipUnrecognizedExtension] != unknown+1 {
		t.Fatalf("skip report=%+v err=%v", report, err)
	}
}

func TestFilesystemWalkReportsEmptyFilesBeforeReading(t *testing.T) {
	// A plain directory uses the same preflight as a Git worktree whose
	// mount points require the filesystem walk. A check inside the prefix
	// reader would be too late for the mount-aware reader.
	repo := t.TempDir()
	writeFile(t, repo, "dir/empty.unmapped", "")
	writeFile(t, repo, "dir/tool.unmapped", "#!/bin/sh\nexit 0\n")
	sc, err := prepareSource(t.Context(), repo, ProviderSnapshotOptions{Worktree: true})
	if err != nil {
		t.Fatal(err)
	}
	defer sc.close()
	if len(sc.paths) != 2 || !sc.emptyFiles["dir/empty.unmapped"] || sc.emptyFiles["dir/tool.unmapped"] {
		t.Fatalf("paths=%v empty=%v", sc.paths, sc.emptyFiles)
	}
	var probes []string
	prefix := sc.readPrefix
	sc.readPrefix = func(path string, limit int) (string, bool) {
		probes = append(probes, path)
		return prefix(path, limit)
	}
	if shebangRouted(sc, "dir/empty.unmapped") || !shebangRouted(sc, "dir/tool.unmapped") ||
		len(probes) != 1 || probes[0] != "dir/tool.unmapped" {
		t.Fatalf("unexpected script routing or probes: %v", probes)
	}
}

func TestLanguageForShebang(t *testing.T) {
	cases := []struct {
		name    string
		content string
		want    string
		ok      bool
	}{
		{"env bash", "#!/usr/bin/env bash\nset -e\n", "Bash", true},
		{"direct bash", "#!/bin/bash\n", "Bash", true},
		{"posix sh", "#!/bin/sh\n", "Bash", true},
		{"zsh", "#!/usr/bin/env zsh\n", "Zsh", true},
		{"python", "#!/usr/bin/python\n", "Python", true},
		{"versioned python", "#!/usr/bin/env python3\n", "Python", true},
		{"dotted versioned python", "#!/usr/bin/python2.7\n", "Python", true},
		{"perl with flag", "#!/usr/bin/perl -w\n", "Perl", true},
		{"ruby", "#!/usr/bin/env ruby\n", "Ruby", true},
		{"node", "#!/usr/bin/env node\n", "JavaScript", true},
		{"env split-string", "#!/usr/bin/env -S node --harmony\n", "JavaScript", true},
		{"env with assignment", "#!/usr/bin/env FOO=bar bash\n", "Bash", true},
		{"crlf line ending", "#!/usr/bin/env bash\r\necho hi\r\n", "Bash", true},
		{"no trailing newline", "#!/bin/bash", "Bash", true},
		{"unknown interpreter", "#!/usr/bin/env fish\n", "", false},
		{"bare env", "#!/usr/bin/env\n", "", false},
		{"no shebang", "echo hello\n", "", false},
		{"empty", "", "", false},
		{"binary with shebang prefix", "#!/usr/bin/env bash\n\x00\x01\x02", "", false},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			spec, ok := languageForShebang(tc.content)
			if ok != tc.ok {
				t.Fatalf("languageForShebang(%q) ok = %v, want %v", tc.content, ok, tc.ok)
			}
			if spec.language != tc.want {
				t.Fatalf("languageForShebang(%q) language = %q, want %q", tc.content, spec.language, tc.want)
			}
			if tc.ok && spec.grammar == nil {
				t.Fatalf("languageForShebang(%q) returned spec without grammar", tc.content)
			}
		})
	}
}

// TestSnapshotRoutesExtensionlessShebangScripts is the regression test for the
// pyenv-style discovery gap: extensionless executables (libexec/pyenv-which and
// friends) were dropped at the parse stage because language routing was
// extension-only, so repositories whose commands are bare shebang scripts
// produced zero file records for them.
func TestSnapshotRoutesExtensionlessShebangScripts(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "libexec/mytool-which", `#!/usr/bin/env bash
set -e

resolve_link() {
  readlink "$1"
}

can_use_cache() {
  [ -d "$CACHE_DIR" ]
}

resolve_link "$0"
`)
	writeFile(t, repo, "bin/pytool", `#!/usr/bin/env python3
def resolve_target(name):
    return name.strip()

if __name__ == "__main__":
    resolve_target("x")
`)
	// Binary file with no extension: the null-byte guard must keep it out.
	writeFile(t, repo, "bin/blob", "\x7fELF\x00\x00\x00\x01binary\x00payload")
	// Skip rules still apply: vendored trees stay skipped even when their
	// files are legitimate shebang scripts.
	writeFile(t, repo, "node_modules/pkg/cli", "#!/usr/bin/env bash\nvendored_fn() { true; }\n")

	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}

	filesByPath := map[string]FileRecord{}
	for _, file := range snapshot.Files {
		filesByPath[file.Path] = file
	}

	shellFile, ok := filesByPath["libexec/mytool-which"]
	if !ok {
		t.Fatalf("extensionless bash script missing from snapshot files: %#v", snapshot.Files)
	}
	if shellFile.Language != "Bash" {
		t.Fatalf("libexec/mytool-which language = %q, want Bash", shellFile.Language)
	}
	for _, want := range []string{"resolve_link", "can_use_cache"} {
		if !fileHasSymbolNamed(snapshot, "libexec/mytool-which", want) {
			t.Fatalf("missing bash function symbol %q for libexec/mytool-which; symbols: %v", want, symbolNamesForPath(snapshot, "libexec/mytool-which"))
		}
	}

	pyFile, ok := filesByPath["bin/pytool"]
	if !ok {
		t.Fatalf("extensionless python script missing from snapshot files: %#v", snapshot.Files)
	}
	if pyFile.Language != "Python" {
		t.Fatalf("bin/pytool language = %q, want Python", pyFile.Language)
	}
	if !fileHasSymbolNamed(snapshot, "bin/pytool", "resolve_target") {
		t.Fatalf("missing python function symbol resolve_target for bin/pytool; symbols: %v", symbolNamesForPath(snapshot, "bin/pytool"))
	}

	if _, ok := filesByPath["bin/blob"]; ok {
		t.Fatalf("binary file bin/blob must not be inventoried")
	}
	if _, ok := filesByPath["node_modules/pkg/cli"]; ok {
		t.Fatalf("vendored node_modules script must stay skipped")
	}
}

// TestSnapshotRoutesOversizedCommittedShebangScriptsByCapturedPrefix
// reproduces two trail findings: a committed, extensionless shebang script
// that is ALSO oversized cannot satisfy the ordinary bounded prefix read at
// all (Git blob reads are all-or-nothing, so the git-tree source's
// readPrefix has to fully read the blob first), so routing used to fail
// before the oversize registry was ever consulted and the file vanished
// with no file record and no partial failure. It must instead be routed
// from the prefix already captured for free while streaming the blob's
// digest, and reported as E_FILE_TOO_LARGE like any other oversized file.
func TestSnapshotRoutesOversizedCommittedShebangScriptsByCapturedPrefix(t *testing.T) {
	repo := t.TempDir()
	initRepo(t, repo)

	// Longer than shebangSniffLimit so the language check never reaches the
	// zero-filled padding writeSparseFile adds beyond this header, and small
	// enough to stay well under the oversize cap chosen below.
	header := "#!/usr/bin/env bash\n" + strings.Repeat("# padding line to clear the shebang sniff window\n", 30)
	if len(header) <= shebangSniffLimit {
		t.Fatalf("fixture header is %d bytes, want more than shebangSniffLimit (%d)", len(header), shebangSniffLimit)
	}
	const maxParseBytes = 2048
	const totalSize = maxParseBytes * 4
	if len(header) >= maxParseBytes {
		t.Fatalf("fixture header is %d bytes, want under maxParseBytes (%d)", len(header), maxParseBytes)
	}

	const batchSafePath = "bin/pytool-big"
	writeSparseFile(t, repo, batchSafePath, totalSize, header)

	const newlinePath = "bin/py\ntool-big"
	if runtime.GOOS != "windows" {
		writeSparseFile(t, repo, newlinePath, totalSize, header)
	}

	git(t, repo, "add", ".")
	git(t, repo, "commit", "-m", "oversized extensionless shebang scripts")

	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test-version", ProviderSnapshotOptions{MaxParseBytes: maxParseBytes})
	if err != nil {
		t.Fatal(err)
	}

	filesByPath := map[string]FileRecord{}
	for _, file := range snapshot.Files {
		filesByPath[file.Path] = file
	}
	failuresByPath := map[string]PartialFailure{}
	for _, failure := range snapshot.Header.PartialFailures {
		failuresByPath[failure.FilePath] = failure
	}

	paths := []string{batchSafePath}
	if runtime.GOOS != "windows" {
		paths = append(paths, newlinePath)
	}
	for _, path := range paths {
		file, ok := filesByPath[path]
		if !ok {
			t.Fatalf("oversized shebang script %q missing from snapshot files (silently dropped): %#v", path, snapshot.Files)
		}
		if file.Language != "Bash" {
			t.Fatalf("oversized shebang script %q language = %q, want Bash", path, file.Language)
		}
		failure, ok := failuresByPath[path]
		if !ok || failure.Code != "E_FILE_TOO_LARGE" {
			t.Fatalf("oversized shebang script %q partial failure = %#v (ok=%v), want E_FILE_TOO_LARGE", path, failure, ok)
		}
	}
}

func TestProcessProviderFileDoesNotRestreamKnownOversizedShebang(t *testing.T) {
	const path = "bin/large-script"
	reads := 0
	read := func(string) (string, bool) {
		reads++
		return "", false
	}
	source := sourceContext{
		key:  "test-repo",
		read: read,
		readPrefix: func(path string, limit int) (string, bool) {
			return read(path)
		},
		oversize: func(string) (oversizeFile, bool) {
			return oversizeFile{
				Bytes:  8192,
				Hash:   "sha256:test",
				Lines:  2,
				Prefix: "#!/usr/bin/env bash\necho ok\n",
			}, true
		},
	}

	result := processProviderFile(t.Context(), source, profileSpec{}, 1024, 0, path)
	if result.file == nil || result.file.Language != "Bash" {
		t.Fatalf("oversized shebang result = %#v, want Bash file record", result)
	}
	if reads != 1 {
		t.Fatalf("oversized shebang content reads = %d, want 1 streamed refusal", reads)
	}
}

func TestSnapshotPreservesWorkingTreeShebangLanguageWhenOversized(t *testing.T) {
	const path = "large-worktree-script"
	source := sourceContext{
		key: "test-repo",
		read: func(string) (string, bool) {
			return "", false
		},
		readPrefix: func(string, int) (string, bool) {
			return "#!/usr/bin/env bash\necho ok\n", true
		},
		// Worktree oversize records intentionally retain no content prefix:
		// routing already obtained one through the bounded filesystem read above.
		oversize: func(string) (oversizeFile, bool) {
			return oversizeFile{Bytes: 8192, Hash: "sha256:test", Lines: 2}, true
		},
	}

	result := processProviderFile(t.Context(), source, profileSpec{}, 2048, 0, path)
	if result.file == nil || result.file.Language != "Bash" {
		t.Fatalf("oversized working-tree shebang result = %#v, want Bash file record", result)
	}
	if len(result.failures) != 1 || result.failures[0].Code != "E_FILE_TOO_LARGE" {
		t.Fatalf("oversized working-tree shebang failures = %#v, want E_FILE_TOO_LARGE", result.failures)
	}
}

func TestFallbackOversizeRegistryConsumesCachedPrefix(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	const path = "odd\nscript"
	content := "#!/usr/bin/env bash\n" + strings.Repeat("echo oversized\n", 256)
	blob := gitObjectInputOutput(t, repo, content, "hash-object", "-w", "--stdin")
	tree := gitObjectInputOutput(t, repo, "100644 blob "+blob+"\t"+path+string(byte(0)), "mktree", "-z")
	commit := gitObjectInputOutput(
		t, repo, "", "-c", "user.name=Entire Graph Test", "-c", "user.email=graph@example.com",
		"commit-tree", tree, "-m", "oversized shebang",
	)

	registry := newFallbackOversizeRegistry(repo, commit, 128)
	registry.note(path)
	first, ok := registry.lookup(t.Context(), path)
	if !ok || !strings.HasPrefix(first.Prefix, "#!/usr/bin/env bash") {
		t.Fatalf("first fallback oversize lookup = %#v (ok=%v), want captured shebang prefix", first, ok)
	}
	if cached := registry.resolved[path]; cached == nil || cached.Prefix != "" || cached.Hash == "" {
		t.Fatalf("cached fallback oversize record = %#v, want metadata with consumed Prefix", cached)
	}
	second, ok := registry.lookup(t.Context(), path)
	if !ok || second.Prefix != "" || second.Hash != first.Hash || second.Bytes != first.Bytes {
		t.Fatalf("second fallback oversize lookup = %#v (ok=%v), want cached metadata without Prefix", second, ok)
	}
}

func fileHasSymbolNamed(snapshot ProviderSnapshot, path, name string) bool {
	for _, symbol := range snapshot.Symbols {
		if symbol.FilePath == path && symbol.Name == name {
			return true
		}
	}
	return false
}

func symbolNamesForPath(snapshot ProviderSnapshot, path string) []string {
	var names []string
	for _, symbol := range snapshot.Symbols {
		if symbol.FilePath == path {
			names = append(names, symbol.Name)
		}
	}
	return names
}
