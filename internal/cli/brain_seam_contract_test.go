package cli

import (
	"bufio"
	"bytes"
	"encoding/json"
	"os/exec"
	"strings"
	"testing"
	"unicode"
)

// Entire Brain reads this provider's output through three surfaces: the
// `version --json` probe, the NDJSON stream (`snapshot`) and the `diff --json`
// envelope. This test pins the fields Brain decodes, by their JSON names, so a
// rename or removal fails here before it reaches a Brain release.
//
// Where each field is read in Brain:
//   - version: identity_revision (entityindex.ProviderIdentity, which rejects
//     a value over 128 bytes or with CR, LF or NUL, and the setup report).
//   - stream header: schema_version (semstore.ValidateSchema: major.minor,
//     major 1), provider, provider_version, identity_revision, repo_key,
//     commit, tree, languages, capabilities, warnings, partial_failures
//     (manifest.SemanticHeader).
//   - stream records: record_type; file path; symbol id, kind, name,
//     qualified_name, file_path, start_line, end_line, signature, language,
//     stable_id_version; relation from_id, to_id, type (semstore.Record); the
//     trailing summary record (semanticSummary).
//   - diff: identity_revision, which must equal the version probe's value,
//     base and head, which must echo the requested revisions, producer_version
//     and files[].path, status and changes[].type, kind, name
//     (entityindex graphResult).
//
// The value of identity_revision is opaque to Brain; only its presence,
// equality across the three surfaces, length and characters are checked.
func TestBrainSeamContract(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Seam Contract Test")
	git(t, repo, "config", "user.email", "seam-contract@example.invalid")
	commit := func(message string) {
		git(t, repo, "add", "-A")
		git(t, repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-q", "-m", message)
	}
	write(t, repo, "lib.go", "package demo\n\nfunc Helper() int { return 2 }\n\nfunc Use() int { return Helper() }\n")
	commit("base")
	write(t, repo, "lib.go", "package demo\n\nfunc Helper(n int) int { return n }\n\nfunc Use() int { return Helper(2) }\n")
	commit("change")
	revParse := func(rev string) string {
		t.Helper()
		out, err := exec.Command("git", "-C", repo, "rev-parse", rev).Output()
		if err != nil {
			t.Fatalf("git rev-parse %s: %v", rev, err)
		}
		return strings.TrimSpace(string(out))
	}
	// Brain passes full commit IDs and requires the envelope to echo them.
	base, head := revParse("HEAD~1"), revParse("HEAD")

	run := func(args ...string) []byte {
		t.Helper()
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{
			Version: "seam-contract",
			Env:     EntireEnv{RepoRoot: repo, PluginDataDir: t.TempDir()},
			Stdout:  &stdout,
			Stderr:  &stderr,
		}, args)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, stderr.String())
		}
		return stdout.Bytes()
	}

	// version --json
	var version map[string]json.RawMessage
	if err := json.Unmarshal(run("version", "--json"), &version); err != nil {
		t.Fatalf("decode version --json: %v", err)
	}
	revision := requireString(t, "version --json", version, "identity_revision")
	checkIdentityRevision(t, revision)

	// snapshot stream
	stream := run("snapshot", "--repo", repo, "--format", "ndjson")
	scanner := bufio.NewScanner(bytes.NewReader(stream))
	scanner.Buffer(make([]byte, 0, 1<<20), 64<<20)
	if !scanner.Scan() {
		t.Fatalf("snapshot wrote no header: %v", scanner.Err())
	}
	var header map[string]json.RawMessage
	if err := json.Unmarshal(scanner.Bytes(), &header); err != nil {
		t.Fatalf("decode stream header: %v", err)
	}
	if got := requireString(t, "stream header", header, "identity_revision"); got != revision {
		t.Fatalf("stream header identity_revision = %q, version --json = %q", got, revision)
	}
	schema := requireString(t, "stream header", header, "schema_version")
	if major, minor, ok := strings.Cut(schema, "."); !ok || major != "1" || minor == "" || strings.Trim(minor, "0123456789") != "" {
		t.Fatalf("stream header schema_version = %q, want 1.<minor>", schema)
	}
	for _, key := range []string{"provider", "provider_version", "repo_key", "commit", "tree"} {
		requireString(t, "stream header", header, key)
	}
	for _, key := range []string{"languages", "capabilities", "warnings", "partial_failures"} {
		requireArray(t, "stream header", header, key)
	}
	recordKeys := map[string][]string{
		"file":     {"path"},
		"symbol":   {"id", "kind", "name", "qualified_name", "file_path", "start_line", "end_line", "signature", "language", "stable_id_version"},
		"relation": {"from_id", "to_id", "type"},
		"summary":  {},
	}
	seen := map[string]bool{}
	for scanner.Scan() {
		var record map[string]json.RawMessage
		if err := json.Unmarshal(scanner.Bytes(), &record); err != nil {
			t.Fatalf("decode stream record %q: %v", scanner.Text(), err)
		}
		kind := requireString(t, "stream record", record, "record_type")
		keys, ok := recordKeys[kind]
		if !ok || seen[kind] {
			continue
		}
		seen[kind] = true
		for _, key := range keys {
			if _, ok := record[key]; !ok {
				t.Fatalf("%s record has no %q: %s", kind, key, scanner.Text())
			}
		}
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}
	for kind := range recordKeys {
		if !seen[kind] {
			t.Fatalf("snapshot wrote no %s record", kind)
		}
	}

	// diff --json
	var envelope map[string]json.RawMessage
	if err := json.Unmarshal(run("diff", "--repo", repo, "--base", base, "--head", head, "--json"), &envelope); err != nil {
		t.Fatalf("decode diff --json: %v", err)
	}
	if got := requireString(t, "diff", envelope, "identity_revision"); got != revision {
		t.Fatalf("diff identity_revision = %q, version --json = %q", got, revision)
	}
	if got := requireString(t, "diff", envelope, "base"); got != base {
		t.Fatalf("diff base = %q, want the requested %q", got, base)
	}
	if got := requireString(t, "diff", envelope, "head"); got != head {
		t.Fatalf("diff head = %q, want the requested %q", got, head)
	}
	requireString(t, "diff", envelope, "producer_version")
	var files []map[string]json.RawMessage
	if err := json.Unmarshal(requireArray(t, "diff", envelope, "files"), &files); err != nil || len(files) == 0 {
		t.Fatalf("diff files = %s, want one changed file (%v)", envelope["files"], err)
	}
	requireString(t, "diff file", files[0], "path")
	requireString(t, "diff file", files[0], "status")
	var changes []map[string]json.RawMessage
	if err := json.Unmarshal(requireArray(t, "diff file", files[0], "changes"), &changes); err != nil || len(changes) == 0 {
		t.Fatalf("diff changes = %s, want the changed function (%v)", files[0]["changes"], err)
	}
	for _, key := range []string{"type", "kind", "name"} {
		requireString(t, "diff change", changes[0], key)
	}
}

