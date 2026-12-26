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

// Surfaces of this provider's output that Entire Brain decodes.
const (
	seamVersion = "version --json"
	seamHeader  = "stream header"
	seamRecord  = "stream record"
	seamDiff    = "diff --json"
)

// brainSeamField is one field Entire Brain reads from this provider. path is
// dotted; a segment ending in "[]" descends into every element of that array.
// The row holds when at least one value at path in the fixture's output has
// the JSON kind given and is not empty (a non-empty string, a non-zero number,
// a non-null array or object). A row the fixture does not produce fails.
type brainSeamField struct {
	surface string
	record  string // record_type, for seamRecord rows only
	path    string
	kind    string // "string", "number", "array" or "object"
	reader  string // where Brain reads it: file and symbol
}

// brainSeamFields lists every field Entire Brain decodes from this provider's
// `version --json`, NDJSON stream (header, file, symbol and relation records,
// trailing summary) and `diff --json` envelope.
//
// The rows come from every place Brain (default branch, 22e5bdfa9ea6) runs this
// provider for those surfaces. The places were found from Brain's provider
// runner calls (runner.Run with a "graph" argument), followed to their callers
// and checked against a literal search for each sub-command name. Each call
// site, its decoder and the fields it reads:
//
//   - graph version --json: internal/entityindex/identity.go ProviderIdentity
//     (called by the entities backfill, show, view-load, refresh and migrate
//     paths) decodes identity_revision.
//   - graph version --json: internal/cli/setup_ui.go setupGraphProviderFacts
//     (called by detectSetupFacts) decodes provider, version and
//     identity_revision. When provider is empty, setup reports Graph as absent.
//   - graph version, without --json: internal/cli/host_cli.go
//     semanticProviderOnHost (read by status_render.go and agent_surface.go)
//     reads only the exit status, so there is no field to pin.
//   - graph diff --json: internal/entityindex/graphdiff.go diffCommit (called by
//     DiffCommit and the entity-index build's indexCommit) decodes graphResult,
//     graphFileChange and graphEntityChange (through ParseDiff and
//     entityDeltaFrom), and each warning through isUnsupportedMetadataWarning.
//   - graph snapshot --format ndjson: internal/cli/legacy_stream_fixture_test.go
//     streamSemanticSnapshot pipes it through internal/cli/semantic_stream.go
//     scanSemanticStream. That decodes the header as manifest.SemanticHeader,
//     each record as semstore.Record (with Evidence), warnings and partial
//     failures as manifest.SemanticWarning, and the summary as semanticSummary
//     (stats.completeness_level through CompletenessLevelFromStats). Brain runs
//     this only from its tests (migration and compatibility fixtures). Its production
//     index reads the same header through `graph store` and `graph index`
//     (GraphStoreDescriptor.header, the SnapshotHeader this stream writes),
//     and reads records from the store. Those commands are outside this test.
//
// Brain runs no `symbols` or `edges` command, and no diff variant other than
// `graph diff`.
//
// Decoded by Brain but deliberately not rows:
//   - header repo_root: scanSemanticStream blanks it right after decoding.
//   - header language_tiers: the provider carries it in the summary (a row).
//   - summary schema_version, provider, provider_version, capabilities,
//     profile, relation_set, skipped_relation_families, profile_limits:
//     mergeSemanticSummary uses them only when the summary has them; the
//     provider carries them in the header, where they are rows.
//   - semstore.Record score: set by Brain's own search, not by the stream.
//   - semstore.Record fields of another record type (for example path on a
//     relation): the provider does not emit them there.
//   - SemanticWarning path and effect: Brain's own keys; the provider's are
//     file_path and effect_on_semantic_completeness (rows). Header warning and
//     partial-failure entries are the same type as the summary's, which the
//     provider fills; the header's lists stay empty by design.
//   - external records: Brain keeps them verbatim without decoding.
var brainSeamFields = func() []brainSeamField {
	const (
		identity = "internal/entityindex/identity.go ProviderIdentity"
		setup    = "internal/cli/setup_ui.go setupGraphProviderFacts"
		header   = "internal/cli/internal/manifest/manifest.go SemanticHeader (scanSemanticStream)"
		record   = "internal/cli/internal/semstore/record.go Record (scanSemanticStream)"
		evidence = "internal/cli/internal/semstore/record.go Evidence"
		summary  = "internal/cli/semantic_stream.go semanticSummary (mergeSemanticSummary)"
		warning  = "internal/cli/internal/manifest/manifest.go SemanticWarning.UnmarshalJSON"
		envelope = "internal/entityindex/graphdiff.go graphResult (diffCommit, ParseDiff)"
		fileDiff = "internal/entityindex/graphdiff.go graphFileChange (entityDeltaFrom)"
		change   = "internal/entityindex/graphdiff.go graphEntityChange (entityDeltaFrom)"
		diffWarn = "internal/entityindex/graphdiff.go isUnsupportedMetadataWarning"
	)
	rows := []brainSeamField{
		{seamVersion, "", "identity_revision", "string", identity + ", " + setup},
		{seamVersion, "", "provider", "string", setup},
		{seamVersion, "", "version", "string", setup},
	}
	for _, f := range [][2]string{
		{"schema_version", "string"}, {"provider", "string"}, {"provider_version", "string"},
		{"identity_revision", "string"}, {"repo_key", "string"}, {"commit", "string"}, {"tree", "string"},
		{"languages", "array"}, {"capabilities", "array"}, {"warnings", "array"}, {"partial_failures", "array"},
		{"profile", "string"}, {"relation_set", "array"}, {"skipped_relation_families", "array"},
		{"completeness", "object"}, {"profile_limits", "object"}, {"stats", "object"},
	} {
		rows = append(rows, brainSeamField{seamHeader, "", f[0], f[1], header})
	}
	add := func(recordType, reader string, fields ...[2]string) {
		for _, f := range fields {
			rows = append(rows, brainSeamField{seamRecord, recordType, f[0], f[1], reader})
		}
	}
	add("file", record,
		[2]string{"record_type", "string"}, [2]string{"id", "string"}, [2]string{"path", "string"},
		[2]string{"language", "string"}, [2]string{"bytes", "number"}, [2]string{"blob", "string"})
	add("symbol", record,
		[2]string{"record_type", "string"}, [2]string{"id", "string"}, [2]string{"kind", "string"},
		[2]string{"name", "string"}, [2]string{"qualified_name", "string"}, [2]string{"file_path", "string"},
		[2]string{"start_line", "number"}, [2]string{"end_line", "number"}, [2]string{"signature", "string"},
		[2]string{"language", "string"}, [2]string{"stable_id_version", "string"},
		[2]string{"container_id", "string"}, [2]string{"body_hash", "string"})
	add("relation", record,
		[2]string{"record_type", "string"}, [2]string{"from_id", "string"}, [2]string{"to_id", "string"},
		[2]string{"type", "string"}, [2]string{"confidence", "number"}, [2]string{"reason", "string"},
		[2]string{"warning_codes", "array"}, [2]string{"relation_scope", "string"},
		[2]string{"resolution", "string"}, [2]string{"target_kind", "string"},
		[2]string{"evidence", "array"}, [2]string{"evidence_dropped", "number"},
		[2]string{"provenance", "string"})
	add("relation", evidence,
		[2]string{"evidence[].kind", "string"}, [2]string{"evidence[].file_path", "string"},
		[2]string{"evidence[].start_line", "number"}, [2]string{"evidence[].end_line", "number"},
		[2]string{"evidence[].detail", "string"})
	add("summary", summary,
		[2]string{"record_type", "string"}, [2]string{"languages", "array"},
		[2]string{"language_tiers", "object"}, [2]string{"warnings", "array"},
		[2]string{"partial_failures", "array"}, [2]string{"completeness", "object"},
		[2]string{"stats", "object"})
	add("summary", "internal/cli/internal/semstore/record.go CompletenessLevelFromStats",
		[2]string{"stats.completeness_level", "string"})
	add("summary", warning,
		[2]string{"partial_failures[].code", "string"}, [2]string{"partial_failures[].severity", "string"},
		[2]string{"partial_failures[].file_path", "string"}, [2]string{"partial_failures[].language", "string"},
		[2]string{"partial_failures[].effect_on_semantic_completeness", "string"},
		[2]string{"partial_failures[].detail", "string"})
	for _, f := range [][3]string{
		{"identity_revision", "string", envelope}, {"producer_version", "string", envelope},
		{"base", "string", envelope}, {"head", "string", envelope},
		{"warnings", "array", envelope}, {"warnings[].code", "string", diffWarn},
		{"warnings[].severity", "string", diffWarn}, {"warnings[].file_path", "string", diffWarn},
		{"files", "array", envelope},
		{"files[].path", "string", fileDiff}, {"files[].old_path", "string", fileDiff},
		{"files[].status", "string", fileDiff}, {"files[].changes", "array", fileDiff},
		{"files[].changes[].type", "string", change}, {"files[].changes[].kind", "string", change},
		{"files[].changes[].name", "string", change}, {"files[].changes[].old_name", "string", change},
		{"files[].changes[].new_name", "string", change},
		{"files[].changes[].old_signature", "string", change},
		{"files[].changes[].new_signature", "string", change},
		{"files[].changes[].old_path", "string", change}, {"files[].changes[].new_path", "string", change},
		{"files[].changes[].before_start_line", "number", change},
		{"files[].changes[].after_start_line", "number", change},
	} {
		rows = append(rows, brainSeamField{seamDiff, "", f[0], f[1], f[2]})
	}
	return rows
}()

// TestBrainSeamContract pins every field in brainSeamFields, by its JSON name
// and kind, on output this test produces from a fixture built to make each one
// appear, so a rename or removal fails here before it reaches a Brain release.
// It also checks identity_revision: present, equal in version --json, the
// stream header and diff --json, at most 128 bytes and free of control
// characters. Its value is opaque to Brain and is not checked further.
func TestBrainSeamContract(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init", "-q")
	git(t, repo, "config", "user.name", "Seam Contract Test")
	git(t, repo, "config", "user.email", "seam-contract@example.invalid")
	commit := func(message string) {
		git(t, repo, "add", "-A")
		git(t, repo, "-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "commit", "-q", "-m", message)
	}
	// Base: a method in a type (container_id), a parameter forwarding with
	// more arguments than the evidence cap (evidence_dropped), and a manifest
	// that does not parse (a partial failure that names its language).
	write(t, repo, "lib.go", "package demo\n\nfunc Helper() int { return 2 }\n\nfunc Use() int { return Helper() }\n\nfunc Old() {}\n")
	write(t, repo, "a/shape.go", "package demo\n\ntype Shape struct{}\n\nfunc (Shape) Area() int { return 0 }\n")
	write(t, repo, "forward.go", "package demo\n\nfunc Sink(a, b, c, d, e, f, g, h, i int) int { return a }\n\n"+
		"func Forward(a, b, c, d, e, f, g, h, i int) int {\n\treturn Sink(i, h, g, f, e, d, c, b, a)\n}\n")
	write(t, repo, "package.json", "{\"name\": \n")
	commit("base")
	// Change: a signature change (old_signature, new_signature) on shifted
	// lines (before_start_line, after_start_line), a rename (old_name,
	// new_name), a moved file (old_path, new_path) and a new file no parser
	// supports (a diff warning).
	write(t, repo, "lib.go", "package demo\n\n// Helper doubles.\n\nfunc Helper(n int) int { return n }\n\nfunc Use() int { return Helper(2) }\n\nfunc New() {}\n")
	write(t, repo, "b/shape.go", "package demo\n\ntype Shape struct{}\n\nfunc (Shape) Area() int { return 0 }\n")
	git(t, repo, "rm", "-q", "a/shape.go")
	write(t, repo, "notes.xyz", "notes\n")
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
	decode := func(where string, data []byte) map[string]any {
		t.Helper()
		var object map[string]any
		if err := json.Unmarshal(data, &object); err != nil {
			t.Fatalf("decode %s: %v", where, err)
		}
		return object
	}

	outputs := map[string][]any{} // surface (and record type) -> decoded objects
	version := decode(seamVersion, run("version", "--json"))
	outputs[seamVersion] = []any{version}

	scanner := bufio.NewScanner(bytes.NewReader(run("snapshot", "--repo", repo, "--format", "ndjson")))
	scanner.Buffer(make([]byte, 0, 1<<20), 64<<20)
	if !scanner.Scan() {
		t.Fatalf("snapshot wrote no header: %v", scanner.Err())
	}
	header := decode(seamHeader, scanner.Bytes())
	outputs[seamHeader] = []any{header}
	for scanner.Scan() {
		record := decode("stream record", scanner.Bytes())
		recordType, _ := record["record_type"].(string)
		key := seamRecord + " " + recordType
		outputs[key] = append(outputs[key], record)
	}
	if err := scanner.Err(); err != nil {
		t.Fatal(err)
	}

	envelope := decode(seamDiff, run("diff", "--repo", repo, "--base", base, "--head", head, "--json"))
	outputs[seamDiff] = []any{envelope}

	for _, row := range brainSeamFields {
		key, where := row.surface, row.surface
		if row.surface == seamRecord {
			key = seamRecord + " " + row.record
			where = row.record + " record"
		}
		if !seamFieldPresent(outputs[key], row.path, row.kind) {
			t.Errorf("%s: no %s field %q in the fixture's output; Entire Brain reads it in %s", where, row.kind, row.path, row.reader)
		}
	}

	revision, _ := version["identity_revision"].(string)
	checkIdentityRevision(t, revision)
	for where, object := range map[string]map[string]any{seamHeader: header, seamDiff: envelope} {
		if got, _ := object["identity_revision"].(string); got != revision {
			t.Errorf("%s identity_revision = %q, version --json = %q", where, got, revision)
		}
	}
	schema, _ := header["schema_version"].(string)
	if major, minor, ok := strings.Cut(schema, "."); !ok || major != "1" || minor == "" || strings.Trim(minor, "0123456789") != "" {
		t.Errorf("stream header schema_version = %q, want 1.<minor>", schema)
	}
	if got, _ := envelope["base"].(string); got != base {
		t.Errorf("diff base = %q, want the requested %q", got, base)
	}
	if got, _ := envelope["head"].(string); got != head {
		t.Errorf("diff head = %q, want the requested %q", got, head)
	}
}

// seamFieldPresent reports whether some value at path, in any of objects, has
// the JSON kind given and is not empty.
func seamFieldPresent(objects []any, path, kind string) bool {
	values := objects
	for _, segment := range strings.Split(path, ".") {
		name, each := strings.CutSuffix(segment, "[]")
		var next []any
		for _, value := range values {
			object, ok := value.(map[string]any)
			if !ok {
				continue
			}
			field, ok := object[name]
			if !ok {
				continue
			}
			if !each {
				next = append(next, field)
			} else if elements, ok := field.([]any); ok {
				next = append(next, elements...)
			}
		}
		values = next
	}
	for _, value := range values {
		switch v := value.(type) {
		case string:
			if kind == "string" && v != "" {
				return true
			}
		case float64:
			if kind == "number" && v != 0 {
				return true
			}
		case []any:
			if kind == "array" {
				return true
			}
		case map[string]any:
			if kind == "object" {
				return true
			}
		}
	}
	return false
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