// checkIdentityRevision applies the bounds Brain enforces, widened from CR, LF
// and NUL to every control character.
func checkIdentityRevision(t *testing.T, revision string) {
	t.Helper()
	if revision == "" {
		t.Fatal("identity_revision is empty")
	}
	if len(revision) > 128 {
		t.Fatalf("identity_revision is %d bytes, want at most 128: %q", len(revision), revision)
	}
	if strings.IndexFunc(revision, unicode.IsControl) >= 0 {
		t.Fatalf("identity_revision contains a control character: %q", revision)
	}
}

func requireString(t *testing.T, where string, object map[string]json.RawMessage, key string) string {
	t.Helper()
	raw, ok := object[key]
	if !ok {
		t.Fatalf("%s has no %q", where, key)
	}
	var value string
	if err := json.Unmarshal(raw, &value); err != nil {
		t.Fatalf("%s %q = %s, want a string", where, key, raw)
	}
	if value == "" {
		t.Fatalf("%s %q is empty", where, key)
	}
	return value
}

func requireArray(t *testing.T, where string, object map[string]json.RawMessage, key string) json.RawMessage {
	t.Helper()
	raw, ok := object[key]
	if !ok {
		t.Fatalf("%s has no %q", where, key)
	}
	var value []json.RawMessage
	if err := json.Unmarshal(raw, &value); err != nil || value == nil {
		t.Fatalf("%s %q = %s, want an array", where, key, raw)
	}
	return raw
}
