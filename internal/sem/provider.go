package sem

import (
	"bufio"
	"bytes"
	"container/heap"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"hash/fnv"
	"io"
	"io/fs"
	"iter"
	"maps"
	"math"
	"os"
	"path"
	"path/filepath"
	"regexp"
	"runtime"
	"slices"
	"sort"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/entireio/entire-graph/internal/filedigest"
	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/identity"
	"github.com/entireio/entire-graph/internal/membudget"
	"github.com/entireio/entire-graph/internal/termsafe"
	"golang.org/x/text/cases"
	"golang.org/x/text/unicode/norm"
)

const (
	// SchemaVersion 1.7 adds the optional recovered flag on symbols.
	// 1.6 added effect_scope on warnings and partial failures.
	// 1.5 added the optional `dependents_evidence` field on
	// EntityChange (persisted Result payload — diff/analyze/checkpoint), which
	// states whether a dependents_count value is a heuristic estimate or one
	// degraded further by a scan limit. 1.4 added optional derived relation
	// provenance; 1.3 added source-file health accounting; 1.2 added
	// optional parser identity metadata.
	// Schema 1.1 added the snapshot fields introduced
	// alongside boundary source locations (the `external` flag on external records
	// and the per-symbol source-location fields). The shape is backward compatible
	// for tolerant readers; the bump lets consumers detect the new fields.
	SchemaVersion         = "1.7"
	ProviderName          = "entire-graph"
	StableSymbolIDVersion = "compound-v1"
	defaultMaxParseBytes  = 4 * 1024 * 1024
	// defaultMaxSourceFiles bounds how many files one snapshot will list. The
	// per-file indexes a snapshot keeps (one file record and its retained symbols)
	// are the only memory that grows with repository size, so this is the ceiling
	// on that growth. It is deliberately far above any real source tree — the
	// largest repositories in the wild list tens of thousands of files — so it
	// reads as a runaway guard, not a working limit, and it is never silent:
	// truncation emits W_FILE_LIMIT naming the limit and the count. Override with
	// ENTIRE_GRAPH_MAX_FILES (0 or negative removes the cap).
	defaultMaxSourceFiles = 200_000
	maxSourceFilesEnv     = "ENTIRE_GRAPH_MAX_FILES"
)

// IdentityRevision is the opaque revision of parser identity rules that `graph
// version --json`, the stream header and the diff envelope report. It is
// derived from the per-language revisions and the core revision in
// internal/identity/revisions; bump those, never this value.
func IdentityRevision() string { return identity.Revision() }

const (
	ContractReference = "X-ENTIRE:CONTRACT_REFERENCE"
	ProofReference    = "X-ENTIRE:PROOF_REFERENCE"
	GhostUse          = "X-ENTIRE:GHOST_USE"
)

var relationTypes = []string{
	"DEFINES",
	"CONTAINS",
	"IMPORTS",
	"CALLS",
	"CONSTRUCTS",
	"ASYNC_CALLS",
	"EXTENDS",
	"INHERITS",
	"IMPLEMENTS",
	"OVERRIDES",
	"USES_TYPE",
	"PARAM_TYPE",
	"RETURNS_TYPE",
	"READS_FIELD",
	"WRITES_FIELD",
	"ACCESSES",
	goValueReference,
	ContractReference, ProofReference, GhostUse,
	"HANDLES_ROUTE",
	"HANDLES_GRPC",
	"HANDLES_GRAPHQL",
	"HANDLES_TRPC",
	"HTTP_CALLS",
	"EMITS",
	"LISTENS_ON",
	"HANDLES_TOOL",
	"CONFIGURES",
	"SIMILAR_TO",
	"TESTS",
	"RESOURCE_DEPENDS_ON",
	"DATA_FLOWS",
	"FILE_CHANGES_WITH",
}

// RelationTypes returns a copy of every relation type the provider can emit, the
// names a --relation filter accepts.
func RelationTypes() []string {
	return append([]string(nil), relationTypes...)
}

// heuristicRelationTypes are relation kinds the graph documents as pattern/heuristic matches
// rather than resolved code relationships (routing tables, event names, near-clone detection,
// and the like — see CapabilityReport.HeuristicRelationTypes). Declared once here and reused
// by both Capabilities() and RelationEvidenceState (evidence.go) so the two readings of "this
// relation kind is not ground truth" cannot drift apart.
var heuristicRelationTypes = []string{
	"HANDLES_ROUTE", "HTTP_CALLS", "EMITS", "LISTENS_ON", "HANDLES_TOOL", "SIMILAR_TO", "TESTS",
}

var heuristicRelationTypeSet = relationTypeSet(heuristicRelationTypes...)

// ooRelationSupport lists the additional (non-structural) relation types the
// provider can extract for each language, used by the capabilities matrix.
// OVERRIDES is derived from a resolved supertype's methods, so it is advertised
// only for class-based languages with clear method containers.
var ooRelationSupport = map[string][]string{
	"Java":       {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "ASYNC_CALLS", "DATA_FLOWS"},
	"TypeScript": {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "HANDLES_GRAPHQL", "HANDLES_TRPC", "ASYNC_CALLS", "DATA_FLOWS"},
	// Vue component scripts get TypeScript's relations, less the service
	// handlers components never declare.
	"Vue": {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "ASYNC_CALLS", "DATA_FLOWS"},
	// JavaScript has no type annotations, but the USES_TYPE pass reads type
	// names out of the signature TEXT, and a default argument that constructs a
	// local class (`function draw(p = new Point())`) puts one there. The
	// relation is reachable without an annotation syntax existing at all, which
	// is why declaring it was missed.
	// READS_FIELD: a read of an `export const`, in its module or through an import.
	"JavaScript": {"EXTENDS", "INHERITS", "USES_TYPE", "READS_FIELD", "HANDLES_GRAPHQL", "HANDLES_TRPC", "ASYNC_CALLS", "DATA_FLOWS"},
	"Kotlin":     {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "DATA_FLOWS"},
	"C#":         {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "ASYNC_CALLS", "DATA_FLOWS"},
	// READS_FIELD: a class constant read through its class, `Point::ORIGIN`.
	"PHP":    {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "DATA_FLOWS"},
	"Python": {"EXTENDS", "INHERITS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "HANDLES_GRAPHQL", "ASYNC_CALLS", "DATA_FLOWS"},
	// OVERRIDES: a trait impl's method resolves against the trait's declaration
	// (`impl Shape for Circle { fn area(..) }`), which the supertype pass
	// already emits — see the rust-oo fixture.
	"Rust": {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "ASYNC_CALLS", "DATA_FLOWS"},
	"Go":   {goValueReference, "IMPLEMENTS", "HANDLES_GRAPHQL", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "ASYNC_CALLS", "DATA_FLOWS"},
	// Ruby states member acquisition with `include`/`prepend`/`extend` in the
	// class body, which the provider now reads; header inheritance
	// (`class A < B`) is not parsed yet, so only INHERITS is advertised.
	// USES_TYPE for the same reason as JavaScript: `def draw(p = Point.new)`
	// names a local class in the signature text.
	"Ruby": {"INHERITS", "USES_TYPE", "DATA_FLOWS"},
	// Languages below reach the generic type, field and data-flow passes the
	// same way the listed ones do; they were simply never added here, so
	// `capabilities --json` under-reported them. Each entry is what the
	// multilang-relations / julia-r-basic fixtures actually emit — see
	// TestCapabilityMatrixCoversEmittedRelations, which fails on any relation
	// emitted without a declaration.
	//
	// The thirteen entries below were found the same way one round later, but by
	// probing the passes directly rather than waiting for a fixture to happen to
	// contain the construct. The signature-type pass reads any language whose
	// parameters carry a type the repository also defines (Dart `int a`, OCaml
	// `(a : int)`, an Erlang `#point{}` record pattern, a Clojure `^Point`
	// hint), and the data-flow pass is regex-driven over a callable's body, so
	// it fires wherever a parameter is forwarded into a call — including
	// languages with no `return` keyword at all (Erlang `total(A, B) ->
	// add(A, B).`) and SQL function bodies.
	//
	// Each entry is exactly what that language emits on its own, pinned by
	// TestCapabilityRelationDeclarationsMatchIsolatedExtraction. That test
	// probes one language per repository deliberately: USES_TYPE resolves a
	// signature identifier against every type symbol in the repository by short
	// name, so a polyglot fixture can credit one language with an edge that
	// actually points at another language's type. R is declared DATA_FLOWS only
	// for that reason — it defines no type symbols of its own (`setClass`
	// produces none), so every USES_TYPE edge observed from R had resolved to a
	// foreign type.
	"C": {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS"},
	// C++ shares C's extraction path and can resolve reads, writes and
	// address-taking through typed receivers now that class data members are
	// extracted.
	"C++":     {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", "DATA_FLOWS"},
	"Clojure": {"USES_TYPE"},
	// ClojureScript reads .cljs with the Clojure grammar and so reaches the same
	// `^Point` type hint, but it was not a key of this map at all -- the
	// language was advertised as structural-only.
	"ClojureScript": {"USES_TYPE"},
	"Dart":          {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "ASYNC_CALLS", "DATA_FLOWS"},
	"Elixir":        {"DATA_FLOWS"},
	"Erlang":        {"USES_TYPE", "PARAM_TYPE", "DATA_FLOWS"},
	"F#":            {"USES_TYPE", "PARAM_TYPE"},
	"Groovy":        {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "DATA_FLOWS"},
	"Haskell":       {"USES_TYPE", "PARAM_TYPE"},
	"Julia":         {"USES_TYPE", "PARAM_TYPE", "DATA_FLOWS"},
	"Lua":           {"DATA_FLOWS"},
	"OCaml":         {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"},
	// Objective-C compiles through the same C extraction path as C and C++, so a
	// parameter or return type that names a type the repository defines reaches
	// the same signature-type pass they do. Only the earlier probe hid it: it
	// declared no type of its own, so nothing but DATA_FLOWS could fire however
	// the file was written.
	"Objective-C": {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS"},
	"Perl":        {"DATA_FLOWS"},
	"R":           {"DATA_FLOWS"},
	"SQL":         {"DATA_FLOWS"},
	"Scala":       {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS"},
	// Swift resolves a local constructor binding (`let q = Point()`) and then
	// attributes BOTH directions through it: `q.x = a` is a WRITES_FIELD and
	// `return q.x` is a READS_FIELD. What it does not resolve is a field reached
	// through a PARAMETER -- `_ p: Point` is not a shape parameterVarTypes
	// recognises -- and reading only through a parameter was what made
	// READS_FIELD look unreachable rather than merely unexercised.
	"Swift": {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "DATA_FLOWS"},
	// Zig extracts the struct but none of its fields as symbols, so no field
	// symbol exists for a READS_FIELD edge to resolve onto however the body is
	// written; the relation was declared and is unreachable. An over-declared
	// relation fails an agent the same way an under-declared one does: it
	// feature-detects, queries, and gets nothing back.
	"Zig":              {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "DATA_FLOWS"},
	"HCL":              {"CONFIGURES", "RESOURCE_DEPENDS_ON"},
	"GraphQL":          {"HANDLES_GRAPHQL"},
	"Protocol Buffers": {"HANDLES_GRPC"},
	"YAML":             {"CONFIGURES", "RESOURCE_DEPENDS_ON"},
	"Dockerfile":       {"CONFIGURES", "RESOURCE_DEPENDS_ON"},
	"Kustomize":        {"CONFIGURES", "RESOURCE_DEPENDS_ON"},
	"JSON":             {"CONFIGURES"},
	"JSON5":            {"CONFIGURES"},
	"TOML":             {"CONFIGURES"},
	"XML":              {"CONFIGURES"},
	"Make":             {"CONFIGURES"},
}

// schemaFeatures lists the optional schema 1.x features this build emits. It
// lets consumers detect available fields without inspecting every record. Keep
// sorted and stable; only add entries when the field is actually populated.
var schemaFeatures = []string{
	"boundary_source_locations",
	"completeness_breakdown",
	"completeness_health",
	"language_versions",
	"partial_failure_effect_scope",
	"relation_evidence",
	"relation_evidence_dropped",
	"relation_provenance",
	"relation_resolution",
	"relation_scope",
	"relation_target_kind",
	"symbol_recovery",
	"tests_file_source",
}

// parserVersions reports the parser/grammar libraries backing extraction. It is
// shared by the snapshot header (language_versions) and the capabilities report.
func parserVersions() map[string]string {
	return map[string]string{
		"go-tree-sitter": "github.com/smacker/go-tree-sitter",
	}
}

type ProviderRecord struct {
	RecordType string `json:"record_type,omitempty"`
}

type SnapshotHeader struct {
	SchemaVersion    string   `json:"schema_version"`
	Provider         string   `json:"provider"`
	ProviderVersion  string   `json:"provider_version"`
	IdentityRevision string   `json:"identity_revision,omitempty"`
	RepoRoot         string   `json:"repo_root"`
	RepoKey          string   `json:"repo_key"`
	Commit           string   `json:"commit"`
	Tree             string   `json:"tree"`
	Languages        []string `json:"languages"`
	// Checkouts describes included child commits and skipped gitlinks.
	// Commit and Tree above continue to identify the parent alone.
	Checkouts []Checkout `json:"checkouts,omitempty"`
	// LanguageTiers classifies each language present in this snapshot as
	// "semantic" (grammar-backed extraction) or "inventory-only" (file
	// discovery + basic symbols), so a consumer can scope trust per language.
	LanguageTiers    map[string]string  `json:"language_tiers,omitempty"`
	Capabilities     []string           `json:"capabilities"`
	SchemaFeatures   []string           `json:"schema_features"`
	LanguageVersions map[string]string  `json:"language_versions,omitempty"`
	Profile          string             `json:"profile"`
	ProfileLimits    ProfileLimits      `json:"profile_limits"`
	RelationSet      []string           `json:"relation_set"`
	SkippedRelations []string           `json:"skipped_relation_families"`
	Warnings         []ProviderWarning  `json:"warnings"`
	PartialFailures  []PartialFailure   `json:"partial_failures"`
	Stats            ProviderStats      `json:"stats"`
	Completeness     CompletenessReport `json:"completeness"`
	// TotalsInSummary marks the lean header a stream starts with: its
	// languages, language_tiers, warnings, partial_failures, stats and
	// completeness are placeholders until the trailing summary record. A
	// header merged with that summary leaves it unset.
	TotalsInSummary  bool   `json:"totals_in_summary,omitempty"`
	BenchmarkProfile string `json:"benchmark_profile,omitempty"`
}

// ProfileLimits documents the depth limits the selected profile applies.
type ProfileLimits struct {
	Evidence       string `json:"evidence"`        // "full" | "none"
	CallResolution string `json:"call_resolution"` // "full" | "shallow" | "none"
}

// CompletenessReport breaks down parse/index coverage by language and by emitted
// relation type so consumers can reason about which facts are dense or sparse.
type CompletenessReport struct {
	Languages map[string]LanguageCompleteness `json:"languages"`
	Relations map[string]int                  `json:"relations"`
	Health    GraphHealth                     `json:"health,omitzero"`
}

type LanguageCompleteness struct {
	Files   int `json:"files"`
	Symbols int `json:"symbols"`
}

type ProviderStats struct {
	Files             int    `json:"files"`
	ParsedFiles       int    `json:"parsed_files"`
	Symbols           int    `json:"symbols"`
	Relations         int    `json:"relations"`
	PartialFailures   int    `json:"partial_failures"`
	CompletenessLevel string `json:"completeness_level"`
}

type ProviderWarning struct {
	Code                 string `json:"code"`
	Severity             string `json:"severity"`
	FilePath             string `json:"file_path,omitempty"`
	EffectOnCompleteness string `json:"effect_on_semantic_completeness"`
	// EffectScope is the machine-readable bound on what this diagnostic can
	// affect: EffectScopeFile or EffectScopeSnapshot (schema 1.6). It is
	// always DiagnosticEffectScope(Code, FilePath), stamped where diagnostics
	// leave the provider (see withWarningEffectScopes).
	EffectScope string `json:"effect_scope,omitempty"`
	Detail      string `json:"detail,omitempty"`
}

type PartialFailure struct {
	Code                 string `json:"code"`
	Severity             string `json:"severity"`
	FilePath             string `json:"file_path,omitempty"`
	Language             string `json:"language,omitempty"`
	EffectOnCompleteness string `json:"effect_on_semantic_completeness"`
	// EffectScope: see ProviderWarning.EffectScope (schema 1.6).
	EffectScope string `json:"effect_scope,omitempty"`
	Detail      string `json:"detail,omitempty"`
}

// AnalysisBudgetExceededCode marks a snapshot that did not run to completion:
// the records it carries are valid, everything after the point it stopped is
// missing, and callers must treat the graph as incomplete. In particular such a
// snapshot must never be persisted as the complete answer for its tree.
//
// No build in this package produces one: a run that is cancelled, or whose
// caller's deadline passes, returns the context's error and never emits a
// summary. Every snapshot writer still refuses a snapshot carrying this code
// (SnapshotTruncated, refuseTruncatedSnapshot), so a truncating path added
// later -- or a snapshot assembled outside this package -- cannot be stored
// under a tree key and served to every later caller as the complete index.
const AnalysisBudgetExceededCode = "E_ANALYSIS_BUDGET_EXCEEDED"

// SnapshotTruncated reports whether a snapshot is marked as stopped before it
// completed (see AnalysisBudgetExceededCode). Such a result must never be
// persisted as the answer for a tree: every cache key here is derived from the
// tree and the options that SHAPE the graph, so a stored truncation would be
// handed to every later caller as the complete index. Every cache writer
// (ProviderRecordsCacheTransaction.Store and the search snapshot writers)
// enforces this, so a new call site cannot reintroduce the hole by forgetting
// to check.
func SnapshotTruncated(summary *SnapshotSummary) bool {
	if summary == nil {
		return false
	}
	return partialFailuresTruncated(summary.PartialFailures)
}

func partialFailuresTruncated(failures []PartialFailure) bool {
	for _, failure := range failures {
		if failure.Code == AnalysisBudgetExceededCode {
			return true
		}
	}
	return false
}

// A completed per-file parse failure belongs to the cached answer, including
// its diagnostic. A worker that could not start or an
// unscoped timeout says nothing about the tree. Never publish that run.
func snapshotRunDependent(summary *SnapshotSummary) bool {
	if summary == nil {
		return false
	}
	return partialFailuresRunDependent(summary.PartialFailures)
}

func partialFailuresRunDependent(failures []PartialFailure) bool {
	for _, failure := range failures {
		switch failure.Code {
		case "E_PARSE_TIMEOUT", "E_PARSE_BUDGET", "E_PARSE_MEMORY", "E_PARSE_CRASH":
			if failure.FilePath == "" || failure.EffectScope == EffectScopeSnapshot {
				return true
			}
		case "E_PARSE_WORKER":
			return true
		}
	}
	return false
}

type FileRecord struct {
	RecordType string `json:"record_type"`
	ID         string `json:"id"`
	Path       string `json:"path"`
	Blob       string `json:"blob"`
	Language   string `json:"language,omitempty"`
	Bytes      int    `json:"bytes"`
	Lines      int    `json:"-"`
	// ByteOrderMarked records that the file on disk starts with a UTF-16 or
	// UTF-32 byte-order mark, whose terms Git grep cannot match in its bytes.
	// Search caches carry it, so a warm query needs no scan to find them.
	ByteOrderMarked bool `json:"-"`
	// Generated marks a file whose opening comments carry a code generator's
	// notice. Like Lines it stays off the public wire format; search caches
	// and stores keep it for ranking.
	Generated bool `json:"-"`
}

type ExternalRecord struct {
	RecordType    string `json:"record_type"`
	ID            string `json:"id"`
	Kind          string `json:"kind"`
	Value         string `json:"value"`
	FilePath      string `json:"file_path,omitempty"`
	StartLine     int    `json:"start_line,omitempty"`
	EndLine       int    `json:"end_line,omitempty"`
	Signature     string `json:"signature,omitempty"`
	Language      string `json:"language,omitempty"`
	External      bool   `json:"external"`
	SourceSymbol  string `json:"source_symbol,omitempty"`
	SourceDetails string `json:"source_details,omitempty"`
}

type SymbolRecord struct {
	RecordType      string `json:"record_type"`
	ID              string `json:"id"`
	StableIDVersion string `json:"stable_id_version"`
	Kind            string `json:"kind"`
	Name            string `json:"name"`
	QualifiedName   string `json:"qualified_name"`
	FilePath        string `json:"file_path"`
	StartLine       int    `json:"start_line"`
	EndLine         int    `json:"end_line"`
	Signature       string `json:"signature"`
	BodyHash        string `json:"body_hash"`
	Language        string `json:"language"`
	ContainerID     string `json:"container_id,omitempty"`
	// Aliases are searchable alternate names for this symbol that never appear in
	// its body — e.g. a command verb bound to a handler through a registration
	// table (commands/<name>.json -> "function": handler). Additive & schema-safe:
	// omitempty keeps symbols without aliases serializing unchanged.
	Aliases []string `json:"aliases,omitempty"`
	// Recovered is true only for declarations added by syntax error recovery.
	Recovered bool `json:"recovered,omitempty"`
	// Local: a callable defined inside another function (nested/closure). Only
	// callable within its enclosing function, so it is excluded from cross-scope
	// name-match call resolution. Not serialized (internal to resolution).
	Local bool `json:"-"`
	vue   *vueDeclaration
	// sourceStartByte/sourceEndByte preserve the parser's exact declaration
	// range for source-local resolution. They are deliberately private so the
	// frozen provider schema and symbol IDs do not change.
	sourceStartByte int
	sourceEndByte   int
	jsBlock         jsBlockScope
	jsObjectOwner   uint32
	// nameLine is Entity.nameLine: the parser's line for the declaration's name token, 0 when
	// unknown. Private for the same reason as the byte range; search carries it to results as
	// SearchResult.SymbolNameLine. Where it travels: the search snapshot cache keeps it in a side
	// map (search_cache.go), so cold, complete-cache and selective views agree. The provider
	// records and their cache are unchanged (it is not a public field). The compact snapshot row
	// (compact_snapshot.go) does not encode it: symbols restored from a compact snapshot have
	// none, and consumers use the text fallback for them. Synthetic symbols: a tool keeps its
	// handler's; routes and workflows, named by path, have none.
	nameLine int
	// declarationLine is Entity.declarationLine: the declaration's own first line when StartLine
	// sits on a decorator or template head above it, 0 otherwise. Relation scans use it
	// during parsing. Search caches preserve it for rendering type cards.
	declarationLine int
	// bodyless: this symbol declares a callable without defining it (a
	// TypeScript overload signature or ambient declaration; see Entity.bodyless).
	// Call resolution uses it to tell an overload set apart from genuinely
	// ambiguous same-name definitions. Private, so the frozen schema and the
	// compound-v1 IDs are unchanged.
	bodyless bool
	// testMarker: an annotation, attribute or decorator makes this callable a
	// test whatever its name. The companion reads it to link the test to
	// what it calls; private, and carried by the caches like bodyless.
	testMarker bool
	// cPlusPlusOwners carry legal lexical namespace/class owner spellings used
	// only to match a bodyless declaration to its out-of-line C++ definition.
	cPlusPlusOwners         []string
	cPlusPlusDefinitionName string
	// cLinkage: this symbol is declared inside an `extern "C" { ... }` block
	// (see Entity.cLinkage). candidateSharesDeclarations reads it to tell the
	// C-linkage half of a dual-use header from the C++ half. Private, so the
	// frozen schema and the compound-v1 IDs are unchanged.
	cLinkage       bool
	parameterNames []string
	// parameterNamesKnown distinguishes an AST-confirmed empty parameter list
	// from missing parser metadata. This stays private to preserve the frozen
	// provider schema.
	parameterNamesKnown bool
	// paramTypeText/returnTypeText carry the parse tree's own view of the
	// callable's declared types; signatureTypesKnown gates their use so a
	// grammar the parser could not read falls back to the signature string.
	paramTypeText       string
	returnTypeText      string
	signatureTypesKnown bool
}

type RelationRecord struct {
	RecordType    string     `json:"record_type"`
	FromID        string     `json:"from_id"`
	ToID          string     `json:"to_id"`
	Type          string     `json:"type"`
	Confidence    float64    `json:"confidence"`
	Reason        string     `json:"reason"`
	RelationScope string     `json:"relation_scope,omitempty"`
	Resolution    string     `json:"resolution,omitempty"`
	TargetKind    string     `json:"target_kind,omitempty"`
	Evidence      []Evidence `json:"evidence,omitempty"`
	WarningCodes  []string   `json:"warning_codes"`
	// EvidenceDropped counts flows that justified this relation but did not fit
	// in Evidence. EVIDENCE_TRUNCATED says the array is partial; this says by how
	// much, so a record that lost one flow is distinguishable from one that lost
	// ninety. Zero and absent mean the same thing: nothing was dropped.
	EvidenceDropped int `json:"evidence_dropped,omitempty"`
}

// Evidence is a compact pointer to the source location that justifies a
// relation, so consumers can show provenance without re-parsing.
type Evidence struct {
	Kind      string `json:"kind"`
	FilePath  string `json:"file_path,omitempty"`
	StartLine int    `json:"start_line,omitempty"`
	EndLine   int    `json:"end_line,omitempty"`
	Detail    string `json:"detail,omitempty"`
}

type CapabilityReport struct {
	Engine                          string              `json:"engine"`
	SchemaVersion                   string              `json:"schema_version"`
	Provider                        string              `json:"provider"`
	SupportedFileExtensions         []string            `json:"supported_file_extensions"`
	SupportedLanguages              []string            `json:"supported_languages"`
	SemanticLanguages               []string            `json:"semantic_languages"`
	InventoryOnlyLanguages          []string            `json:"inventory_only_languages"`
	ParserVersions                  map[string]string   `json:"parser_versions"`
	SupportedRelationTypes          []string            `json:"supported_relation_types"`
	RelationSupportByLanguage       map[string][]string `json:"relation_support_by_language"`
	RelationSupportByProfile        map[string][]string `json:"relation_support_by_profile"`
	EnumMemberReadLanguages         []string            `json:"enum_member_read_languages"`
	HeuristicRelationTypes          []string            `json:"heuristic_relation_types"`
	UnsupportedButDetectedLanguages []string            `json:"unsupported_but_detected_language_hints"`
	OptionalLocalOnlyFeatures       map[string]bool     `json:"optional_local_only_features"`
	FeaturesRequiringNetworkAccess  map[string]bool     `json:"features_requiring_network_access"`
	// IdentityRevisions lists the values identity_revision is derived from:
	// the core revision and each language's own. Additive (schema 1.x).
	IdentityRevisions IdentityRevisions `json:"identity_revisions"`
}

// IdentityRevisions is the core identity revision and the revision of each
// language that has its own. A language not listed is covered by Core.
type IdentityRevisions struct {
	Core      string            `json:"core"`
	Languages map[string]string `json:"languages"`
}

type ProviderSnapshot struct {
	Overlay   *OverlayStats `json:"-"`
	Header    SnapshotHeader
	Files     []FileRecord
	Externals []ExternalRecord
	Symbols   []SymbolRecord
	Relations []RelationRecord
}

// IndexTimings measures wall time at provider and persistence boundaries.
// Inventory, setup and finalization are outside these phases.
type IndexTimings struct {
	Extraction       float64 `json:"extraction"`
	Resolution       float64 `json:"resolution"`
	Serialization    float64 `json:"serialization"`
	StorePublication float64 `json:"store_publication"`
}

type ProviderSnapshotOptions struct {
	// Workers limits parallel file parsing. Zero prefers physical cores.
	// Scheduling never changes cache identity.
	Workers      int
	IndexTimings *IndexTimings
	IndexStore   *IndexStoreStats
	// IndexFilesReused receives execution telemetry only for explicit preindex calls.
	IndexFilesReused *int
	IndexResolution  *IndexResolutionStats
	indexScope       string
	IndexMisses      *[]IndexMiss
	extraction       *indexExtraction
	overlay          *bodyOverlay
	NoNetwork        bool
	Worktree         bool
	IgnoreFiles      []string
	IncludeFiles     []string
	// OnlyFiles restricts parsing to these exact repository-relative paths.
	// Empty means all discovered files. It is intended for query-time selective
	// indexing; ignore and vendored-file rules still apply first.
	OnlyFiles []string
	// MaxParseBytes caps parser input per file, and with it how large a file the
	// content reader will materialize at all. Zero uses the provider default;
	// negative disables the cap. Oversized files still emit file records and a
	// partial failure, but their content is never held: the record's blob hash and
	// line count come from a streamed digest, and symbol parsing is skipped.
	MaxParseBytes int
	// MaxFiles caps how many files one snapshot lists. Zero uses the provider
	// default (see defaultMaxSourceFiles and ENTIRE_GRAPH_MAX_FILES); negative
	// removes the cap. Truncation is reported as W_FILE_LIMIT, never silent.
	MaxFiles int
	// afterWorktreeHash is a test seam before the final stability checks.
	afterWorktreeHash func()
	// flowBufferBudget overrides the spill threshold for one build. Used by
	// differential tests to exercise both providers' disk-backed reducers.
	flowBufferBudget *int
	// Profile selects the indexing depth: full (all relations), fast (symbol
	// inventory, imports, shallow local calls, boundaries, IaC, no evidence), or
	// syntax-only (file/symbol inventory and structure only). Empty means full.
	Profile Profile
	// ProjectVersion, when non-nil, receives the project's own declared version
	// as read from the root manifest.
	//
	// It is delivered from inside the snapshot build, through the same validated
	// content reader every other manifest read uses, because that is the only
	// place the read is already safe: Git metadata has been validated, the read
	// is bounded by MaxParseBytes, non-regular files are refused, and it is
	// pinned to the revision this snapshot describes rather than to a HEAD that
	// can move underneath it. A caller reading the manifest itself gets none of
	// that. Called at most once, before the summary.
	ProjectVersion func(string)
	// Only a complete SCIP export opts into private Rust reference frames.
	// No site data is part of the provider records or either cache family.
	scip *scipSiteSink
	// Progress, when non-nil, receives coarse local-only indexing telemetry.
	// Callbacks run synchronously and should return quickly.
	Progress func(ProgressEvent)
	// ForceRebuild is honored only by PreindexProviderSnapshot: it rebuilds the
	// committed-tree snapshot from scratch even when a valid cache entry exists,
	// then overwrites that entry. It is deliberately NOT part of the cache key
	// (see searchSnapshotKey), so a forced rebuild refreshes the same entry every
	// other reader serves.
	ForceRebuild bool
	// trackRepoIgnored opts into the repoIgnoreLedger accounting inside
	// openSource: without it the ledger stays nil and every ledger method is a
	// no-op (see repoIgnoreLedger's nil receivers), so no extra directory reads
	// or nested-.gitignore parsing happen for a caller that never looks at the
	// result. Only preselectSearchFiles reads sourceContext.repoIgnored today
	// (into SearchResponse.RepoIgnored); every other prepareSource caller
	// (snapshot/index/symbol/edge building) discarded the report, yet paid the
	// walk-into-every-pruned-directory cost of producing it on every open.
	// Deliberately unexported: it is an internal wiring detail, not a documented
	// option, and is not part of the cache key (it changes no snapshot content).
	trackRepoIgnored bool
	// Committed query preselection can retain the unfiltered Git names
	// for negative verification probes. Never use these to admit a file.
	searchInventory *committedSearchInventory
	// rustSnapshotSymbols lets the accumulating sink share its final symbol
	// array with the Rust evidence index. External streaming sinks stay nil.
	rustSnapshotSymbols *[]SymbolRecord
	// indexSpool is supplied by summary-only index calls and exhaustive
	// committed queries. Public snapshot APIs always return full records.
	indexSpool *indexSpool
	// Complete search entries retain the permutation back to provider order.
	// Ordinary snapshot callers only need the sorted records.
	streamOrder *[]int
	// Populated only while building a complete committed search entry.
	searchText *searchTextWriter
	// cachePolicy is an immutable, bounded capture of external ignore inputs.
	// Cache pipelines set it once and carry it through keying and construction.
	cachePolicy *capturedIgnorePolicy
	// engineDigest shares one lazy companion hash across cache keys in a
	// transaction, including different profiles and ancestor trees.
	engineDigest func() ([]byte, error)
	// coldComplete carries what a search already knows about whether a cold
	// selective miss may build the complete snapshot instead (see
	// loadOrBuildSearchSnapshotPersisting). Internal wiring: it changes no
	// snapshot content and is not part of any cache key.
	coldComplete coldCompletePolicy
	// onCompleteDerivation receives the header of the complete snapshot a
	// selective view was successfully derived from. A search reports coverage
	// from it so cold and warm derived views disclose the same diagnostics.
	onCompleteDerivation func(SnapshotHeader)
	// cacheDamage collects the first search cache entry this call found present
	// but unreadable, so the snapshot rebuilt in its place can say why the
	// call was slow (CacheEntryRebuiltCode). Internal wiring, not a cache key.
	cacheDamage *cacheDamageNote
	// revision, set only by BuildProviderSnapshotAtRevision, names the commit
	// a committed build reads instead of HEAD. It is unexported so no cached
	// load, whose keys assume HEAD, can be asked for another commit.
	revision string
	// historyCochanges pins the local history view for a record-cache transaction.
	// A shallow clone can have the same commit/tree but different available history.
	historyCochanges *capturedFileCochanges
}

type capturedFileCochanges struct {
	pairs []gitutil.FileCochange
	// Unknown history stays private to one checkout and contributes no edges,
	// matching an uncached history-read failure without sharing that failure.
	unavailable bool
	// reason is why history was unavailable, reported in the snapshot's
	// W_COCHANGE_HISTORY_UNAVAILABLE warning. It is not part of any cache key.
	reason string
}

// coldCompletePolicy is the search's input to the cold-complete decision.
type coldCompletePolicy struct {
	// disabled says the caller bounded cold parsing explicitly
	// (--max-indexed-files), which a complete build would ignore.
	disabled bool
	// sourceFiles is the size of the listing the search already made with the
	// same options a complete build lists with, so the bound can be checked
	// without listing the tree again. Zero means unknown.
	sourceFiles int
	// required says the search's file selection assumed the complete build: a
	// cold query took the warm Git tree grep route, which keeps every matching
	// file and is bounded only by the complete build it expects to follow. Such
	// a view may come only from a complete snapshot, loaded or built and
	// published under the build lock. Any other route reports
	// errColdCompleteUnavailable instead of building the selection itself, and
	// the search selects again with the bounded content scan.
	required bool
}

type BuildPhase string

const (
	BuildPhaseInventory BuildPhase = "inventory"
	BuildPhaseParse     BuildPhase = "parse"
	BuildPhaseRelations BuildPhase = "relations"
	BuildPhaseFinalize  BuildPhase = "finalize"
)

type ProgressEvent struct {
	Phase        BuildPhase
	FilesTotal   int
	FilesDone    int
	Symbols      int
	Relations    int
	HeapAlloc    uint64
	MaxRSSBytes  uint64
	PhaseElapsed time.Duration
	Elapsed      time.Duration
}

// Profile names the indexing depth a snapshot is produced at.
type Profile string

const (
	ProfileFull       Profile = "full"
	ProfileFast       Profile = "fast"
	ProfileSyntaxOnly Profile = "syntax-only"
)

// profileSpec describes what a profile emits and how deeply it resolves.
type profileSpec struct {
	name            Profile
	relations       map[string]bool
	includeEvidence bool
	// testScopeMarkers keeps TESTS relations that mark their source as test
	// code by scope, with only that marker as evidence, in a profile that
	// emits neither TESTS nor evidence. TESTS stays a skipped family: the
	// profile emits these markers, not the family.
	testScopeMarkers bool
	scipEOF          bool   // retain decoded source bounds only for SCIP exports
	callResolution   string // "full" | "shallow" | "none"
	// shareRelationFacts changes execution only, never emitted records. Keep
	// the reference path available for differential tests of the full profile.
	shareRelationFacts bool
	flowBufferBudget   int
}

func (s profileSpec) emits(relationType string) bool { return s.relations[relationType] }

// keeps reports whether the profile emits a relation and drops the evidence it
// omits. A test-scope marker (a Rust function in a #[cfg(test)] module) is the
// only sign that its source is test code in a production file, so a profile
// with testScopeMarkers keeps it and its first evidence item. Every profile
// keeps the mark of a recursive self-call the same way.
func (s profileSpec) keeps(r *RelationRecord) bool {
	marker := s.testScopeMarkers && isTestScopeMarker(*r)
	// A fast view can also be derived from a full snapshot. Keep only
	// script value references there, before dropping evidence.
	jsValue := s.name == ProfileFast && r.Type == goValueReference &&
		len(r.Evidence) != 0 && r.Evidence[0].Kind == "javascript_value_reference"
	if !s.emits(r.Type) && !marker && !jsValue {
		return false
	}
	if s.callResolution == "shallow" && !shallowRelationRetained(r.Type, r.Resolution) {
		return false
	}
	if !s.includeEvidence {
		if marker || recursiveMark(*r) {
			r.Evidence = r.Evidence[:1:1]
		} else {
			r.Evidence = nil
		}
	}
	return true
}

// relationSet returns the sorted relation types this profile emits.
func (s profileSpec) relationSet() []string {
	out := make([]string, 0, len(s.relations))
	for t := range s.relations {
		out = append(out, t)
	}
	sort.Strings(out)
	return out
}

// skippedRelationFamilies returns the sorted relation types this profile omits.
func (s profileSpec) skippedRelationFamilies() []string {
	out := []string{}
	for _, t := range relationTypes {
		if !s.relations[t] {
			out = append(out, t)
		}
	}
	sort.Strings(out)
	return out
}

// relationSupportByProfile reports the relation types emitted at each indexing
// profile.
func relationSupportByProfile() map[string][]string {
	out := map[string][]string{}
	for _, p := range []Profile{ProfileFull, ProfileFast, ProfileSyntaxOnly} {
		spec := resolveProfile(p)
		if p == ProfileFast {
			spec.relations[goValueReference] = true
		}
		out[string(p)] = spec.relationSet()
	}
	return out
}

func relationTypeSet(types ...string) map[string]bool {
	set := make(map[string]bool, len(types))
	for _, t := range types {
		set[t] = true
	}
	return set
}

// shallowCallRelationRetained reports whether a call-like relation survives
// the fast profile's shallow call resolution. Shallow keeps the single-target,
// high-precision resolutions: same-file ("exact"), unique same-package
// ("package"), and import-path-bound ("import_resolved"). Broader name-only
// and pattern fanouts stay full-only. Cross-file calls are what connect an
// implementation to its production callers — in Go via the package, in
// import-binding languages via the import — so dropping them starves
// graph-aware search ranking of exactly the edges it needs.
func shallowCallRelationRetained(resolution string) bool {
	switch resolution {
	case "exact", "package", "import_resolved":
		return true
	default:
		return false
	}
}

func shallowRelationRetained(relationType, resolution string) bool {
	switch relationType {
	case "CALLS", "CONSTRUCTS":
		return shallowCallRelationRetained(resolution)
	default:
		return true
	}
}

// resolveProfile maps a profile name (empty = full) to its spec. Initial
// behavior is conservative: fast and syntax-only restrict the relation set and
// skip the expensive families rather than approximating them.
func resolveProfile(p Profile) profileSpec {
	switch p {
	case ProfileSyntaxOnly:
		return profileSpec{name: ProfileSyntaxOnly, relations: relationTypeSet("DEFINES", "CONTAINS"), includeEvidence: false, callResolution: "none"}
	case ProfileFast:
		return profileSpec{name: ProfileFast, relations: relationTypeSet(ContractReference, ProofReference, GhostUse, "DEFINES", "CONTAINS", "IMPORTS", "CALLS", "CONSTRUCTS", "HANDLES_ROUTE", "HANDLES_TOOL", "CONFIGURES", "RESOURCE_DEPENDS_ON"), includeEvidence: false, testScopeMarkers: true, callResolution: "shallow"}
	default:
		return profileSpec{name: ProfileFull, relations: relationTypeSet(relationTypes...), includeEvidence: true, callResolution: "full", shareRelationFacts: true, flowBufferBudget: dataFlowBufferBudget}
	}
}

func Capabilities() CapabilityReport {
	specs := supportedLanguageSpecs()
	extensions := make([]string, 0, len(specs))
	languageSet := map[string]struct{}{}
	semanticLanguageSet := map[string]struct{}{}
	inventoryOnlyLanguageSet := map[string]struct{}{}
	for extension, spec := range specs {
		extensions = append(extensions, extension)
		languageSet[spec.language] = struct{}{}
		if supportsSemanticExtraction(spec) {
			semanticLanguageSet[spec.language] = struct{}{}
		} else {
			inventoryOnlyLanguageSet[spec.language] = struct{}{}
		}
	}
	for _, spec := range inventoryLanguageFilenames {
		languageSet[spec.language] = struct{}{}
		inventoryOnlyLanguageSet[spec.language] = struct{}{}
	}
	for _, language := range specialFilenameLanguages() {
		languageSet[language] = struct{}{}
		inventoryOnlyLanguageSet[language] = struct{}{}
	}
	for _, language := range rustContentLanguages {
		languageSet[language] = struct{}{}
		inventoryOnlyLanguageSet[language] = struct{}{}
	}
	sort.Strings(extensions)
	languages := make([]string, 0, len(languageSet))
	for language := range languageSet {
		languages = append(languages, language)
	}
	sort.Strings(languages)
	semanticLanguages := sortedSetKeys(semanticLanguageSet)
	inventoryOnlyLanguages := sortedSetKeys(inventoryOnlyLanguageSet)

	report := CapabilityReport{
		Engine:                          "rust",
		SchemaVersion:                   SchemaVersion,
		Provider:                        ProviderName,
		SupportedFileExtensions:         extensions,
		SupportedLanguages:              languages,
		SemanticLanguages:               semanticLanguages,
		InventoryOnlyLanguages:          inventoryOnlyLanguages,
		UnsupportedButDetectedLanguages: []string{},
		ParserVersions:                  parserVersions(),
		SupportedRelationTypes:          append([]string(nil), relationTypes...),
		RelationSupportByLanguage:       relationSupportForSpecs(specs),
		RelationSupportByProfile:        relationSupportByProfile(),
		EnumMemberReadLanguages:         []string{},
		HeuristicRelationTypes:          append([]string(nil), heuristicRelationTypes...),
		IdentityRevisions:               currentIdentityRevisions(),
		OptionalLocalOnlyFeatures: map[string]bool{
			"stable_symbol_ids":          true,
			"semantic_diff":              true,
			"ndjson_snapshot":            true,
			"compact_snapshot_ndjson_v1": true,
			"scip_snapshot_experimental": true,
			"hybrid_source_search":       true,
			"near_clone_detection":       true,
			"git_cochange_edges":         true,
			"durable_preindex":           true,
			"focused_neighbors":          true,
			// `graph context --allow-ancestor`: a consumer passes the flag only
			// when this is true, so an older provider (key absent) is a plain no.
			"context_allow_ancestor": true,
			// effect_scope ("file" or "snapshot") on every partial failure and
			// warning, including `graph diff` warnings. Absent key: the field is
			// not populated and the scope must be read as unknown.
			"partial_failure_effect_scope": true,
			// Preview Markdown uses Unicode section names and full spans.
			// Its compound IDs can differ from the Go inventory.
			"rust_markdown_section_identities": true,
		},
		FeaturesRequiringNetworkAccess: map[string]bool{
			"grammar_download":  false,
			"hosted_models":     false,
			"remote_embeddings": false,
			"telemetry_upload":  false,
			"remote_code_fetch": false,
			"network_discovery": false,
		},
	}
	report.OptionalLocalOnlyFeatures["rust_verilog"] = true
	report.EnumMemberReadLanguages = []string{"Java"}
	if _, php := semanticLanguageSet["PHP"]; php {
		report.EnumMemberReadLanguages = append(report.EnumMemberReadLanguages, "PHP")
	}
	return report
}

func sortedSetKeys(set map[string]struct{}) []string {
	out := make([]string, 0, len(set))
	for key := range set {
		out = append(out, key)
	}
	sort.Strings(out)
	return out
}

var rustComponentLanguages = []string{"Svelte", "Astro"}

// RustComponentLanguage reports whether a component's script coverage
// depends on the engine that produced the snapshot. Vue supports both.
func RustComponentLanguage(language string) bool {
	return slices.Contains(rustComponentLanguages, language)
}

// rustSemanticSupport lists languages that gain semantic extraction and
// additional relations when the Rust engine is selected.
var rustSemanticSupport = func() map[string][]string {
	support := map[string][]string{
		"EJS":               {},
		"Gherkin":           {},
		"QML":               {},
		"Objective-C++":     {"CALLS"},
		"Pascal":            {"CALLS", "IMPORTS", "EXTENDS", "INHERITS", "IMPLEMENTS", "USES_TYPE"},
		"COBOL":             {"CALLS", "IMPORTS"},
		"Fortran":           {"CALLS", "IMPORTS"},
		"Visual Basic .NET": {"CALLS", "CONSTRUCTS", "IMPORTS", "EXTENDS", "IMPLEMENTS", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"},
		"XAML":              {"CALLS", "USES_TYPE"},
		"MSBuild Project":   {"IMPORTS"},
		"Common Lisp":       {"CALLS", "IMPORTS"},
		"DreamMaker":        {"CALLS", "IMPORTS", "EXTENDS", "INHERITS"},
		"GDScript":          {"CALLS", "IMPORTS", "EXTENDS", "INHERITS", "LISTENS_ON"},
		"MATLAB":            {"CALLS", "CONSTRUCTS", "EXTENDS", "INHERITS"},
		"Robot Framework":   {"CALLS", "IMPORTS"},
		"Verilog":           {"CALLS", "CONSTRUCTS", "EXTENDS", "IMPORTS"},
		"SystemVerilog":     {"CALLS", "CONSTRUCTS", "EXTENDS", "IMPORTS", "USES_TYPE"},
		"Solidity":          {"IMPORTS", "INHERITS", "USES_TYPE", "CALLS", "EMITS"},
		"Blood":             {"CALLS", "CONFIGURES", "CONSTRUCTS", "IMPLEMENTS", "IMPORTS", "OVERRIDES", "PARAM_TYPE", "RESOURCE_DEPENDS_ON", "RETURNS_TYPE", "TESTS", "USES_TYPE"},
	}
	support["Rattle"] = append([]string{"CALLS", "CONSTRUCTS", "IMPORTS", ContractReference, ProofReference, GhostUse}, ooRelationSupport["Rust"]...)
	for _, language := range rustComponentLanguages {
		support[language] = []string{"IMPORTS", "CALLS", "CONSTRUCTS"}
	}
	return support
}()

func supportsSemanticExtraction(spec languageSpec) bool {
	if _, ok := rustSemanticSupport[spec.language]; ok {
		return true
	}
	if spec.inventoryOnly {
		return false
	}
	if spec.grammar != nil || spec.language == "Apex" || spec.language == "PowerShell" ||
		rustTemplateLanguage(spec.language) || spec.language == "Markdown" {
		return true
	}
	// SQL and Groovy have no grammar in the extension table but are backed by
	// dedicated parsers (pgsql grammar and the structural Groovy scanner). Vue
	// single-file components parse their script blocks under the script's own
	// JavaScript or TypeScript grammar (vue.go).
	return spec.language == "SQL" || spec.language == "Groovy" || spec.language == "Vue"
}

// languageTiers classifies the languages present in a snapshot as "semantic"
// (grammar-backed extraction) or "inventory-only" (file discovery + basic
// symbols). It reuses the authoritative capabilities classification so the
// tier reported per-repo matches `capabilities --json`, without duplicating
// the semantic/inventory split.
func languageTiers(languageSet map[string]struct{}) map[string]string {
	if len(languageSet) == 0 {
		return nil
	}
	semantic := make(map[string]struct{})
	for _, spec := range builtinLanguageSpecs() {
		if supportsSemanticExtraction(spec) {
			semantic[spec.language] = struct{}{}
		}
	}
	tiers := make(map[string]string, len(languageSet))
	for language := range languageSet {
		if _, ok := semantic[language]; ok {
			tiers[language] = "semantic"
		} else {
			tiers[language] = "inventory-only"
		}
	}
	return tiers
}

// relationSupportByLanguage reports which relation types the provider can
// extract for each supported language. DEFINES, CONTAINS, and CALLS are
// produced structurally from parsed entities for every language; IMPORTS is
// added only where importsFor has a language-specific scanner. HANDLES_ROUTE
// and HANDLES_TOOL are reported separately in HeuristicRelationTypes because
// they are detected by file-path and body patterns rather than per-language
// grammar, so they are not attributed to individual languages here.
func relationSupportByLanguage() map[string][]string {
	return relationSupportForSpecs(supportedLanguageSpecs())
}

func relationSupportForSpecs(specs map[string]languageSpec) map[string][]string {
	importCapable := map[string]bool{}
	for ext, spec := range specs {
		if importCapableExtension(ext) {
			importCapable[spec.language] = true
		}
	}
	support := map[string][]string{}
	for _, spec := range specs {
		mergeLanguageSupport(support, spec.language, spec, importCapable[spec.language])
	}
	for _, spec := range inventoryLanguageFilenames {
		mergeLanguageSupport(support, spec.language, spec, false)
	}
	for _, language := range specialFilenameLanguages() {
		mergeLanguageSupport(support, language, languageSpec{language: language}, false)
	}
	for _, language := range rustContentLanguages {
		mergeLanguageSupport(support, language, languageSpec{language: language, inventoryOnly: true}, false)
	}
	// Rust recognizes additional nominal bases, embedded Go types and Gradle relations.
	// Advertise them only for the active engine. The shared support table
	// also drives the Go resolver and must stay independent of this choice.
	for language, extra := range map[string][]string{
		"Go":          {"EXTENDS", "INHERITS"},
		"Julia":       {"EXTENDS", "INHERITS"},
		"C++":         {"EXTENDS", "INHERITS", "OVERRIDES"},
		"Objective-C": {"EXTENDS", "INHERITS", "IMPLEMENTS"},
		"Dart":        {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES"},
		"Kotlin":      {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "CONFIGURES", "RESOURCE_DEPENDS_ON"},
		"Groovy":      {"CONFIGURES", "RESOURCE_DEPENDS_ON"},
		"Scala":       {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES"},
		"Swift":       {"EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES"},
		// Imports and cross-file references read from each file's syntax tree.
		"Protocol Buffers": {"USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE"},
	} {
		relations := append(support[language], extra...)
		sort.Strings(relations)
		support[language] = slices.Compact(relations)
	}
	return support
}

func supportedLanguageSpecs() map[string]languageSpec {
	specs := builtinLanguageSpecs()
	for ext, target := range configuredAliases().targets {
		specs[ext] = target.spec
	}
	return specs
}

func builtinLanguageSpecs() map[string]languageSpec {
	specs := make(map[string]languageSpec, len(treeSitterLanguages)+len(inventoryLanguageExtensions))
	for ext, spec := range treeSitterLanguages {
		specs[ext] = spec
	}
	for ext, spec := range inventoryLanguageExtensions {
		specs[ext] = spec
	}
	for ext, spec := range rustLanguageExtensions {
		specs[ext] = spec
	}
	specs[".mdx"] = specs[".md"]
	return specs
}

func specialFilenameLanguages() []string {
	languages := []string{"Dockerfile", "Kustomize", "Make"}
	languages = append(languages, "Go Module")
	return languages
}

func mergeLanguageSupport(support map[string][]string, language string, spec languageSpec, importCapable bool) {
	set := map[string]bool{"CONTAINS": true, "DEFINES": true}
	for _, relation := range support[language] {
		set[relation] = true
	}
	if supportsCallExtraction(spec) {
		set["CALLS"] = true
		// CONSTRUCTS comes off the same pass as CALLS — the call site relabels
		// the edge when the callee resolves to a type rather than a callable —
		// so it is available wherever calls are, and advertising one without
		// the other under-reported it for every language.
		set["CONSTRUCTS"] = true
	}
	if extra, ok := rustSemanticSupport[language]; ok {
		for _, relation := range extra {
			set[relation] = true
		}
	}
	// Templates have a dedicated resolver, independent of the generic Go
	// call scanner and its constructor pass.
	if !spec.inventoryOnly && rustTemplateLanguage(language) {
		set["CALLS"] = true
		if language == "Razor" {
			set["USES_TYPE"] = true
			set["IMPORTS"] = true
		}
	}
	// PowerShell resolves command nodes in the Rust companion independently
	// of the generic call and import scans. It emits no CONSTRUCTS.
	if language == "PowerShell" {
		set["CALLS"] = true
		set["IMPORTS"] = true
	}
	// Apex has its own Rust resolver, independent of the generic Go call scan.
	// Full-profile PARAM_TYPE, RETURNS_TYPE and TESTS come from edges/signature.rs.
	if language == "Apex" {
		for _, relation := range []string{"CALLS", "CONSTRUCTS", "EXTENDS", "IMPLEMENTS", "INHERITS", "PARAM_TYPE", "RETURNS_TYPE", "TESTS", "USES_TYPE"} {
			set[relation] = true
		}
	}
	if language == "Markdown" || language == "Python" || fastScriptReferences(language) {
		set[goValueReference] = true
	}
	if importCapable {
		set["IMPORTS"] = true
	}
	for _, relation := range ooRelationSupport[language] {
		set[relation] = true
	}
	types := make([]string, 0, len(set))
	for relation := range set {
		types = append(types, relation)
	}
	sort.Strings(types)
	support[language] = types
}

// The Rust script pass records function values in both call profiles.
func fastScriptReferences(language string) bool {
	return language == "JavaScript" || language == "TypeScript" || language == "Vue" ||
		slices.Contains(rustComponentLanguages, language)
}

// supportsCallExtraction reports whether the generic call pass produces CALLS
// for a language. It is a list rather than a derivation because a grammar alone
// does not imply call syntax worth extracting — a data or markup grammar parses
// fine and has no calls to find. The hazard is the opposite direction: a
// grammar that DOES resolve calls but is missing here is advertised as
// inventory-grade while emitting call edges, which is what happened to Julia
// and R (their CALLS output is pinned by tests in provider_test.go while the
// capability report denied it). TestCapabilityMatrixCoversEmittedRelations
// fails on any recurrence.
func supportsCallExtraction(spec languageSpec) bool {
	if spec.inventoryOnly {
		return false
	}
	return callExtractionLanguage(spec.language)
}

// callExtractionLanguage is the single source of truth for "this language's
// call syntax is extracted". It backs BOTH the capability report and the
// runtime gate on the call scan (fileNeedsCallScan), so the two cannot drift:
// a language the report says has no CALLS is a language the scanner does not
// run on.
//
// They used to be independent. The report was this list; the scanner ran on
// every file with any symbol, including the single `document` symbol an
// inventory-only filetype gets, whose block is the whole file. A `.patch`, a
// `.coffee` or a `.ino` therefore emitted CALLS into unrelated languages'
// symbols through the globally-unique-name fallback — false edges in
// `neighbors`, `impact` and search ranking, from filetypes
// docs/language-support.md promises are "without claiming call/type/data-flow
// analysis".
func callExtractionLanguage(language string) bool {
	switch language {
	case "Bash", "C", "C++", "C#", "Clojure", "ClojureScript", "Dart", "Elixir", "Erlang", "F#", "Go", "Groovy", "Haskell", "Java", "JavaScript", "Julia", "Kotlin", "Lua", "Objective-C", "OCaml", "Perl", "PHP", "Python", "R", "Ruby", "Rust", "Scala", "SQL", "Swift", "TypeScript", "Vue", "Zig", "Zsh":
		return true
	default:
		return false
	}
}

func BuildProviderSnapshot(ctx context.Context, repo, providerVersion string) (ProviderSnapshot, error) {
	return BuildProviderSnapshotWithOptions(ctx, repo, providerVersion, ProviderSnapshotOptions{})
}

// contentReader returns a file's content on demand. The snapshot reads source
// per file rather than holding all file contents in memory at once.
type contentReader func(path string) (string, bool)

// prefixReader returns up to limit leading bytes of a file's content. It backs
// cheap first-line sniffing (shebang routing of extensionless executables)
// without reading whole files.
type prefixReader func(path string, limit int) (string, bool)

// oversizeFile describes a file the content reader refused to materialize
// because it exceeds the read cap. The size, content hash and line count are
// computed by streaming the file in a fixed window, so a snapshot can still
// record the file exactly without its bytes ever being held.
type oversizeFile struct {
	Bytes int64
	Hash  string
	Lines int
	// Prefix holds up to a few KiB of leading content, captured for free from
	// the same streaming pass that computes Hash and Lines when the source
	// can. It backs shebang routing for a committed, extensionless file whose
	// blob is too large for the ordinary content read to reach at all (Git
	// blob reads are all-or-nothing, so readPrefix cannot bound its own read
	// the way the filesystem source's readPrefix does). Empty when the
	// source has no prefix to offer.
	Prefix string
}

// oversizeReader reports why a content read came back empty: a file above the
// read cap was refused rather than missing. Callers use it to record the file
// (and say so in a partial failure) instead of guessing that it was unreadable.
type oversizeReader func(path string) (oversizeFile, bool)

// sourceContext is the repository state needed to stream a snapshot: identity,
// the file list, a per-file content reader, and git-state warnings. It holds no
// file content itself.
type sourceContext struct {
	checkouts  []Checkout
	extraction *indexExtraction
	searchText *searchTextWriter
	overlay    *bodyOverlay
	absRepo    string
	key        string
	commit     string
	tree       string
	paths      []string
	emptyFiles map[string]bool
	read       contentReader
	readPrefix prefixReader
	oversize   oversizeReader
	// ignores is the exact matcher that admitted paths. Search carries it to
	// whole-tree Git-grep filtering so no second policy-file read can diverge
	// from the corpus listing.
	ignores  ignoreMatcher
	close    func() error
	warnings []ProviderWarning
	// The companion's language for each .m file (m_verdict.go); nil when
	// the listing holds none or the companion could not decide.
	mVerdicts map[string]mVerdict
	// listing is the full policy-filtered listing, before OnlyFiles narrows
	// paths.
	listing []string
	// repoIgnored reports what the REPOSITORY's own ignore files removed from the
	// listing Git produced, or nil when they removed nothing.
	repoIgnored *RepoIgnoreReport
	// worktreeMounts are the mount points a working-tree listing skipped; see
	// openedSource.worktreeMounts.
	worktreeMounts []string
	// aliases and skipped are openedSource's; see there.
	aliases map[string]string
	skipped []SkippedPath
}

// oversizeAt reports the oversize record for path when the source has one.
func (sc sourceContext) oversizeAt(path string) (oversizeFile, bool) {
	if sc.oversize == nil {
		return oversizeFile{}, false
	}
	return sc.oversize(path)
}

// leanHeader is the streaming preamble emitted before any file is parsed. It
// carries only what is known up front; languages, warnings, partial failures,
// stats, and completeness are reported in the trailing SnapshotSummary because
// they require the full parse. BuildProviderSnapshot merges the two back into a
// complete in-memory header.
func leanHeader(sc sourceContext, providerVersion string, spec profileSpec) SnapshotHeader {
	// The fast Rust profile emits references for scripts only.
	// Keep the header on other profiles unchanged.
	if spec.name == ProfileFast {
		for _, path := range sc.paths {
			lang, _ := routeLanguage(path)
			if fastScriptReferences(lang.language) {
				spec.relations = maps.Clone(spec.relations)
				spec.relations[goValueReference] = true
				break
			}
		}
	}
	features := slices.Clone(schemaFeatures)
	if len(sc.checkouts) > 0 {
		features = append(features, "checkouts")
		slices.Sort(features)
	}
	header := SnapshotHeader{
		Checkouts:        sc.checkouts,
		SchemaVersion:    SchemaVersion,
		Provider:         ProviderName,
		ProviderVersion:  providerVersion,
		IdentityRevision: IdentityRevision(),
		RepoRoot:         sc.absRepo,
		RepoKey:          sc.key,
		Commit:           sc.commit,
		Tree:             sc.tree,
		Languages:        []string{},
		Capabilities:     []string{"ndjson", "stable-symbol-id-v1", "local-only", "partial-failures"},
		SchemaFeatures:   features,
		LanguageVersions: parserVersions(),
		Profile:          string(spec.name),
		ProfileLimits:    ProfileLimits{Evidence: evidenceLimit(spec), CallResolution: spec.callResolution},
		RelationSet:      spec.relationSet(),
		SkippedRelations: spec.skippedRelationFamilies(),
		Warnings:         []ProviderWarning{},
		PartialFailures:  []PartialFailure{},
		TotalsInSummary:  true,
	}
	// The global relation registry also serves CLI filters. Limit only the
	// snapshot metadata, using the selected paths available before parsing.
	if !slices.ContainsFunc(sc.paths, func(p string) bool {
		if !strings.EqualFold(path.Ext(p), ".rt") {
			return false
		}
		spec, ok := languageForPath(p)
		return ok && spec.language == "Rattle"
	}) {
		rattle := func(kind string) bool {
			return kind == ContractReference || kind == ProofReference || kind == GhostUse
		}
		header.RelationSet = slices.DeleteFunc(header.RelationSet, rattle)
		header.SkippedRelations = slices.DeleteFunc(header.SkippedRelations, rattle)
	}
	return header
}

func evidenceLimit(spec profileSpec) string {
	if spec.includeEvidence {
		return "full"
	}
	return "none"
}

// BuildProviderSnapshotWithOptions is an accumulating sink over the streaming
// path: it collects every streamed record into an in-memory ProviderSnapshot
// and reconstructs the full header (merging the lean streamed header with the
// trailing summary), sorting relations for stable output. Intended for tests
// and small repositories; large repositories should consume StreamSnapshot.
func BuildProviderSnapshotWithOptions(ctx context.Context, repo, providerVersion string, options ProviderSnapshotOptions) (ProviderSnapshot, error) {
	var snapshot ProviderSnapshot
	var summary SnapshotSummary
	options.rustSnapshotSymbols = &snapshot.Symbols
	err := StreamSnapshot(ctx, repo, providerVersion, options, func(record any) error {
		switch r := record.(type) {
		case SnapshotHeader:
			snapshot.Header = r
		case FileRecord:
			snapshot.Files = append(snapshot.Files, r)
		case SymbolRecord:
			if options.indexSpool.active() {
				return options.indexSpool.addSymbol(r)
			}
			snapshot.Symbols = append(snapshot.Symbols, r)
		case ExternalRecord:
			snapshot.Externals = append(snapshot.Externals, r)
		case RelationRecord:
			if options.indexSpool.active() {
				return options.indexSpool.addRelation(r)
			}
			snapshot.Relations = append(snapshot.Relations, r)
		case SnapshotSummary:
			summary = r
		}
		return nil
	})
	if err != nil {
		return ProviderSnapshot{}, err
	}
	snapshot.Header.Languages = summary.Languages
	snapshot.Header.LanguageTiers = summary.LanguageTiers
	snapshot.Header.Warnings = summary.Warnings
	snapshot.Header.PartialFailures = summary.PartialFailures
	snapshot.Header.Stats = summary.Stats
	snapshot.Header.Completeness = summary.Completeness
	snapshot.Header.TotalsInSummary = false
	if options.indexSpool.active() {
		if err := options.indexSpool.finish(summary.Stats); err != nil {
			return ProviderSnapshot{}, err
		}
	} else if options.streamOrder != nil {
		order := initialStreamOrder(len(snapshot.Relations))
		sort.Sort(indexedRelations{snapshot.Relations, order})
		*options.streamOrder = order
	} else {
		sortSnapshotRelations(snapshot.Relations)
	}
	return snapshot, nil
}

func sortSnapshotRelations(relations []RelationRecord) {
	sort.Slice(relations, func(i, j int) bool {
		return snapshotRelationLess(&relations[i], &relations[j])
	})
}

// Compare the historical Type+FromID+ToID byte string without allocating two
// temporary strings on every comparison. Tuple order differs for prefix IDs.
func snapshotRelationLess(a, b *RelationRecord) bool {
	return snapshotRelationKeyLess([]string{a.Type, a.FromID, a.ToID}, []string{b.Type, b.FromID, b.ToID})
}

func snapshotRelationKeyLess(left, right []string) bool {
	for {
		for len(left) > 0 && left[0] == "" {
			left = left[1:]
		}
		for len(right) > 0 && right[0] == "" {
			right = right[1:]
		}
		if len(left) == 0 || len(right) == 0 {
			return len(left) < len(right)
		}
		n := min(len(left[0]), len(right[0]))
		if c := strings.Compare(left[0][:n], right[0][:n]); c != 0 {
			return c < 0
		}
		left[0], right[0] = left[0][n:], right[0][n:]
	}
}

// registrationFunctionPattern extracts the handler name from a command-table
// entry like {"function": "getrangeCommand"}.
var registrationFunctionPattern = regexp.MustCompile(`"function"\s*:\s*"([A-Za-z_][A-Za-z0-9_]*)"`)

// collectRegistrationAliases builds a handler -> command-alias index from the
// structured command tables in the source (files matching commands/<name>.json).
// The command verb (the file's basename without .json) never appears in the
// handler body, so it is indexed as a searchable alias of the handler symbol.
// Only paths matching commands/*.json are touched; no generic scan is performed.
// collectRegistrationAliases scans a large inventory once, so its own loop
// needs the stop predicate too: the cancellable reader passed to it only
// refuses reads once the context is done, and a refused read merely
// `continue`s, so without this check the loop still walked every remaining path
// (and the final sort/dedupe pass still ran over whatever had accumulated)
// after the run was cancelled. A nil stop never fires.
func collectRegistrationAliases(stop func() bool, paths []string, read contentReader) map[string][]string {
	aliasesByHandler := map[string][]string{}
	for _, p := range paths {
		if stop != nil && stop() {
			break
		}
		slash := filepath.ToSlash(p)
		if !strings.HasSuffix(slash, ".json") {
			continue
		}
		dir := path.Dir(slash)
		if dir != "commands" && !strings.HasSuffix(dir, "/commands") {
			continue
		}
		content, ok := read(p)
		if !ok {
			continue
		}
		m := registrationFunctionPattern.FindStringSubmatch(content)
		if m == nil {
			continue
		}
		handler := m[1]
		alias := strings.TrimSuffix(path.Base(slash), ".json")
		aliasesByHandler[handler] = append(aliasesByHandler[handler], alias)
	}
	for handler, aliases := range aliasesByHandler {
		if stop != nil && stop() {
			break
		}
		sort.Strings(aliases)
		if stop != nil && stop() {
			break
		}
		aliasesByHandler[handler] = dedupeSortedStrings(aliases)
	}
	return aliasesByHandler
}

// registrationBindableKind reports whether a symbol kind is one a registration
// table can bind a command verb to. A commands/<name>.json entry names a
// FUNCTION; the corpus may also hold a type, field, constant or variable with
// that same bare name, and those are not rival handlers — counting them as
// ambiguity suppressed the only real binding.
func registrationBindableKind(kind string) bool {
	switch kind {
	case "function", "method", "constructor", "procedure", "subroutine", "macro", "closure", "lambda":
		return true
	}
	return false
}

// mentionsRegistrationHandler reports whether the content writes a handler name
// as a whole identifier. Content is tokenized once and each token looked up,
// rather than searched once per handler, so a table of several hundred verbs
// costs the same single pass as one verb. A file that never writes the
// identifier cannot define it, which is what keeps the census from parsing the
// whole corpus twice.
func mentionsRegistrationHandler(content string, aliasesByHandler map[string][]string) bool {
	for index := 0; index < len(content); {
		character := content[index]
		if !(character == '_' || (character >= 'A' && character <= 'Z') || (character >= 'a' && character <= 'z')) {
			index++
			continue
		}
		end := index
		for end < len(content) && isIdentifierByte(content[end]) {
			end++
		}
		if _, isHandler := aliasesByHandler[content[index:end]]; isHandler {
			return true
		}
		index = end
	}
	return false
}

// dedupeSortedStrings removes adjacent duplicates from a sorted slice in place.
func dedupeSortedStrings(sorted []string) []string {
	if len(sorted) < 2 {
		return sorted
	}
	out := sorted[:1]
	for _, v := range sorted[1:] {
		if v != out[len(out)-1] {
			out = append(out, v)
		}
	}
	return out
}

// mergePartialFailures folds extra failures into failures, keeping ONE record
// per code+file so entity-phase and relation-phase reports for one file collapse
// to a single record regardless of build path — and so completeness counts that
// file once, not twice.
//
// A duplicate is FOLDED, not dropped. The two phases share a code because they
// describe the same condition, but they lose DIFFERENT things: the entity walk
// drops declarations, the relation walk drops call classification. Dropping the
// later record (the earlier behaviour here) made a file truncated or timed out in
// both phases report only the entity-phase loss, understating what the snapshot
// is missing. Identity fields — code, file, severity — always stay with the
// record already present, so the folded record still dedupes and sorts as one.
func mergePartialFailures(failures, extra []PartialFailure) []PartialFailure {
	if len(extra) == 0 {
		return failures
	}
	merged := make([]PartialFailure, len(failures))
	copy(merged, failures)
	index := make(map[string]int, len(merged))
	for i, failure := range merged {
		key := partialFailureKey(failure)
		if _, ok := index[key]; !ok {
			index[key] = i
		}
	}
	for _, failure := range extra {
		key := partialFailureKey(failure)
		if i, ok := index[key]; ok {
			merged[i] = foldPartialFailure(merged[i], failure)
			continue
		}
		index[key] = len(merged)
		merged = append(merged, failure)
	}
	return merged
}

func partialFailureKey(failure PartialFailure) string {
	return failure.Code + "\x00" + failure.FilePath
}

// foldPartialFailure combines a duplicate code+file record into the one already
// reported: only the free-text fields grow, and only with text the existing
// record does not already carry.
func foldPartialFailure(existing, incoming PartialFailure) PartialFailure {
	existing.EffectOnCompleteness = appendFailureClause(existing.EffectOnCompleteness, incoming.EffectOnCompleteness)
	existing.Detail = appendFailureClause(existing.Detail, incoming.Detail)
	return existing
}

// appendFailureClause joins a second phase's sentence onto a failure's free text.
// Empty and already-covered text is skipped, which keeps repeated merges (the
// cache-derived selective path can merge the same relation failures again)
// idempotent instead of growing the string on every pass.
func appendFailureClause(existing, incoming string) string {
	switch {
	case incoming == "":
		return existing
	case existing == "":
		return incoming
	case strings.Contains(existing, incoming):
		return existing
	default:
		return existing + "; also: " + incoming
	}
}

// StreamSnapshot emits a snapshot as a stream of records with bounded memory.
// Phase 1 lists the files, then parses each one and emits its file and symbol
// records immediately while building compact metadata indexes — file contents
// are read per file and discarded, never held all at once. Phase 2 resolves
// relations against those indexes (re-reading content per file), emitting
// relation and external records. A trailing SnapshotSummary carries the totals
// (languages, warnings, partial failures, stats, completeness) that are only
// known once the whole repository has been processed.
//
// Memory is bounded by the symbol/index metadata (no source content) plus the
// relation dedup key set and a bounded buffer for pending DATA_FLOWS edges.
// Larger frontiers spill to private temporary storage until the scan ends.
func StreamSnapshot(ctx context.Context, repo, providerVersion string, options ProviderSnapshotOptions, emit func(record any) error) error {
	return streamSnapshotWithWorkerCount(ctx, repo, providerVersion, options, snapshotWorkerCount(options.Workers), emit)
}

// streamSnapshotWithWorkerCount is the private deterministic parallelism seam
// used by tests to compare one-worker output with bounded parallel output.
func streamSnapshotWithWorkerCount(ctx context.Context, repo, providerVersion string, options ProviderSnapshotOptions, workers int, emit func(record any) error) error {
	started := time.Now()
	engine, err := rustEnginePath()
	if err != nil {
		return err
	}
	// Check the companion concurrently with inventory, before emitting a header.
	registry := make(chan error, 1)
	go func() { registry <- verifyCoreIdentity(ctx, engine) }()
	// A full pack is immutable after validation. Read and verify it during
	// Git inventory setup when there is ample headroom. If the listing
	// selects spooling, apply the reduced budget before reading a routed pack.
	var loaded chan struct{}
	growth := membudget.Growth()
	if c := options.extraction; c != nil && !c.force && !c.retry && (c.routedProfile == "" || options.indexSpool == nil) && (growth == 0 || growth > 2*maxExtractionBytes) {
		loaded = make(chan struct{})
		go func() { defer close(loaded); c.start() }()
	}
	sc, err := prepareSource(ctx, repo, options)
	if loaded != nil {
		<-loaded
	}
	var closeSource func()
	if err == nil && sc.close != nil {
		closeSource = sync.OnceFunc(func() { _ = sc.close() })
		defer closeSource()
	}
	if probeErr := <-registry; probeErr != nil {
		return probeErr
	}
	if err != nil {
		return err
	}
	sc.searchText = options.searchText
	if options.overlay != nil {
		if !options.Worktree || !options.overlay.bind(&sc, engine) {
			return errInvalidOverlay
		}
	}
	if options.indexSpool != nil {
		options.indexSpool.start(len(sc.paths))
		if loaded != nil && options.indexSpool.active() {
			options.extraction.previous, options.extraction.next = nil, nil
		}
	}
	fileProgressEvery := len(sc.paths) / 100
	if fileProgressEvery < 1 {
		fileProgressEvery = 1
	}
	relationProgressEvery := 512
	phaseStart := started
	var progressOverhead time.Duration
	var phaseProgressOverhead time.Duration
	emitProgress := func(phase BuildPhase, filesDone int, symbols int, relations int) {
		if options.Progress == nil {
			return
		}
		now := time.Now()
		var mem runtime.MemStats
		runtime.ReadMemStats(&mem)
		options.Progress(ProgressEvent{
			Phase:        phase,
			FilesTotal:   len(sc.paths),
			FilesDone:    filesDone,
			Symbols:      symbols,
			Relations:    relations,
			HeapAlloc:    mem.HeapAlloc,
			MaxRSSBytes:  maxRSSBytes(),
			PhaseElapsed: now.Sub(phaseStart) - phaseProgressOverhead,
			Elapsed:      now.Sub(started) - progressOverhead,
		})
		overhead := time.Since(now)
		progressOverhead += overhead
		phaseProgressOverhead += overhead
	}
	startPhase := func() {
		phaseStart = time.Now()
		phaseProgressOverhead = 0
	}
	emitProgress(BuildPhaseInventory, 0, 0, 0)
	// Do not charge synchronous progress telemetry or caller callback work to
	// the parse phase. The parse clock includes header emission and alias-index
	// construction so no provider work between inventory and the file loop is
	// left unassigned.
	startPhase()
	spec := resolveProfile(options.Profile)
	spec.scipEOF = options.scip != nil
	if options.flowBufferBudget != nil {
		spec.flowBufferBudget = *options.flowBufferBudget
	}
	maxParseBytes := resolveMaxParseBytes(options.MaxParseBytes)
	workers = min(max(1, len(sc.paths)), providerWorkersForBudget(workers, maxParseBytes, membudget.Growth()))
	if err := emit(leanHeader(sc, providerVersion, spec)); err != nil {
		return err
	}

	languageSet := map[string]struct{}{}
	completenessLangs := map[string]LanguageCompleteness{}
	var failures []PartialFailure
	var fileWarnings []ProviderWarning
	var files []FileRecord
	recordsByFile := map[string][]SymbolRecord{}
	symbolCount := 0
	relationCount := 0
	parsedFileCount := 0

	cancellableRead := cancellableReader(ctx, sc.read)
	var core *rustProvider
	earlyProgress := false
	if options.extraction != nil && (!options.indexSpool.active() ||
		options.extraction.boundForSpool(len(sc.paths), options.indexSpool.growth())) {
		sc.extraction = options.extraction
		if loaded == nil {
			sc.extraction.start()
		}
	}
	// The language of .m files, decided once for the whole listing
	// before any is keyed or read.
	listing := sc.listing
	if listing == nil {
		listing = sc.paths
	}
	verdicts, verr := mFileVerdicts(ctx, engine, listing, cancellableRead)
	if verr != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		sc.warnings = append(sc.warnings, mLanguageFallbackWarning(verr))
		verdicts = mFallbackVerdicts(listing)
	}
	sc.mVerdicts = verdicts
	if sc.extraction != nil {
		sc.extraction.mVerdicts = verdicts
	}
	if sc.overlay != nil {
		sc.overlay.mVerdicts = verdicts
		head := sc.overlay.head.listing
		if head == nil {
			head = sc.overlay.head.paths
		}
		// Without the head's verdicts no cached .m file is reused.
		sc.overlay.headMVerdicts, _ = mFileVerdicts(ctx, engine, head, sc.overlay.head.read)
	}
	if sc.extraction != nil && sc.extraction.partial != nil {
		sc.extraction.partial.progress = func(done, symbols int) {
			earlyProgress = true
			if done < len(sc.paths) && done%fileProgressEvery == 0 {
				emitProgress(BuildPhaseParse, done, symbols, 0)
			}
		}
	}
	core, err = startRustProvider(ctx, engine, sc, spec, maxParseBytes, workers, options.scip)
	if err != nil {
		return err
	}
	defer core.close()
	// The routed committed index has finished reading its files, manifests
	// and checkpoints. Release Git pack mappings before the workspace joins.
	// Overlays and late project-version callbacks can still read the source.
	if !options.Worktree && options.extraction != nil && options.ProjectVersion == nil && sc.overlay == nil && closeSource != nil {
		closeSource()
	}
	// Only Rust decodes fresh strings for every field. Share repeated values
	// when we retain the graph, without growing a dictionary of arbitrary IDs.
	var decoded snapshotStrings
	spoolRust := options.indexSpool.active()
	collectRust := options.rustSnapshotSymbols != nil && !spoolRust
	if collectRust {
		decoded = newSnapshotStrings(nil)
	}
	shareSymbols := collectRust && spec.includeEvidence
	// A Rust stream has already emitted the symbols when the companion
	// starts sending relations. Only external boundary evidence can refer
	// back to their source fields. Avoid retaining both the decoded graph
	// and a second symbol index alongside the companion's live graph.
	var boundaryIndex rustBoundaryIndex
	if spec.includeEvidence && !spoolRust && !collectRust {
		boundaryIndex = make(rustBoundaryIndex)
	}
	// Phase 1: workers independently read, classify, and parse files. Only this
	// reducer mutates graph indexes or calls emit, and it consumes the original
	// path order, so worker timing cannot change snapshot bytes. ctx.Err is
	// polled before every reduction: reducing one more result means emitting a
	// whole file's symbol list into the caller's sink after it was cancelled.
	reduceFile := func(result providerFileResult) error {
		if sc.overlay != nil && !sc.overlay.accept(result) {
			return errInvalidOverlay
		}
		failures = append(failures, result.failures...)
		fileWarnings = append(fileWarnings, result.warnings...)
		if result.file == nil {
			return nil
		}

		options.recordIndexMiss(result, engine)
		if collectRust {
			decoded.paths[result.path] = result.path
			for i := range result.symbols {
				decoded.symbol(&result.symbols[i])
			}
		}
		languageSet[result.language] = struct{}{}
		if err := emit(*result.file); err != nil {
			return err
		}
		files = append(files, *result.file)
		lc := completenessLangs[result.language]
		lc.Files++

		if result.scipBounds != nil {
			options.scip.fileEnd(result.path, *result.scipBounds)
		}
		if result.parsed {
			parsedFileCount++
			if !shareSymbols {
				for _, symbol := range result.symbols {
					if err := emit(symbol); err != nil {
						return err
					}
				}
			}
			if boundaryIndex != nil {
				if err := boundaryIndex.add(ctx, result.file, result.symbols); err != nil {
					return err
				}
			} else if shareSymbols {
				recordsByFile[result.path] = result.symbols
			}
			symbolCount += len(result.symbols)
			lc.Symbols += len(result.symbols)
			if !earlyProgress && result.index+1 < len(sc.paths) && (result.index+1)%fileProgressEvery == 0 {
				emitProgress(BuildPhaseParse, result.index+1, symbolCount, relationCount)
			}
		}
		completenessLangs[result.language] = lc
		return nil
	}
	err = core.files(ctx, reduceFile)
	if err != nil {
		return err
	}
	if sc.overlay != nil && sc.overlay.stats.FilesReparsed != len(sc.overlay.proof.edited)+sc.overlay.diagnosticReads {
		return errInvalidOverlay
	}
	if shareSymbols && symbolCount > 0 {
		// Copy once, at exact size, in emission order. Rebind the evidence
		// lookup to the same array so the per-file buffers can be collected.
		symbols := make([]SymbolRecord, 0, symbolCount)
		for _, file := range files {
			if err := ctx.Err(); err != nil {
				return err
			}
			if group := recordsByFile[file.Path]; len(group) != 0 {
				start := len(symbols)
				symbols = append(symbols, group...)
				recordsByFile[file.Path] = symbols[start:len(symbols):len(symbols)]
			}
		}
		*options.rustSnapshotSymbols = symbols
	}
	if t := options.IndexTimings; t != nil {
		t.Extraction += float64(time.Since(phaseStart)-phaseProgressOverhead) / float64(time.Millisecond)
	}
	emitProgress(BuildPhaseParse, len(sc.paths), symbolCount, relationCount)

	// Phase 2: resolve relations from indexes, re-reading content per file.
	// Relation dedup uses compact 64-bit hashed keys rather than the full
	// from+to+type string, so the set's memory is ~one machine word per unique
	// relation instead of a ~100-byte key. The set is bounded by the unique
	// relation count (== the relations reported in the summary). FNV-1a/64
	// collisions across realistic relation counts are negligible.
	startPhase()
	seenRelation := map[uint64]struct{}{}
	// A failed co-change history read is disclosed on the summary, never dropped.
	var historyWarning ProviderWarning
	hasHistoryWarning := false
	externalsByID := map[string]ExternalRecord{}
	relationsByType := map[string]int{}
	var emitErr error
	emitRelation := func(r RelationRecord, symbolsByID map[string]*SymbolRecord, filesByID map[string]*FileRecord) {
		if emitErr != nil {
			return
		}
		if err := ctx.Err(); err != nil {
			emitErr = err
			return
		}
		// Profile filter: emit only relation families the profile includes; in
		// shallow call resolution, keep only high-precision call-like relations; drop
		// evidence when the profile omits it.
		if !spec.keeps(&r) {
			return
		}
		if r.WarningCodes == nil {
			r.WarningCodes = []string{}
		}
		dedupKey := relationDedupKey(r)
		if _, seen := seenRelation[dedupKey]; seen {
			return
		}
		seenRelation[dedupKey] = struct{}{}
		for _, id := range []string{r.FromID, r.ToID} {
			if strings.HasPrefix(id, "external:") {
				if spoolRust && spec.includeEvidence && isBoundaryRelation(r.Type) {
					// Only boundary edges need the opposite endpoint's source
					// fields. Fetch that row instead of retaining every symbol.
					symbolsByID, emitErr = options.indexSpool.boundarySymbols(r, id)
					if emitErr != nil {
						return
					}
				}
				mergeExternalRecord(externalsByID, externalRecordFor(r, id, symbolsByID, filesByID, boundaryIndex))
			}
		}
		relationsByType[r.Type]++
		relationCount++
		if relationCount%relationProgressEvery == 0 {
			emitProgress(BuildPhaseRelations, len(sc.paths), symbolCount, relationCount)
		}
		emitErr = emit(r)
	}
	// One stop predicate for every relation producer: a failed sink or a
	// cancelled context ends the phase, and the checks after it return the
	// reason. The producers poll it inside their own loops, so a cancellation
	// that lands mid-producer is observed there rather than only once the
	// producer has materialised its whole result.
	relationsShouldStop := func() bool { return emitErr != nil || ctx.Err() != nil }
	if options.ProjectVersion != nil && !relationsShouldStop() {
		// Read through the snapshot's own content reader: metadata already
		// validated, bounded by MaxParseBytes, non-regular files refused, and
		// pinned to this snapshot's revision rather than to a HEAD that can move
		// underneath it. Above the profile branch so a syntax-only export, which
		// resolves no relations, still reports a version. The cancellable reader
		// stops mid-lookup, so a cancellation does not still read up to three
		// maximum-sized manifests first.
		options.ProjectVersion(ScipProjectVersion(ManifestReader(cancellableRead)))
	}
	var symbolsByID map[string]*SymbolRecord
	var filesByID map[string]*FileRecord
	if spec.includeEvidence {
		symbolsByID, filesByID = recordIndexes(files, recordsByFile, relationsShouldStop)
	}
	diagnostics, err := core.relations(ctx, func(r RelationRecord) error {
		if collectRust {
			decoded.relation(&r)
			if spec.includeEvidence {
				r.FromID = snapshotEndpoint(r.FromID, symbolsByID, filesByID)
				r.ToID = snapshotEndpoint(r.ToID, symbolsByID, filesByID)
			}
		}
		emitRelation(r, symbolsByID, filesByID)
		return emitErr
	})
	if err != nil {
		return err
	}
	fileWarnings = mergeRustWarnings(fileWarnings, diagnostics.Warnings)
	// A file can fail in both phases with the same code (a parse budget
	// blown in the entity pass usually blows the relation-phase scope parse
	// too): report one record per code+file, exactly as the cache-derived
	// selective path does, so cache presence never changes the reported
	// failure set. The single record carries BOTH phases' effect and detail
	// text (mergePartialFailures folds duplicates) so neither loss is hidden.
	failures = mergePartialFailures(failures, diagnostics.Failures)
	sort.SliceStable(failures, func(i, j int) bool { return failures[i].FilePath < failures[j].FilePath })
	// Checked BEFORE calling fileChangesWithRelations, not only inside the
	// loop: the call runs a `git log` subprocess over the last 256 commits and
	// returns a fully materialised slice, so entering it after a cancellation
	// pays for the whole subprocess first.
	if spec.emits("FILE_CHANGES_WITH") && !relationsShouldStop() {
		history, historyErr := fileChangesWithRelations(ctx, sc.absRepo, sc.commit, sc.key, files, options.historyCochanges)
		if historyErr != nil && ctx.Err() == nil {
			historyWarning = cochangeHistoryUnavailableWarning(historyErr)
			hasHistoryWarning = true
		}
		for _, r := range history {
			if relationsShouldStop() {
				break
			}
			emitRelation(r, symbolsByID, filesByID)
		}
	}
	if emitErr != nil {
		return emitErr
	}
	// The relation pipeline can observe cancellation without emitting another
	// record, so emitErr alone does not establish successful completion.
	if err := ctx.Err(); err != nil {
		return err
	}
	if t := options.IndexTimings; t != nil {
		t.Resolution += float64(time.Since(phaseStart)-phaseProgressOverhead) / float64(time.Millisecond)
	}
	emitProgress(BuildPhaseRelations, len(sc.paths), symbolCount, relationCount)

	startPhase()
	externalIDs := make([]string, 0, len(externalsByID))
	for id := range externalsByID {
		externalIDs = append(externalIDs, id)
	}
	sort.Strings(externalIDs)
	for _, id := range externalIDs {
		if err := ctx.Err(); err != nil {
			return err
		}
		if err := emit(externalsByID[id]); err != nil {
			return err
		}
	}
	warnings := sc.warnings
	if len(fileWarnings) > 0 {
		// Per-file warnings follow the source-listing warnings, in path order.
		// The selective view derived from this snapshot places them the same
		// way (selectiveSearchSnapshotFromFull), so cold and warm agree.
		warnings = append(append([]ProviderWarning{}, sc.warnings...), fileWarnings...)
	}
	if warnings == nil {
		warnings = []ProviderWarning{}
	}
	if hasHistoryWarning {
		warnings = append(warnings, historyWarning)
	}
	if failures == nil {
		failures = []PartialFailure{}
	}
	summary := SnapshotSummary{
		RecordType:      "summary",
		Languages:       sortedKeys(languageSet),
		LanguageTiers:   languageTiers(languageSet),
		Warnings:        withWarningEffectScopes(warnings),
		PartialFailures: withFailureEffectScopes(failures),
		Stats: ProviderStats{
			Files:           len(files),
			ParsedFiles:     parsedFileCount,
			Symbols:         symbolCount,
			Relations:       relationCount,
			PartialFailures: len(failures),
		},
		Completeness: CompletenessReport{Languages: completenessLangs, Relations: relationsByType},
	}
	summary.Completeness.Health = calculateGraphHealth(files, failures, summary.Stats)
	degradeForIgnorePolicy(&summary.Completeness, summary.Warnings)
	summary.Stats.CompletenessLevel = summary.Completeness.Health.Status
	// Progress callbacks and the last external record can cancel as well.
	// Never publish a success summary for a canceled snapshot.
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := emit(summary); err != nil {
		return err
	}
	emitProgress(BuildPhaseFinalize, len(sc.paths), symbolCount, relationCount)
	return nil
}

func sourceLineCount(content string) int {
	if content == "" {
		return 0
	}
	lines := strings.Count(content, "\n")
	if !strings.HasSuffix(content, "\n") {
		lines++
	}
	return lines
}

var jsDeclarationOnlyCallSignaturePattern = regexp.MustCompile(`^\s*(?:export\s+)?(?:(?:public|private|protected|readonly|static|abstract|override|declare|async)\s+)*[A-Za-z_$][A-Za-z0-9_$]*\s*(?:<[^>{}\n]*>)?\([^{};]*\)\s*:\s*[^{};]+;?\s*$`)

// pythonEllipsisStubSignaturePattern matches a declaration-only Python def whose
// body is `...` on the same line (`def describe(x: int) -> str: ...`). These are
// @typing.overload / Protocol stubs: they are intentionally not emitted as
// symbols, so their lines survive top-level masking, and the bare `def f(`
// token would otherwise be mis-scanned as a call to `f`. The real
// implementation (a `def f(...):` with a body on following lines) is part of an
// emitted symbol and is already masked, so it is not matched here.
var pythonEllipsisStubSignaturePattern = regexp.MustCompile(`^\s*(?:async\s+)?def\s+[A-Za-z_][A-Za-z0-9_]*\s*\([^{}]*\)\s*(?:->[^:]+)?:\s*\.\.\.\s*$`)

// fastProfileScanLanguages returns the languages whose per-symbol pass runs
// under the fast profile: every semantically-parsed language, plus the config
// and data languages whose CONFIGURES/RESOURCE_DEPENDS_ON scans live in the
// same loop. It is computed from the capability report rather than listed, so a
// newly added grammar inherits the scan instead of silently opting out of it.
var fastProfileScanLanguages = sync.OnceValue(func() map[string]bool {
	languages := map[string]bool{
		// Config/data languages: parsed as inventory, but the per-symbol loop is
		// where their CONFIGURES and RESOURCE_DEPENDS_ON edges come from.
		"Dockerfile": true, "HCL": true, "JSON": true, "JSON5": true,
		"Kustomize": true, "Protocol Buffers": true, "TOML": true,
		"XML": true, "YAML": true,
	}
	for _, language := range Capabilities().SemanticLanguages {
		languages[language] = true
	}
	return languages
})

// skipFastProfilePerSymbolScan reports whether the fast profile should skip the
// per-symbol relation pass — the loop that produces CALLS, field access, data
// flow, routes and HTTP edges — for a language.
//
// This used to be an allowlist of 17 languages, which meant the other 22
// call-capable languages emitted almost no relations under the profile that
// `search` defaults to, while both the per-language and per-profile capability
// matrices advertised CALLS for them (Rust measured 21,509 CALLS at --profile
// full against 14 at --profile fast). The gate is now an opt-out: anything the
// provider parses semantically is scanned, and only languages with nothing for
// the pass to walk are skipped. The expensive C/C++ call scan keeps its own
// separate opt-out in skipFastCFamilyCallScan, which is where the original
// benchmark pressure actually was.
func skipFastProfilePerSymbolScan(spec profileSpec, language string) bool {
	if spec.name != ProfileFast {
		return false
	}
	return !fastProfileScanLanguages()[language]
}

func recordsByRelationSupport(recordsByFile map[string][]SymbolRecord, relationType string) map[string][]SymbolRecord {
	filtered := map[string][]SymbolRecord{}
	for path, records := range recordsByFile {
		var kept []SymbolRecord
		for _, record := range records {
			if languageSupportsRelation(record.Language, relationType) {
				kept = append(kept, record)
			}
		}
		if len(kept) > 0 {
			filtered[path] = kept
		}
	}
	return filtered
}

func languageSupportsRelation(language, relationType string) bool {
	for _, supported := range ooRelationSupport[language] {
		if supported == relationType {
			return true
		}
	}
	return false
}

func useFastCFamilyParser(spec profileSpec, langSpec languageSpec) bool {
	if spec.name == ProfileFull {
		return false
	}
	return langSpec.language == "C" || langSpec.language == "C++"
}

// relationDedupKey hashes a relation's identity (from, to, type) to a compact
// 64-bit key for the streaming dedup set, keeping that set's memory small on
// large repositories.
func relationDedupKey(r RelationRecord) uint64 {
	h := fnv.New64a()
	_, _ = h.Write([]byte(r.FromID))
	_, _ = h.Write([]byte{0})
	_, _ = h.Write([]byte(r.ToID))
	_, _ = h.Write([]byte{0})
	_, _ = h.Write([]byte(r.Type))
	return h.Sum64()
}

// SnapshotSummary is the trailing record of a streamed snapshot. It carries the
// totals known only after the whole repository is processed; a streaming
// consumer reads it for languages, warnings, partial failures, stats, and the
// completeness breakdown (the leading header leaves these empty).
type SnapshotSummary struct {
	RecordType      string             `json:"record_type"`
	Languages       []string           `json:"languages"`
	LanguageTiers   map[string]string  `json:"language_tiers,omitempty"`
	Warnings        []ProviderWarning  `json:"warnings"`
	PartialFailures []PartialFailure   `json:"partial_failures"`
	Stats           ProviderStats      `json:"stats"`
	Completeness    CompletenessReport `json:"completeness"`
}

// prepareSource resolves repository identity, lists the source files, and
// builds a per-file content reader without loading any content.
func prepareSource(ctx context.Context, repo string, options ProviderSnapshotOptions) (sourceContext, error) {
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return sourceContext{}, err
	}
	key := "local/" + filepath.Base(absRepo)
	commit := ""
	tree := ""
	var headErr error
	ctx, metadataSafe := newGitMetadataValidation(ctx, absRepo)
	if metadataSafe {
		key = repoKey(ctx, absRepo)
		if options.revision != "" {
			commit, tree, headErr = resolveCommittedRevision(ctx, absRepo, options.revision)
		} else {
			commit, tree, headErr = resolveCommittedHEAD(ctx, absRepo)
		}
	} else {
		headErr = gitMetadataRefusalError(absRepo)
	}
	if options.revision != "" && (headErr != nil || options.Worktree) {
		// A revision build reads that revision or nothing: falling back to the
		// working tree would describe other source under the revision's name.
		if headErr == nil {
			headErr = errors.New("a revision build cannot read the working tree")
		}
		return sourceContext{}, fmt.Errorf("resolve revision %q: %w", options.revision, headErr)
	}

	// The provider is local-only. NoNetwork is accepted to make that contract
	// explicit for callers that enforce no-egress provider execution.
	_ = options.NoNetwork
	committedRevision := ""
	if !options.Worktree && headErr == nil {
		committedRevision = commit
	}
	indexReaders := 0
	if options.extraction != nil {
		indexReaders = providerWorkersForBudget(boundedProviderWorkerCount(snapshotWorkerCount(options.Workers)), resolveMaxParseBytes(options.MaxParseBytes), membudget.Growth())
	}
	view := checkouts(ctx)
	maxFiles := options.MaxFiles
	if view != nil {
		if view.repo != absRepo || view.tree != tree {
			return sourceContext{}, errors.New("repository changed during checkout discovery")
		}
		if view.tree == "" && !options.Worktree {
			return sourceContext{}, errors.New("named checkouts in a plain workspace require a worktree view")
		}
		maxFiles = -1 // cap the combined, sorted listing once
	}
	opened, err := openSource(ctx, absRepo, committedRevision, sourceOptions{
		indexReaders:     indexReaders,
		searchInventory:  options.searchInventory,
		ignoreFiles:      options.IgnoreFiles,
		includeFiles:     options.IncludeFiles,
		cachePolicy:      options.cachePolicy,
		maxReadBytes:     resolveMaxParseBytes(options.MaxParseBytes),
		maxFiles:         maxFiles,
		trackRepoIgnored: options.trackRepoIgnored,
	})
	if err != nil {
		return sourceContext{}, err
	}
	if view != nil {
		opened, err = addCheckouts(ctx, opened, view, resolveMaxParseBytes(options.MaxParseBytes), options.MaxFiles)
		if err != nil {
			return sourceContext{}, err
		}
	}
	for _, skip := range opened.skipped {
		if (skip.Reason == SkipSubmodule || skip.Reason == SkipNestedRepository) && (view == nil || !view.selected(skip.Path)) {
			opened.checkouts = append(opened.checkouts, Checkout{Path: skip.Path, Kind: skip.Reason, Skipped: "disabled"})
		}
	}
	slices.SortFunc(opened.checkouts, compareCheckoutPaths)
	paths := opened.paths
	// The full policy-filtered listing decides .m languages, before any
	// selection narrows what is parsed.
	listing := opened.paths
	if len(options.OnlyFiles) > 0 {
		listing = slices.Clone(opened.paths)
		allowed := make(map[string]bool, len(options.OnlyFiles))
		for _, filePath := range options.OnlyFiles {
			allowed[filepath.ToSlash(filepath.Clean(filePath))] = true
		}
		filtered := paths[:0]
		for _, filePath := range paths {
			if allowed[filepath.ToSlash(filePath)] {
				filtered = append(filtered, filePath)
			}
		}
		paths = filtered
	}
	if opened.prime != nil {
		if err := opened.prime(paths); err != nil {
			if opened.close != nil {
				err = errors.Join(err, opened.close())
			}
			return sourceContext{}, err
		}
	}

	warnings := append([]ProviderWarning(nil), opened.warnings...)
	// This warning describes actual worktree reads only. Verified cache
	// reuse and cold committed builds both switch off Worktree before here.
	if options.Worktree {
		warnings = append(warnings, ProviderWarning{
			Code:                 "W_WORKTREE_SNAPSHOT",
			Severity:             "warning",
			EffectOnCompleteness: "snapshot records are read from the working tree; working-tree reads are never cached, so use --head for the cacheable, committed-tree baseline",
		})
	} else if headErr != nil {
		warnings = append(warnings, ProviderWarning{
			Code:                 "E_NO_GIT_HEAD",
			Severity:             "warning",
			EffectOnCompleteness: "snapshot records are read from the working tree because no HEAD tree is available",
			Detail:               headErr.Error(),
		})
	}
	return sourceContext{
		listing:     listing,
		absRepo:     absRepo,
		key:         key,
		commit:      commit,
		tree:        tree,
		paths:       paths,
		checkouts:   opened.checkouts,
		emptyFiles:  opened.emptyFiles,
		read:        opened.read,
		readPrefix:  opened.readPrefix,
		oversize:    opened.oversize,
		ignores:     opened.ignores,
		close:       opened.close,
		warnings:    warnings,
		repoIgnored: opened.repoIgnored,
		// The readers above already refuse these paths; search needs them
		// too, to keep its working-tree Git grep out of them.
		worktreeMounts: opened.worktreeMounts,
		aliases:        opened.aliases,
		skipped:        opened.skipped,
	}, nil
}

// resolveMaxParseBytes resolves the per-file byte cap shared by the content
// reader and the parser: the caller's value, else the provider default. A
// negative value removes the cap, which is the documented escape hatch for a
// caller that really wants a whole file of any size in memory.
func resolveMaxParseBytes(requested int) int {
	if requested != 0 {
		return requested
	}
	return defaultMaxParseBytes
}

// resolveCommittedRevision binds a repository view to the commit a revision
// names, as resolveCommittedHEAD does for HEAD.
func resolveCommittedRevision(ctx context.Context, repo, revision string) (string, string, error) {
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		return "", "", gitMetadataRefusalError(repo)
	}
	commit, err := gitutil.RevParse(ctx, repo, revision+"^{commit}")
	if err != nil {
		return "", "", err
	}
	tree, err := gitutil.RevParse(ctx, repo, commit+"^{tree}")
	if err != nil {
		return "", "", err
	}
	return commit, tree, nil
}

// BuildProviderSnapshotAtRevision builds the committed snapshot of the commit
// revision names, uncached: the snapshot caches are keyed on HEAD's view, so a
// build of any other commit must never reach them. History-derived relations
// (FILE_CHANGES_WITH) read the history behind that commit.
func BuildProviderSnapshotAtRevision(ctx context.Context, repo, providerVersion, revision string, options ProviderSnapshotOptions) (ProviderSnapshot, error) {
	if strings.TrimSpace(revision) == "" {
		return ProviderSnapshot{}, errors.New("a revision build needs a revision")
	}
	options.Worktree = false
	options.revision = revision
	return BuildProviderSnapshotWithOptions(ctx, repo, providerVersion, options)
}

// resolveCommittedHEAD binds a repository view to one immutable commit. The
// tree is resolved from that exact object rather than from a second moving
// HEAD expression, preventing mixed commit/tree provenance if HEAD advances
// between subprocesses.
func resolveCommittedHEAD(ctx context.Context, repo string) (string, string, error) {
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		err := gitMetadataRefusalError(repo)
		return "", "", err
	}
	commit, tree, err := gitutil.HeadCommitAndTree(ctx, repo)
	if err != nil || commit == "" {
		if err == nil {
			err = errors.New("HEAD resolved to an empty commit")
		}
		return "", "", err
	}
	return commit, tree, nil
}

func WriteSnapshotNDJSON(out io.Writer, snapshot ProviderSnapshot) error {
	if err := writeJSONLine(out, snapshot.Header); err != nil {
		return err
	}
	for _, record := range snapshot.Files {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	for _, record := range snapshot.Externals {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	for _, record := range snapshot.Symbols {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	for _, record := range snapshot.Relations {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	return nil
}

func WriteSymbolsNDJSON(out io.Writer, snapshot ProviderSnapshot) error {
	if err := writeJSONLine(out, snapshot.Header); err != nil {
		return err
	}
	for _, record := range snapshot.Symbols {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	return nil
}

func WriteRelationsNDJSON(out io.Writer, snapshot ProviderSnapshot) error {
	if err := writeJSONLine(out, snapshot.Header); err != nil {
		return err
	}
	for _, record := range snapshot.Relations {
		if err := writeJSONLine(out, record); err != nil {
			return err
		}
	}
	return nil
}

func entitySymbols(repoKey, path, language string, entities []Entity) []SymbolRecord {
	byName := map[string]string{}
	// definitionCounts counts only entities that DEFINE the name; declarationCounts
	// counts the bodyless declarations of it (TypeScript overload signatures,
	// ambient `declare function`). They are kept apart so that adding a signature
	// above an implementation never renames the implementation: a bodyless
	// declaration is not a second definition, and compound-v1 IDs must survive
	// ordinary edits (the same reason Swift extensions are not emitted as classes —
	// see parser.go's swiftExtensionDeclaration note).
	definitionCounts := map[string]int{}
	declarationCounts := map[string]int{}
	sigOrdinals := map[string]int{}
	for _, entity := range entities {
		id := symbolID(repoKey, language, path, entity.Kind, entity.Name)
		if entity.bodyless {
			declarationCounts[id]++
			continue
		}
		definitionCounts[id]++
	}
	// One symbol is emitted per entity, in order, so an entity's index is also its symbol's
	// index — which is what lets a lexical parent be looked up as symbols[parents[index]].
	lexicalParents := lexicalEntityParents(entities)
	symbols := make([]SymbolRecord, 0, len(entities))
	for index, entity := range entities {
		qualified := entity.Name
		id := symbolID(repoKey, language, path, entity.Kind, qualified)
		// A definition collides only with other definitions: overload signatures
		// above it must not push it onto a suffixed ID. A bodyless declaration
		// yields the bare ID to the definition whenever anything else shares the
		// name, and keeps it when it is the only declaration of that name (a lone
		// ambient `declare function`, an abstract member), so no ID that existed
		// before overload signatures were emitted changes.
		colliding := definitionCounts[id] > 1
		if entity.bodyless {
			colliding = definitionCounts[id]+declarationCounts[id] > 1
			// C++ member declarations are new records. Always disambiguate
			// them, even when alone, so adding an overload never retires the
			// existing declaration's ID. Signature identity also survives
			// reordering and insertion before existing overloads.
			if language == "C++" {
				colliding = true
			}
		}
		if colliding {
			// Disambiguate same-name symbols by signature hash plus an ordinal
			// within the matching-signature group. This is stable across edits
			// that shift line numbers, unlike the previous line-range scheme;
			// overloads with distinct signatures get distinct, stable IDs, and
			// genuine duplicates fall back to a stable definition ordinal.
			signatureHash := hash(entity.Signature)
			ordinalKey := id + "\x00" + signatureHash
			sigOrdinals[ordinalKey]++
			id = fmt.Sprintf("%s#sig:%s", id, signatureHash)
			if ordinal := sigOrdinals[ordinalKey]; ordinal > 1 {
				id = fmt.Sprintf("%s#%d", id, ordinal)
			}
		}
		containerID := ""
		if containerName := containerName(qualified); containerName != "" {
			if parentID, ok := byName[containerName]; ok {
				containerID = parentID
			}
		} else if parent := lexicalParents[index]; parent >= 0 && parent < len(symbols) {
			// The parser gave this declaration no owner at all, so fall back to the declaration
			// that lexically encloses it — see nested_containers.go for why that is the only way
			// a nested type becomes a member of the type it sits in.
			containerID = symbols[parent].ID
		}
		symbol := SymbolRecord{
			RecordType:              "symbol",
			ID:                      id,
			StableIDVersion:         StableSymbolIDVersion,
			Kind:                    entity.Kind,
			Name:                    shortEntityName(entity.Name),
			QualifiedName:           qualified,
			FilePath:                path,
			StartLine:               entity.StartLine,
			EndLine:                 entity.EndLine,
			Signature:               entity.Signature,
			BodyHash:                entity.BodyHash,
			Language:                language,
			ContainerID:             containerID,
			Local:                   entity.Local,
			vue:                     entity.vue,
			sourceStartByte:         entity.sourceStartByte,
			sourceEndByte:           entity.sourceEndByte,
			jsBlock:                 entity.jsBlock,
			jsObjectOwner:           entity.jsObjectOwner,
			nameLine:                entityNameLineWithin(entity),
			declarationLine:         entityDeclarationLineWithin(entity),
			bodyless:                entity.bodyless,
			cPlusPlusOwners:         append([]string(nil), entity.cPlusPlusOwners...),
			cPlusPlusDefinitionName: entity.cPlusPlusDefinitionName,
			cLinkage:                entity.cLinkage,
		}
		// Carried for every language: the parser marks parameterNamesKnown only
		// when it actually read the names off the parse tree, so a grammar with
		// no recognizable parameter list still falls back to the signature regex
		// downstream rather than reporting an empty list as authoritative.
		symbol.parameterNames = append([]string(nil), entity.parameterNames...)
		symbol.parameterNamesKnown = entity.parameterNamesKnown
		symbol.paramTypeText = entity.paramTypeText
		symbol.returnTypeText = entity.returnTypeText
		symbol.signatureTypesKnown = entity.signatureTypesKnown
		symbols = append(symbols, symbol)
		byName[qualified] = id
	}
	return symbols
}

// syntheticBoundarySymbols returns the derived route/tool/workflow boundary
// symbols for a file, plus whether stop fired before it finished. The
// tool-handler loop below visits every already-parsed symbol (it reads only
// identifiers, never the body), so it is polled every stopPollStride symbols
// like the other whole-corpus loops in this package (see parser.go); a file
// with an unusually large symbol count is the only way this pass takes long
// enough for a cancellation to matter. On a stop the caller must drop the file
// atomically — a partial synthetic list appended to a complete entity list
// would read as a complete file that simply has no boundary symbols.
func syntheticBoundarySymbols(repoKey, path, language, content string, fileSymbols []SymbolRecord, stop func() bool) ([]SymbolRecord, bool) {
	var symbols []SymbolRecord
	if route := webRouteBoundary(path); route != "" {
		source := routeBoundarySource(path, language, fileSymbols)
		symbols = append(symbols, SymbolRecord{
			RecordType:      "symbol",
			ID:              symbolID(repoKey, language, path, "route", route),
			StableIDVersion: StableSymbolIDVersion,
			Kind:            "route",
			Name:            route,
			QualifiedName:   route,
			FilePath:        path,
			StartLine:       source.StartLine,
			EndLine:         source.EndLine,
			Signature:       "route " + route,
			BodyHash:        hash(normalize(content)),
			Language:        language,
			ContainerID:     source.ContainerID,
			sourceStartByte: source.sourceStartByte,
			sourceEndByte:   source.sourceEndByte,
			declarationLine: source.declarationLine,
		})
	}
	for i, source := range fileSymbols {
		if i%stopPollStride == 0 && stopped(stop) {
			return nil, true
		}
		if !looksLikeToolHandler(source) {
			continue
		}
		symbols = append(symbols, SymbolRecord{
			RecordType:      "symbol",
			ID:              symbolID(repoKey, language, path, "tool", source.QualifiedName),
			StableIDVersion: StableSymbolIDVersion,
			Kind:            "tool",
			Name:            source.Name,
			QualifiedName:   source.QualifiedName,
			FilePath:        path,
			StartLine:       source.StartLine,
			EndLine:         source.EndLine,
			Signature:       "tool " + source.QualifiedName,
			BodyHash:        source.BodyHash,
			Language:        language,
			ContainerID:     source.ID,
			sourceStartByte: source.sourceStartByte,
			sourceEndByte:   source.sourceEndByte,
			// A tool keeps its handler's name and coordinates, so the handler's name token is its
			// name token too. Routes and workflows (above and below) are named by the path, a
			// spelling no source token carries, and keep no name line. All three keep their source's
			// declaration line, so the relation scans and the file-level masking read a synthetic
			// record from the same line as the symbol it stands on.
			nameLine:        source.nameLine,
			declarationLine: source.declarationLine,
		})
	}
	if workflow := applicationWorkflowBoundary(path); workflow != "" {
		source := routeBoundarySource(path, language, fileSymbols)
		symbols = append(symbols, SymbolRecord{
			RecordType:      "symbol",
			ID:              symbolID(repoKey, language, path, "workflow", workflow),
			StableIDVersion: StableSymbolIDVersion,
			Kind:            "workflow",
			Name:            workflow,
			QualifiedName:   workflow,
			FilePath:        path,
			StartLine:       source.StartLine,
			EndLine:         source.EndLine,
			Signature:       "workflow " + workflow,
			BodyHash:        hash(normalize(content)),
			Language:        language,
			ContainerID:     source.ContainerID,
			sourceStartByte: source.sourceStartByte,
			sourceEndByte:   source.sourceEndByte,
			declarationLine: source.declarationLine,
		})
	}
	return symbols, false
}

type routeSource struct {
	StartLine       int
	EndLine         int
	ContainerID     string
	sourceStartByte int
	sourceEndByte   int
	declarationLine int
}

type resolvedCallTarget struct {
	SymbolRecord
	Confidence float64
	Reason     string
	Resolution string
	Scope      string
}

func callableTargetKind(kind string) bool {
	return kind == "function" || kind == "method" || typeLikeKind(kind)
}

func routeBoundarySource(path, language string, fileSymbols []SymbolRecord) routeSource {
	file := FileRecord{Path: path, Language: language}
	sourceID := routeBoundarySourceID("", file, fileSymbols)
	for _, symbol := range fileSymbols {
		if symbol.ID == sourceID {
			return routeSource{StartLine: symbol.StartLine, EndLine: symbol.EndLine, ContainerID: symbol.ID, sourceStartByte: symbol.sourceStartByte, sourceEndByte: symbol.sourceEndByte, declarationLine: symbol.declarationLine}
		}
	}
	return routeSource{StartLine: 1, EndLine: 1}
}

// localReachable enforces lexical nesting in name-match call resolution: a
// function-local (nested/closure) callable is only reachable from within its
// enclosing function. JS/TS also admits calls by siblings in that closure.
// Non-local callables are always reachable. This kills the dominant cross-scope
// false edges (e.g. every decorator factory's nested `decorator`/`new_func`
// name-matching each other) without a full scope resolver.
func localReachable(from, to SymbolRecord) bool {
	if !to.Local {
		return true
	}
	// JS function declarations are visible to siblings in the same
	// composable or setup-store closure, even before the declaration.
	if to.Kind == "function" && from.ContainerID != "" && to.ContainerID == from.ContainerID && jsImporterExtension(filepath.Ext(from.FilePath)) {
		block := to.jsBlock
		return to.FilePath == from.FilePath && (block.end == 0 ||
			int(block.start) <= from.sourceStartByte && from.sourceStartByte < int(block.end))
	}
	return to.FilePath == from.FilePath && relationStartLine(from) <= relationStartLine(to) && relationStartLine(to) <= from.EndLine
}

// implicitReceiverLanguage reports whether a bare `name()` call can mean
// `this.name()` (an implicit-receiver method call). In such languages a bare
// call legitimately targets a method, so it must not be excluded from name-match
// resolution; in Go/Python/JS/TS a method call always carries an explicit
// receiver and is handled by receiverCallRelations instead.
func implicitReceiverLanguage(lang string) bool {
	switch lang {
	case "Java", "C#", "C++", "Dart", "Elixir", "Groovy", "Kotlin", "Scala", "Ruby", "Swift":
		return true
	}
	return false
}

// allowMethodTargets relaxes the "a bare name() never resolves to a method"
// rule. It must stay false for CALLS resolution (a receiver-less call is a
// function, not a class method), but the DATA_FLOWS argument-forward path
// resolves the *called* symbol of `obj.method(arg)` — which legitimately is a
// method — so it passes true. Folding that distinction into one resolver kept
// the data-flow path from silently dropping the `arg -> method` flow.
// nameCallMayTargetMethod reports whether a name-resolved call (a bare `name()`
// or a path-qualified `Type::name()`) can legitimately bind to a *method*, so
// methods must NOT be excluded from name-match resolution for that language:
//   - implicit-receiver languages: bare `name()` means `this.name()`;
//   - Rust: `Type::name()` / `Trait::name()` path calls and associated
//     functions are written explicitly and resolve to the method by name.
//
// In Go/Python/JS/TS a method call always carries an explicit `.`-receiver and
// is handled by receiverCallRelations instead, so methods stay excluded there.
// (Ported from fix/rust-call-resolution ad6ca4d onto the current gate shape.)
func nameCallMayTargetMethod(lang string) bool {
	return implicitReceiverLanguage(lang) || lang == "Rust"
}

// A namespace declaration is a top-level form, so it starts at column 0. `rec`
// is allowed between the keyword and the path (`namespace rec X.Y`).
var fsharpNamespaceDeclPattern = regexp.MustCompile(`(?m)^namespace[ \t]+(?:rec[ \t]+)?([A-Za-z_][A-Za-z0-9_'.]*)[ \t]*\r?$`)

// fsharpModuleAbbreviationPattern matches an F# module abbreviation
// (`module Json = Newtonsoft.Json`), which binds a LOCAL name to a module or
// namespace path. The right-hand side is captured so the verbose nested-module
// BLOCK form can be told apart by the one word that heads it; a plain
// `module Nested =` heading a block has nothing after the `=` at all.
//
// The right-hand side used to be required to start with an UPPERCASE letter,
// which is not what distinguishes an abbreviation -- it is only how the paths
// in the common case happen to be spelled. F# writes the global namespace with
// the lowercase keyword `global` (`module Json = global.Newtonsoft.Json`), and
// lets a module or namespace be named in lowercase or with a leading
// underscore, so every one of those abbreviations was missed and the alias it
// binds went unrecorded. A missed abbreviation is not a neutral omission: the
// qualifier is then classified by the project's module declarations alone, so
// `Json.serialize` under `module Json = global.Newtonsoft.Json` was pinned to
// an unrelated project module named `Json`.
//
// The WHOLE dotted right-hand side is captured, not just the word that heads
// it, because the path is what the abbreviation binds the name TO. Keeping only
// the first segment was enough to tell an abbreviation from a `begin` block but
// left `module Json = Deep.Serde` indistinguishable from `module Json = Deep`,
// so the alias could not be followed to the module it actually names.
//
// No accessibility modifier is accepted between `module` and the name, unlike
// the `let` binding below. F# parses `module private Json = Serde` and then
// rejects it outright -- FS0536, "The 'private' accessibility attribute is not
// allowed on module abbreviation. Module abbreviations are always private."
// (`pars.fsy` raises it from the abbreviation branch of the `moduleIntro EQUALS
// namedModuleDefnBlock` rule). An abbreviation therefore never carries one, and
// accepting the spelling would only invent an alias out of a line that does not
// compile. `module private Json =` heading a nested module BLOCK stays outside
// this pattern for the reason every block does: it has no path after the `=`.
var fsharpModuleAbbreviationPattern = regexp.MustCompile(`(?m)^[ \t]*module[ \t]+([A-Za-z_][A-Za-z0-9_']*)[ \t]*=[ \t]*([A-Za-z_][A-Za-z0-9_']*(?:\.[A-Za-z_][A-Za-z0-9_']*)*)`)

func fsharpModuleAbbreviationTargetIgnored(target string) bool {
	switch target {
	case "begin", "do", "exception", "external", "let", "module", "namespace", "open", "type", "val":
		return true
	default:
		return false
	}
}

// fsharpValueBindingPattern matches a `let`/`use` VALUE binding
// (`let Json = Newtonsoft.Json.JsonConvert`, `let Json : JsonConvert = ...`),
// which also binds the name lexically. A function binding carries parameters
// between the name and the `=`, so it never matches here -- its parameters are
// read by fsharpFunctionParameterNames instead, which is the only other thing
// a `let` line can bind.
//
// The bang forms `let!` and `use!` are the same binding written inside a
// computation expression (`let! Json = fetch ()` in an `async { ... }`), with
// the same ordered, offside-delimited scope. Requiring the bare keyword missed
// every one of them, so a qualifier the CE had rebound was still classified by
// the project's module declarations and pinned `Json.serialize` to an unrelated
// project module named `Json`.
//
// The modifiers before the name are captured rather than skipped because `rec`
// changes the binding's SCOPE: without it the name is invisible inside its own
// initializer, with it the name is in scope there. `rec` was not accepted at
// all, so `let rec Json = ...` bound nothing and its own body was classified by
// the project's module declarations alone.
//
// They are spelled in F#'s own order rather than as a set of interchangeable
// words, because F# fixes that order: `let` takes `rec`, then the binding takes
// `inline`, then `mutable`, and the accessibility modifier is part of the
// PATTERN, so it stands last of all, immediately before the name --
// `let rec inline mutable private Json = ...`. Writing it anywhere else
// (`let private rec Json = ...`) is a syntax error, so a line spelled that way
// is not F# and no shadow is invented for it.
//
// Accessibility was missing entirely, which is the same class of miss as `rec`
// and not a neutral one: `let private Json = ...` bound nothing, so the
// qualifier was classified by the project's module declarations alone and
// `Json.serialize` was pinned to an unrelated project module named `Json` over
// the `serialize` the binding leaves in scope. The gap also split one `let`
// line in half -- fsharpFunctionHeaderPattern has always read `private`, so an
// accessibility-modified FUNCTION bound its parameters while an
// accessibility-modified VALUE bound nothing at all.
var fsharpValueBindingPattern = regexp.MustCompile(`(?m)^[ \t]*(?:let|use)!?[ \t]+((?:rec[ \t]+)?(?:inline[ \t]+)?(?:mutable[ \t]+)?(?:(?:private|internal|public)[ \t]+)?)([A-Za-z_][A-Za-z0-9_']*)[ \t]*(?::[^=\n]*)?=`)

// fsharpShadowBinding is one name a file binds lexically, together with the
// lines that binding governs. F# scoping is ordered and offside-based: a
// binding is invisible to everything written above it, and it dies at the
// dedent that closes the block it was written in.
type fsharpShadowBinding struct {
	name string
	// target is the module path a module ABBREVIATION binds the name to
	// (`Newtonsoft.Json` for `module Json = Newtonsoft.Json`). Every other
	// binder -- a value binding, a function parameter -- binds a value rather
	// than a module and leaves this empty.
	target string
	// fromLine is the first line the binding shadows the name on, 1-based in
	// file coordinates. That is NOT always the line the binding is written on:
	// a non-recursive `let` is not in scope inside its own initializer, so its
	// shadow starts only once the right-hand side has ended.
	fromLine int
	// fromColumn is the 0-based byte column ON fromLine from which the shadow
	// applies; earlier columns of that line are outside it. It is 0 for every
	// binding whose scope starts at a whole line, which is all of them but one:
	// `let Json = value in Json.serialize x` writes the initializer and the body
	// the binding governs on the SAME line, so the line cannot answer both ends
	// of it and the start has to be a point rather than a line.
	fromColumn int
	// throughLine is the last line the binding still shadows the name on.
	throughLine int
}

// fsharpFileShadowBindings lists the bindings this file makes, so a dotted
// prefix spelling one of them can be recognised as NOT naming a project module
// at the call sites the binding actually reaches.
//
// A qualifier was classified by the project's module declarations alone, which
// is the wrong question whenever the file rebinds the name: with
// `module Json = Newtonsoft.Json` (or `let Json = ...`) above a call and an
// unrelated project module `Json` elsewhere, `Json.serialize` was held to the
// project module and fabricated the edge into it. The local binding wins in F#'s
// own scoping, so the qualifier names the alias, not the module, and belongs in
// the same class as `System.Text.encode` and `svc.encode`: it names no project
// module, so it records bare and resolves unrestricted rather than being pinned
// to a module the source never meant.
//
// Each binding keeps its position because a file-wide set answers the question
// in the wrong place as well as the right one. A `let Json = ...` inside ONE
// function, or written BELOW the call, un-qualified every `Json.serialize` in
// the file; and since a bare qualifier resolves unrestricted, those calls did
// not merely lose a restriction, they bound whatever same-name definition sat
// nearest instead of the module the source named.
//
// Every comment and literal form is masked first, because a binding has to be
// WRITTEN to bind: only block comments were, so a `let Json = ...` line carried
// inside a triple-quoted or verbatim string -- the shapes that reach a whole
// line of their own, since a literal spanning newlines puts arbitrary text at
// the head of a line -- was collected as a real binder, and so was a
// `module Json = Newtonsoft.Json` there, which additionally REDIRECTED the
// qualifier. A `//` comment reaches the parameter pass the same way, because
// the region between a header's name and its `=` swallows a trailing comment
// when the `=` continues on the next line. A phantom shadow is the
// wrong-definition direction rather than a lost restriction: a shadowed
// qualifier records bare and resolves unrestricted, so the call binds whatever
// same-name definition sits nearest instead of the module the source wrote.
//
// The two maskers are length- and newline-preserving, which is what makes them
// usable here: shadow bindings carry LINE NUMBERS, and the offside-rule scope
// walk reads indentation, so blanking has to leave every line where it was.
//
// Bindings are per file because F# `let` and module abbreviations are lexically
// scoped to the file that writes them, unlike module declarations themselves,
// which are project-scoped.
func fsharpFileShadowBindings(content string) []fsharpShadowBinding {
	lines := strings.Split(maskFSharpLiteralsAndLineComments(maskFSharpBlockComments(content)), "\n")
	var bindings []fsharpShadowBinding
	for index, line := range lines {
		if name, target, recursive := fsharpShadowBindingAt(line); name != "" {
			// F# `let` is not recursive: the name a binding introduces is not
			// in scope inside the initializer that defines it, so
			// `let Json = Json.serialize x` still names the project module on
			// its right-hand side and only rebinds the name below. Starting the
			// shadow on the binding line read that qualifier as the new value,
			// and a shadowed qualifier records bare and resolves unrestricted --
			// the wrong-definition direction, an edge into whatever `serialize`
			// sat nearest rather than the module the source wrote. `rec` asks
			// for exactly the opposite rule and keeps the binding line.
			fromLine, fromColumn := fsharpBindingScopeStart(lines, index, recursive)
			bindings = append(bindings, fsharpShadowBinding{
				name:        name,
				target:      target,
				fromLine:    fromLine,
				fromColumn:  fromColumn,
				throughLine: fsharpBindingScopeEnd(lines, index),
			})
			continue
		}
		// A `let` whose pattern is a TUPLE binds every name in it, and each one
		// shadows exactly as a single-name binding does: `let (Json, code) =
		// parse s` names the bound value below it, not the project module
		// `Json`. Only a single name was recognised, so the whole line bound
		// nothing and the qualifier was classified by the project's module
		// declarations alone -- the fabricated-edge direction, into an
		// unrelated project module named `Json`.
		//
		// Their scope is a `let`'s, not a parameter's: the same offside block,
		// and the same exclusion from the initializer, which is why they are
		// collected here rather than through the parameter pass. `let rec` does
		// not apply -- F# admits `rec` only on a binding that names a single
		// value or function -- so a destructured binding is never recursive.
		if names := fsharpDestructuringBindingNames(line); len(names) > 0 {
			fromLine, fromColumn := fsharpBindingScopeStart(lines, index, false)
			throughLine := fsharpBindingScopeEnd(lines, index)
			for _, name := range names {
				bindings = append(bindings, fsharpShadowBinding{
					name:        name,
					fromLine:    fromLine,
					fromColumn:  fromColumn,
					throughLine: throughLine,
				})
			}
			continue
		}
		// A function binding binds its PARAMETERS, and they shadow exactly as a
		// `let` does: `let run (Json: JsonConvert) x = Json.serialize x` names
		// the parameter, not the project module `Json`. Their scope is the body
		// the header opens rather than the block the header sits in, so it is
		// closed by the next line at the header's OWN indent -- the sibling
		// binding after the function -- not only by a dedent past it.
		//
		// A parameter is bound by the HEADER, not by an initializer, so unlike
		// a `let` it shadows from the header line itself: the body of
		// `let run (Json: JsonConvert) x = Json.serialize x` is written there.
		//
		// The header is read as a LOGICAL line, because F# lets one span
		// several physical ones. Parameter extraction ended at the `=` and
		// gave up on a line that had none, so `let run` followed by an
		// indented `(Json: JsonConvert) =` bound nothing at all and the
		// qualifier was classified by the project's module declarations alone
		// -- the fabricated-edge direction again, into an unrelated project
		// module `Json`.
		for _, name := range fsharpFunctionParameterNames(fsharpJoinedFunctionHeader(lines, index)) {
			bindings = append(bindings, fsharpShadowBinding{
				name:        name,
				fromLine:    index + 1,
				throughLine: fsharpParameterScopeEnd(lines, index),
			})
		}
	}
	return bindings
}

// fsharpShadowBindingAt returns the name this line binds lexically; when the
// binder is a module abbreviation, the module path it binds that name TO; and
// whether the binding is RECURSIVE, which decides whether it shadows inside its
// own initializer. A name bound to no module path -- a value, a parameter --
// comes back with an empty target. The name is empty if the line binds nothing.
//
// A module abbreviation is never recursive: `module Json = Newtonsoft.Json`
// resolves its right-hand side in the scope OUTSIDE itself, exactly as a
// non-recursive `let` does.
func fsharpShadowBindingAt(line string) (string, string, bool) {
	if match := fsharpModuleAbbreviationPattern.FindStringSubmatch(line); match != nil {
		// A module element on the same physical line still starts a nested module
		// BLOCK: `module M = let value = 1`. Its leading keyword is not a path
		// being aliased. Treating `let` as the target made M shadow the real nested
		// module and left `M.value` free to bind an unrelated same-named symbol.
		if fsharpModuleAbbreviationTargetIgnored(match[2]) {
			return "", "", false
		}
		return match[1], match[2], false
	}
	if match := fsharpValueBindingPattern.FindStringSubmatch(line); match != nil {
		return match[2], "", slices.Contains(strings.Fields(match[1]), "rec")
	}
	return "", "", false
}

// fsharpBindingScopeStart returns the first POINT -- line and 0-based byte
// column on it -- from which the binding written on lines[index] shadows its
// name.
//
// Three of the four answers are whole lines and were already settled: `rec`
// asks for the binding's own line, because the name is in scope inside its own
// body; without it the shadow starts on the line after the initializer ends,
// because the name is invisible in the right-hand side that defines it; and a
// PARAMETER, which does not pass through here, shadows from its header line.
//
// The fourth is `let name = initializer in body`, and it is why a column is
// needed at all. F# scope starts at a point in the token stream, not at a line
// boundary; the line was only ever a workable approximation of it, and the
// explicit `in` is the shape that breaks the approximation by writing the
// initializer and the body it governs on ONE line. Rounding the start up to
// the next line put the body outside the shadow, so `let Json = value in
// Json.serialize x` -- a call the binding plainly reaches -- was classified by
// the project's module declarations and pinned to an unrelated module `Json`.
// Rounding it down to the whole line instead would break the other direction
// that is already pinned: `let Json = Json.serialize x in Json` must keep its
// right-hand side OUT of the shadow. Only a column answers both, so the start
// is the column just past the `in`.
func fsharpBindingScopeStart(lines []string, index int, recursive bool) (int, int) {
	if recursive {
		return index + 1, 0
	}
	if column, explicit := fsharpLetInBodyColumn(lines[index]); explicit {
		return index + 1, column
	}
	return fsharpInitializerEnd(lines, index) + 1, 0
}

// fsharpLetInBodyColumn returns the column at which the body of an explicit
// `let ... = ... in <body>` begins on this line, and whether the line writes
// one. The `in` taken is the one this binding's own initializer reaches, and
// finding it needs a DEPTH count rather than a first-match: an initializer may
// itself open bindings, and each of those consumes an `in` of its own before
// this binding's arrives.
//
// Taking the first one instead read the wrong keyword whenever the initializer
// nested a binding of its own. In `let Json = let x = 1 in Json.serialize x`
// the only `in` on the line closes the INNER `let x`, so the whole line is
// still the outer binding's initializer and `Json` is unavailable across all of
// it; starting the shadow past that `in` moved it EARLIER than the binding and
// pinned the call to the local value instead of the project module `Json`.
// That is the fabricated-edge direction, not the narrow one. Counting `let`
// and `use` opened after the first `=` and spending one per `in` gives the
// outer binding its own keyword back: the line above now opens no body at all,
// and `let a = let x = 1 in x in a + 1` takes the SECOND `in`, not the first.
//
// Everything before the `in` that is taken belongs to an initializer, and
// everything after it is governed by this binding, so a shadow that starts
// there can only be too late, never too early -- which is what the count
// restores.
//
// A top-level `for` before the `in` means the `in` is a SEQUENCE iterator
// (`let total = for x in xs do count x`), not the keyword that opens a binding
// body, so the line is declined: the loop body is still the initializer, and
// the binding is not in scope there. `in` inside brackets is left alone for the
// same reason -- a `for` or a nested `let` written inside a comprehension,
// sequence expression or parenthesised group is not this binding's body.
//
// A nested binding that spends no `in` -- a computation expression's `let!`,
// which is closed by the line ending rather than by a keyword -- leaves the
// count one too high and the line is declined. That is the narrow answer: a
// missed shadow leaves the previous classification standing, while an invented
// one moves a call to a different definition.
//
// The line reaching here has already been through both maskers, so an `in`
// written inside a string or a comment is blanked and cannot be seen.
func fsharpLetInBodyColumn(line string) (int, bool) {
	depth, afterEquals, nested := 0, false, 0
	for index := 0; index < len(line); {
		if fsharpWordByte(line[index]) {
			end := index
			for end < len(line) && fsharpWordByte(line[end]) {
				end++
			}
			if depth == 0 {
				switch line[index:end] {
				case "for":
					return 0, false
				case "let", "use":
					if afterEquals {
						nested++
					}
				case "in":
					if afterEquals {
						if nested == 0 {
							return end, true
						}
						nested--
					}
				}
			}
			index = end
			continue
		}
		switch line[index] {
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth > 0 {
				depth--
			}
		case '=':
			if depth == 0 {
				afterEquals = true
			}
		}
		index++
	}
	return 0, false
}

// fsharpWordByte reports whether the byte can stand inside an F# identifier.
// The apostrophe is one of them (`xs'`), which is what keeps a name ending in
// `in` or `for` from being read as the keyword.
func fsharpWordByte(character byte) bool {
	return character == '\'' || isIdentifierByte(character)
}

// fsharpDestructuringBindingHeadPattern matches the keyword and modifiers that
// open a `let`/`use` binding, stopping at the pattern it binds. It is the same
// head fsharpValueBindingPattern reads, minus the single NAME that pattern
// requires next, so the shapes a name cannot describe are reachable.
var fsharpDestructuringBindingHeadPattern = regexp.MustCompile(`^[ \t]*(?:let|use)!?[ \t]+(?:(?:rec|inline|mutable|private|internal|public)[ \t]+)*`)

// fsharpDestructuringBindingNames lists the names a `let`/`use` binding whose
// pattern is a TUPLE binds -- `let (Json, code) = parse s`, and the same
// pattern written without its parentheses, `let Json, code = parse s`.
//
// The pattern must be a single parenthesised group, or a top-level
// comma-separated list; a parenthesised one is then read by the same
// fsharpParameterGroupBinders that reads a group in PARAMETER position, and
// admits exactly what that function admits -- names, tuples and their
// nestings, `as`, and a union-case application (`let (Ok Json) = result`
// binds `Json`). A parameter and a `let` pattern are the same grammar
// production, so reading a shape as binders in one and not the other is an
// inconsistency, not a safety margin.
//
// Shapes the group reader declines are declined here too, for refinement 4's
// reason -- a name standing in a pattern position need not be a binder, and
// binding one that is really a union case un-qualifies calls that legitimately
// name a module of that name. Two more are declined by this function's own
// region test, which requires a SINGLE group and so never reaches the reader:
//
//   - A RECORD pattern (`let { Result = Json } = r`). The name stands after a
//     field's own `=`, which is a nested pattern position in the fullest sense:
//     `let { Result = Error } = r` matches the nullary case `Error` and binds
//     nothing at all, and nothing on the line tells the two apart. The braces
//     are shared with computation, object and anonymous-record expressions and
//     the field label may itself be dotted, so the form is not even closed by
//     its brackets.
//   - A LIST or ARRAY pattern (`let [a; Json] = xs`, `let [| a; Json |] = xs`).
//     Same nested pattern position, and the form is refutable by construction,
//     so it is never a plain destructuring of a known shape.
//   - A CONS pattern (`let head :: Json = xs`) -- refutable in the same way.
//   - An `as` pattern written outside the group (`let (a, b) as Json = pair`),
//     whose binder is unambiguous but whose region is a group followed by more
//     text, which is also how an operator definition and an active pattern are
//     told apart from a destructuring. Inside a group -- a parameter's
//     `(pair as Json)` -- `as` IS read.
//
// A pattern spread over several lines is declined too: with no `=` on the line
// there is no region to read, and the narrow answer keeps the previous
// classification rather than inventing a shadow.
func fsharpDestructuringBindingNames(line string) []string {
	head := fsharpDestructuringBindingHeadPattern.FindString(line)
	if head == "" {
		return nil
	}
	region, found := fsharpParameterRegion(line[len(head):])
	if !found {
		return nil
	}
	// A top-level comma is the tuple written without parentheses. Reading it
	// first keeps `let f (a, b) c = ...` out: that comma sits inside the
	// parameter's brackets, so the header falls through to the parameter pass
	// that owns it.
	if parts := fsharpSplitTopLevel(region, ','); len(parts) > 1 {
		var names []string
		for _, part := range parts {
			if name := fsharpParameterBinderName(part); name != "" {
				names = append(names, name)
			}
		}
		return names
	}
	// A parenthesised pattern binds only when the parentheses are the WHOLE
	// region: `let (a, Json) = ...` is a tuple binding, while `let f (a, b) =
	// ...` names a function and `let (|Even|Odd|) n = ...` an active pattern,
	// both of which carry text outside the group and belong to other passes.
	pattern := strings.TrimSpace(region)
	if !strings.HasPrefix(pattern, "(") || !strings.HasSuffix(pattern, ")") {
		return nil
	}
	return fsharpParameterGroupBinders(pattern)
}

// fsharpFunctionHeaderPattern matches the head of a `let`/`use` FUNCTION
// binding: the keyword, any modifiers, the name it binds, and the whitespace
// before its first parameter. A VALUE binding writes `=` or a type annotation
// straight after the name, so the two forms stay disjoint and a line is read as
// one or the other, never both.
var fsharpFunctionHeaderPattern = regexp.MustCompile(`^[ \t]*(?:let|use)!?[ \t]+(?:(?:rec|inline|mutable|private|internal|public)[ \t]+)*[A-Za-z_][A-Za-z0-9_']*[ \t]+`)

// fsharpParameterBinderPattern matches a parameter that is a plain name,
// carrying an optional type annotation (`Json`, `Json: JsonConvert`). Only the
// NAME is captured: `let run (x: Json) = Json.serialize x` binds `x` and merely
// MENTIONS the type `Json`, so reading an annotation as a binder would shadow a
// qualifier nothing rebound -- and a shadowed qualifier resolves unrestricted,
// which binds whatever same-name definition sits nearest instead of the module
// the source wrote.
var fsharpParameterBinderPattern = regexp.MustCompile(`^[ \t]*([A-Za-z_][A-Za-z0-9_']*)[ \t]*(?::.*)?$`)

// fsharpFunctionParameterNames lists the names a function header binds through
// its parameters. A parameter shadows a module qualifier exactly as a `let`
// does -- `let run (Json: JsonConvert) x = Json.serialize x` names the
// parameter -- but only value bindings were recognised, so the qualifier was
// classified by the project's module declarations alone and the call was pinned
// to an unrelated project module named `Json`.
//
// Each whitespace-separated group is one parameter, and what a group binds is
// fsharpPatternComponentBinders' answer: a name, a tuple and its nestings, an
// `as` pattern, or the arguments of a union-case application. A list, record,
// cons, or/and pattern is left unbound, because a name standing there need not
// be a binding at all: `Some`, `None` and `Error` are union CASES, and binding
// them would un-qualify calls that legitimately name a module of that name.
// Missing a shadow leaves the previous answer; inventing one changes a call's
// target, so the unmodelled shapes stay out.
func fsharpFunctionParameterNames(line string) []string {
	header := fsharpFunctionHeaderPattern.FindString(line)
	if header == "" {
		return nil
	}
	region, found := fsharpParameterRegion(line[len(header):])
	if !found {
		return nil
	}
	var names []string
	for _, group := range fsharpSplitTopLevel(region, ' ', '\t') {
		names = append(names, fsharpParameterGroupBinders(group)...)
	}
	return names
}

// fsharpParameterRegion returns the parameter text of a function header: what
// stands between the name and the `=` that opens the body. Brackets are counted
// so a `=` inside an attribute is not mistaken for the one ending the header,
// and a top-level `:` ends the region too because what follows it is the RETURN
// type, not a parameter. A header split across lines carries no `=` on this
// line and binds nothing here -- the narrow answer, which keeps the previous
// classification rather than inventing a shadow.
func fsharpParameterRegion(rest string) (string, bool) {
	depth := 0
	for index := 0; index < len(rest); index++ {
		switch rest[index] {
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth > 0 {
				depth--
			}
		case ':', '=':
			if depth == 0 {
				return rest[:index], true
			}
		}
	}
	return "", false
}

// fsharpBindingKeywordPattern matches the keyword that can open a `let`/`use`
// header, with the whitespace that must follow it. It is deliberately weaker
// than fsharpFunctionHeaderPattern, which also demands whitespace AFTER the
// bound name and so declines the very line this bug is about: `let run`, whose
// parameters are written on the lines below it.
var fsharpBindingKeywordPattern = regexp.MustCompile(`^[ \t]*(?:let|use)!?[ \t]`)

// fsharpFunctionHeaderContinuationLines bounds how far a header is followed
// down the file. A parameter list that long does not exist; the bound is what
// stops a `let` whose `=` never arrives from swallowing the rest of the block.
const fsharpFunctionHeaderContinuationLines = 32

// fsharpJoinedFunctionHeader returns the LOGICAL header line that begins on
// lines[index]: the line itself when it already carries the `=` (or the
// top-level `:` introducing a return type) that ends a header, and otherwise
// that line joined with the lines below it up to the one that does.
//
// F# writes a long signature across several lines, and a parameter binds a
// qualifier from wherever it is written:
//
//	let run
//	    (Json: JsonConvert)
//	    (x: int) =
//	    Json.serialize x
//
// Read one physical line at a time, `let run` has no `=` and bound nothing, so
// `Json` was not recorded as shadowing and the call was pinned to whatever
// project module happened to be named `Json`.
//
// The join follows the offside rule, which is what makes it safe: a
// continuation of a header is indented PAST the `let` that opens it, so the
// first following line back at the header's own indent -- the sibling binding
// -- stops the join, and a blank line stops it too. Only a line that opens a
// binding is followed at all, and the join stops at the first `=` outside
// brackets, so it can never reach into a body. Where no such line is found the
// caller reads no parameter region and binds nothing, which is the narrow
// answer: a missed shadow leaves the previous classification standing, while an
// invented one moves a call to a different definition.
//
// Completeness is judged on the JOINED text rather than the line just added, so
// a header whose parenthesis opens on one line and closes on another is
// followed to its real end instead of stopping inside the brackets.
func fsharpJoinedFunctionHeader(lines []string, index int) string {
	joined := lines[index]
	if !fsharpBindingKeywordPattern.MatchString(joined) {
		return joined
	}
	if _, complete := fsharpParameterRegion(joined); complete {
		return joined
	}
	indent := fsharpIndentWidth(joined)
	for next := index + 1; next < len(lines) && next-index <= fsharpFunctionHeaderContinuationLines; next++ {
		if strings.TrimSpace(lines[next]) == "" || fsharpIndentWidth(lines[next]) <= indent {
			break
		}
		joined += " " + lines[next]
		if _, complete := fsharpParameterRegion(joined); complete {
			break
		}
	}
	return joined
}

// fsharpParameterGroupBinders returns the names one parameter group binds. A
// parenthesised group holds a PATTERN, which is read by fsharpPatternBinders;
// an unparenthesised group is a bare parameter and binds only when it is a
// plain name.
func fsharpParameterGroupBinders(group string) []string {
	trimmed := strings.TrimSpace(group)
	if strings.HasPrefix(trimmed, "(") && strings.HasSuffix(trimmed, ")") {
		return fsharpPatternBinders(trimmed[1 : len(trimmed)-1])
	}
	if name := fsharpParameterBinderName(trimmed); name != "" {
		return []string{name}
	}
	return nil
}

// fsharpPatternBinders returns the names the CONTENTS of a parenthesised
// pattern bind. A top-level comma makes it a tuple, and every component is a
// pattern in its own right.
func fsharpPatternBinders(pattern string) []string {
	if components := fsharpSplitTopLevel(pattern, ','); len(components) > 1 {
		var names []string
		for _, component := range components {
			names = append(names, fsharpPatternComponentBinders(component)...)
		}
		return names
	}
	return fsharpPatternComponentBinders(pattern)
}

// fsharpPatternComponentBinders returns the names one pattern component binds.
// Only names, tuples and their parenthesised nestings were read before, so
// every other shape bound nothing: `let run (Some Json) = Json.serialize x`
// left `Json` unbound and the qualifier resolution pinned the call to an
// unrelated project module named `Json` -- an edge into a definition the source
// never wrote, in place of the value the pattern leaves in scope.
//
// Four shapes are ADMITTED, each because the name it yields cannot be anything
// but a binder:
//
//   - A plain name, with at most a type annotation (`Json`, `Json: JsonConvert`).
//     Only the name is taken; the annotation is a MENTION.
//   - A parenthesised nesting (`(a, (b, Json))`). A tuple inside a tuple is
//     still a tuple, and reading the outer one but not the inner was an
//     omission rather than a margin.
//   - An `as` pattern (`(p as Json)`). F# grammar admits only an identifier
//     after `as`, and it always binds. The pattern to its LEFT is read as a
//     component too, which declines a type test (`(:? Stream as Json)` binds
//     `Json` and not the type `Stream`) without a rule of its own.
//   - A union-case application (`(Some Json)`, `(Response (code, Json))`). The
//     HEAD of an application in pattern position is a case, never a binder, so
//     it is dropped and the arguments are read. This is the one shape a
//     previous round declined that the PARAMETER position argues back: peeling
//     a single-case union in the header (`let handle (Request Json) = ...`) is
//     how F# code uses one, it is irrefutable, and it draws no warning.
//
// The shapes still declined are the ones where a name standing in the pattern
// need not be a binder at all -- `Some`, `None` and `Error` are union CASES,
// and binding one un-qualifies calls that legitimately name a module of that
// name. A shadowed qualifier records bare and resolves unrestricted, so
// inventing a binder does not merely lose a restriction, it binds whatever
// same-name definition sits nearest:
//
//   - The WILDCARD `_`, alone or annotated, which binds nothing by definition.
//   - A RECORD pattern (`{ Result = Json }`). The name stands after a field's
//     own `=`, where `{ Result = Error }` matches the nullary case and binds
//     nothing; the braces are shared with computation, object and
//     anonymous-record expressions, and the field label may be dotted.
//   - A LIST or ARRAY pattern (`[a; Json]`, `[| a; Json |]`) and a CONS
//     pattern (`head :: Json`), refutable by construction and never the plain
//     peeling of a known shape that the union-case form is.
//   - An OR or AND pattern (`Some Json | Other Json`, `a & Json`), whose
//     alternatives are cases as readily as binders.
//   - Anything carrying a top-level `:` the plain-name reader did not consume,
//     which is an annotation on a shape this function does not model, and
//     `?optional`, which exists only on members -- a form this pass never sees,
//     because it reads `let`/`use` headers alone.
func fsharpPatternComponentBinders(component string) []string {
	trimmed := strings.TrimSpace(component)
	if trimmed == "" {
		return nil
	}
	if name := fsharpParameterBinderName(trimmed); name != "" {
		return []string{name}
	}
	if strings.HasPrefix(trimmed, "(") && strings.HasSuffix(trimmed, ")") {
		return fsharpPatternBinders(trimmed[1 : len(trimmed)-1])
	}
	if left, bound, isAs := fsharpAsPatternSplit(trimmed); isAs {
		return append(fsharpPatternComponentBinders(left), bound)
	}
	if fsharpPatternComponentDeclined(trimmed) {
		return nil
	}
	// An application: the head is the union case being matched and every
	// argument after it is a pattern.
	arguments := fsharpSplitTopLevel(trimmed, ' ', '\t')
	if len(arguments) < 2 {
		return nil
	}
	var names []string
	for _, argument := range arguments[1:] {
		names = append(names, fsharpPatternComponentBinders(argument)...)
	}
	return names
}

// fsharpAsPatternSplit splits `<pattern> as <name>` at its LAST top-level `as`,
// which is the one that binds outermost in `a as b as c`. The name it binds is
// reported only when it is a plain identifier, so a line that merely writes the
// word is not read as the keyword.
func fsharpAsPatternSplit(component string) (string, string, bool) {
	depth, keyword := 0, -1
	for index := 0; index < len(component); {
		if fsharpWordByte(component[index]) {
			end := index
			for end < len(component) && fsharpWordByte(component[end]) {
				end++
			}
			if depth == 0 && component[index:end] == "as" {
				keyword = index
			}
			index = end
			continue
		}
		switch component[index] {
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth > 0 {
				depth--
			}
		}
		index++
	}
	if keyword < 0 {
		return "", "", false
	}
	bound := fsharpParameterBinderName(component[keyword+len("as"):])
	if bound == "" {
		return "", "", false
	}
	return component[:keyword], bound, true
}

// fsharpPatternComponentDeclined reports whether a component carries a
// top-level token that puts it in one of the shapes this reader does not model
// -- a list or record body, a cons, an or/and pattern, an annotation the
// plain-name reader did not consume, or an optional parameter. Brackets are
// counted, so the same token written inside a nested group is not read here.
func fsharpPatternComponentDeclined(component string) bool {
	if strings.HasPrefix(component, "[") || strings.HasPrefix(component, "{") {
		return true
	}
	depth := 0
	for index := 0; index < len(component); index++ {
		switch component[index] {
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth > 0 {
				depth--
			}
		case ':', ';', '|', '&', '?':
			if depth == 0 {
				return true
			}
		}
	}
	return false
}

// fsharpParameterBinderName returns the name a parameter binds, or "" when it
// is not a plain name. The wildcard `_` binds nothing.
func fsharpParameterBinderName(text string) string {
	match := fsharpParameterBinderPattern.FindStringSubmatch(text)
	if match == nil || match[1] == "_" {
		return ""
	}
	return match[1]
}

// fsharpSplitTopLevel splits text on the separators, ignoring any that fall
// inside brackets, and drops empty fields.
func fsharpSplitTopLevel(text string, separators ...byte) []string {
	var fields []string
	depth, start := 0, -1
	for index := 0; index < len(text); index++ {
		character := text[index]
		switch character {
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth > 0 {
				depth--
			}
		}
		if depth == 0 && slices.Contains(separators, character) {
			if start >= 0 {
				fields = append(fields, text[start:index])
				start = -1
			}
			continue
		}
		if start < 0 {
			start = index
		}
	}
	if start >= 0 {
		fields = append(fields, text[start:])
	}
	return fields
}

// fsharpBindingScopeEnd returns the last line the binding written on
// lines[index] is still in scope for. F#'s offside rule closes the block a
// binding lives in at the first following line indented less than the binding
// itself, so a function-local binding ends with its function; a binding at its
// module's own level is closed by nothing and reaches the end of the file.
// Blank and comment-only lines carry no indentation of their own, so they never
// close a block.
func fsharpBindingScopeEnd(lines []string, index int) int {
	return fsharpScopeEnd(lines, index, false)
}

// fsharpInitializerEnd returns the last line of the initializer belonging to the
// binding written on lines[index] -- the whole right-hand side, which the
// offside rule writes as the block that line opens and the first following line
// back at the binding's own indent closes. A single-line binding therefore ends
// on its own line, and a binding whose right-hand side runs on ends with the
// last continuation line.
//
// This is what a non-recursive binding is NOT in scope for. It is the same
// offside question a parameter's body asks, so it shares the rule, but it is a
// different question and is asked at the other end of the binding.
func fsharpInitializerEnd(lines []string, index int) int {
	return fsharpScopeEnd(lines, index, true)
}

// fsharpParameterScopeEnd returns the last line the parameters declared by the
// header on lines[index] are still in scope for. A parameter lives in the body
// the header OPENS, and that body is written indented past the header, so the
// next line back at the header's own indent -- the sibling `let` after the
// function -- already ends it. Reusing the `let` rule instead would carry a
// top-level function's parameters to the end of the file and un-qualify every
// call below it, which is the wrong-definition direction of this same bug.
func fsharpParameterScopeEnd(lines []string, index int) int {
	return fsharpScopeEnd(lines, index, true)
}

func fsharpScopeEnd(lines []string, index int, closedByOwnIndent bool) int {
	indent := fsharpIndentWidth(lines[index])
	for i := index + 1; i < len(lines); i++ {
		trimmed := strings.TrimSpace(lines[i])
		if trimmed == "" || strings.HasPrefix(trimmed, "//") {
			continue
		}
		width := fsharpIndentWidth(lines[i])
		if width < indent || (closedByOwnIndent && width == indent) {
			return i
		}
	}
	return len(lines)
}

func fsharpIndentWidth(line string) int {
	return len(line) - len(strings.TrimLeft(line, " \t"))
}

// newlineOffsets lists the byte offset of every newline in text, so a byte
// offset can be turned into a line number by a binary search instead of by
// re-counting the text once per call site.
func newlineOffsets(text string) []int {
	var offsets []int
	for start := 0; start < len(text); {
		index := strings.IndexByte(text[start:], '\n')
		if index < 0 {
			break
		}
		offsets = append(offsets, start+index)
		start += index + 1
	}
	return offsets
}

// lineAtOffset returns the 1-based line offset falls on, given the newline
// offsets of the same text.
func lineAtOffset(newlines []int, offset int) int {
	return sort.SearchInts(newlines, offset) + 1
}

// resolveJuliaSameContainerMethodCallTargets is a conservative fallback for
// module-scoped Julia definitions, which the parser represents as methods.
// found distinguishes "no module candidate" from ambiguous overloads, while
// blocked prevents a shadowed name from falling through to an external edge.
func resolveJuliaSameContainerMethodCallTargets(name string, from SymbolRecord, sameFile []SymbolRecord, localBindings map[string]struct{}) (targets []resolvedCallTarget, found, blocked bool) {
	if from.Language != "Julia" || from.Kind != "method" || from.Local || from.ContainerID == "" {
		return nil, false, false
	}
	if localBindings == nil {
		return nil, false, false
	}
	parameters := symbolFlowParameterNames(from)
	if !from.parameterNamesKnown {
		// Stop at the first balanced argument list so parentheses in a
		// `::T` return annotation or `where` clause are not read as parameters.
		if open := strings.Index(from.Signature, "("); open >= 0 {
			if close := matchingParen(from.Signature, open); close > open {
				parameters = parameterNames(from.Signature[:close+1])
			}
		}
	}
	if parameters[name] {
		return nil, true, true
	}
	if _, shadowed := localBindings[name]; shadowed {
		// Decline only this additive Julia-method fallback. Existing generic
		// targets and external resolution must retain their pre-PR behavior.
		return nil, false, false
	}
	hasNestedCallable := false
	for _, to := range sameFile {
		if to.ID != from.ID && to.FilePath == from.FilePath && to.Local && callableTargetKind(to.Kind) &&
			from.StartLine <= to.StartLine && to.EndLine <= from.EndLine {
			hasNestedCallable = true
		}
		if to.ID == from.ID || to.FilePath != from.FilePath || to.Language != from.Language || to.Name != name ||
			to.Kind != "method" || to.ContainerID != from.ContainerID || !localReachable(from, to) {
			continue
		}
		found = true
		if to.Local {
			return nil, true, true
		}
		targets = append(targets, resolvedCallTarget{
			SymbolRecord: to,
			Confidence:   0.92,
			Reason:       "direct Julia call expression resolved to same-container symbol",
			Resolution:   "exact",
			Scope:        "file",
		})
	}
	if hasNestedCallable {
		return nil, false, false
	}
	if len(targets) != 1 {
		return nil, found, false
	}
	return targets, true, false
}

// resolveCallTargetsWithRawImport keeps the normal language-filtered candidate
// set for every ordinary resolution tier. A bare imported call may additionally
// retain the raw workspace candidates so an explicit, unique import path can
// bind a local FFI target that the type-sharing policy deliberately excludes.
func resolveCallTargetsWithRawImport(name string, from SymbolRecord, candidates, rawCandidates []SymbolRecord, rawImportModuleSets [][]string, sameFile []SymbolRecord, importsByName map[string][]string, allowMethodTargets bool) []resolvedCallTarget {
	targets := resolveCallTargetsWithRawImportDeclarations(name, from, candidates, rawCandidates, rawImportModuleSets, sameFile, importsByName, allowMethodTargets)
	for i := range targets {
		if definition, ok := cPlusPlusOutOfLineDefinition(targets[i].SymbolRecord, candidates); ok {
			targets[i].SymbolRecord = definition
			if targets[i].Resolution == "name_only" {
				// Mapping a candidate declaration does not disambiguate the call.
				targets[i].Reason += "; C++ candidate mapped through member declaration to out-of-line definition"
			} else {
				targets[i].Reason = "C++ call resolved through member declaration to out-of-line definition"
			}
			if definition.FilePath != from.FilePath {
				targets[i].Scope = "module"
			}
		}
	}
	return targets
}

func resolveCallTargetsWithRawImportDeclarations(name string, from SymbolRecord, candidates, rawCandidates []SymbolRecord, rawImportModuleSets [][]string, sameFile []SymbolRecord, importsByName map[string][]string, allowMethodTargets bool) []resolvedCallTarget {
	// candidates arrive ALREADY filtered to languages the caller can name: every
	// call site wraps its symbolsByShortName lookup in sharedTypeCandidates,
	// because that is where the referring symbol is known. Re-filtering here
	// would be a second application of an idempotent function and, worse, would
	// look like the guard when the call sites are the guard.
	var local []resolvedCallTarget
	for _, to := range sameFile {
		// A bare `name()` call resolves to a function, not a class method (methods
		// require a receiver and are resolved by receiverCallRelations) — matching
		// a same-named method here is a false edge.
		if to.ID == from.ID || to.Name != name || !callableTargetKind(to.Kind) || (to.Kind == "method" && !nameCallMayTargetMethod(from.Language) && !allowMethodTargets) || !localReachable(from, to) {
			continue
		}
		local = append(local, resolvedCallTarget{
			SymbolRecord: to,
			Confidence:   0.92,
			Reason:       "direct call expression resolved to same-file symbol",
			Resolution:   "exact",
			Scope:        "file",
		})
	}
	if len(local) == 1 {
		return appendSQLDerivedDuplicateTargets(local, from, candidates)
	}
	if len(local) > 1 {
		// Keep one candidate, nearest to the caller's declaration, rather than
		// fanning out. Proximity does not establish the actual binding (notably
		// for overloads), so this guess must not inherit exact-call metadata.
		best := local[0]
		for _, c := range local[1:] {
			if absInt(relationStartLine(c.SymbolRecord)-relationStartLine(from)) < absInt(relationStartLine(best.SymbolRecord)-relationStartLine(from)) {
				best = c
			}
		}
		best.Confidence = minFloat(best.Confidence, 0.62)
		best.Resolution = "name_only"
		best.Reason = fmt.Sprintf("ambiguous same-file call: nearest candidate among %d same-name declarations", len(local))
		return []resolvedCallTarget{best}
	}

	if imported := resolveImportedCallTargets(name, from, candidates, importsByName, allowMethodTargets); len(imported) > 0 {
		return imported
	}
	if rawCandidates != nil {
		if imported, bound := resolveUniqueRawImportedCallTarget(name, from, rawCandidates, rawImportModuleSets, allowMethodTargets); bound {
			return imported
		}
	}

	// Same-package resolution: in Go every file in a directory is the same
	// package, so a bare call resolves within that package even when the name is
	// not globally unique. Strict uniqueness-within-directory for functions and
	// type-like symbols keeps this high-precision while recovering cross-file
	// same-package calls and constructions that the globally-unique gate below
	// would otherwise drop.
	if from.Language == "Go" {
		fromDir := filepath.ToSlash(filepath.Dir(from.FilePath))
		var samePkg []SymbolRecord
		for _, to := range candidates {
			if to.ID == from.ID || (to.Kind != "function" && !typeLikeKind(to.Kind)) || !localReachable(from, to) {
				continue
			}
			if inSlashDir(to.FilePath, fromDir) {
				samePkg = append(samePkg, to)
			}
		}
		if len(samePkg) == 1 {
			return []resolvedCallTarget{{
				SymbolRecord: samePkg[0],
				Confidence:   0.80,
				Reason:       "direct call expression resolved to same-package symbol",
				Resolution:   "package",
				Scope:        "module",
			}}
		}
	}

	// Same-directory resolution for Dart: a Dart file imports siblings by bare
	// relative path (`import 'request.dart';`) without binding a local name, so
	// the import-map branch above can never disambiguate. A unique function or
	// type (constructor call) in the caller's directory wins over the
	// globally-unique gate below, which drops the call whenever another package
	// in a monorepo reuses the name (e.g. two `Request` classes in dart-lang/http).
	// Methods stay excluded: a Dart class is single-file, so an implicit-receiver
	// method call is already resolved by the same-file branch.
	if from.Language == "Dart" {
		fromDir := filepath.ToSlash(filepath.Dir(from.FilePath))
		var sameDir []SymbolRecord
		for _, to := range candidates {
			if to.ID == from.ID || (to.Kind != "function" && !typeLikeKind(to.Kind)) || !localReachable(from, to) {
				continue
			}
			if inSlashDir(to.FilePath, fromDir) {
				sameDir = append(sameDir, to)
			}
		}
		if len(sameDir) == 1 {
			return []resolvedCallTarget{{
				SymbolRecord: sameDir[0],
				Confidence:   0.80,
				Reason:       "direct call expression resolved to same-directory symbol",
				Resolution:   "package",
				Scope:        "module",
			}}
		}
	}

	// Count the survivors before copying any of them. Most lookups end here
	// with zero or one target, and the slice is only needed by the two
	// branches below that rank or group several; building it for every call
	// copied every same-name declaration per call site, which for a name
	// declared hundreds of times across C++ headers was most of the index's
	// allocation (19 GB of 29 GB over node's include tree).
	remainingTarget := func(to SymbolRecord) bool {
		return to.ID != from.ID && callableTargetKind(to.Kind) && (to.Kind != "method" || nameCallMayTargetMethod(from.Language) || allowMethodTargets) && localReachable(from, to)
	}
	remainingCount, firstRemaining, remainingOneFile := 0, -1, true
	for index, to := range candidates {
		if !remainingTarget(to) {
			continue
		}
		remainingCount++
		if firstRemaining < 0 {
			firstRemaining = index
			continue
		}
		first := candidates[firstRemaining]
		if to.FilePath != first.FilePath || to.Language != first.Language || to.Name != first.Name {
			remainingOneFile = false
		}
	}
	if remainingCount == 1 {
		return []resolvedCallTarget{{
			SymbolRecord: candidates[firstRemaining],
			Confidence:   0.68,
			Reason:       "direct call expression matched globally unique symbol name",
			Resolution:   "name_only",
			Scope:        "workspace",
		}}
	}
	phpRanking := from.Language == "PHP" && remainingCount > 1
	overloadSet := cFamilyOverloadResolutionEnabled(from.Language) && remainingCount > 1 && remainingOneFile
	if !phpRanking && !overloadSet {
		return nil
	}
	remaining := make([]SymbolRecord, 0, remainingCount)
	for _, to := range candidates {
		if remainingTarget(to) {
			remaining = append(remaining, to)
		}
	}
	if phpRanking {
		// PHP repos commonly re-declare bare functions (WordPress ships
		// apply_filters in plugin.php plus compat/noop stubs), and PHP has
		// no import statements for functions to disambiguate through.
		// Ambiguity must not mean silence: emit candidate edges to the
		// same-name declarations, largest declaration first (the canonical
		// implementation dwarfs its stubs), capped to keep noise bounded.
		ranked := append([]SymbolRecord(nil), remaining...)
		sort.SliceStable(ranked, func(i, j int) bool {
			return ranked[i].EndLine-ranked[i].StartLine > ranked[j].EndLine-ranked[j].StartLine
		})
		if len(ranked) > 4 {
			ranked = ranked[:4]
		}
		out := make([]resolvedCallTarget, 0, len(ranked))
		for _, cand := range ranked {
			out = append(out, resolvedCallTarget{
				SymbolRecord: cand,
				Confidence:   0.55,
				Reason:       fmt.Sprintf("ambiguous bare call: candidate among %d same-name declarations", len(remaining)),
				Resolution:   "name_only",
				Scope:        "workspace",
			})
		}
		return out
	}
	if overloadSet {
		if overloads, ok := sameFileOverloadSet(remaining); ok {
			out := make([]resolvedCallTarget, 0, len(overloads))
			for _, overload := range overloads {
				out = append(out, resolvedCallTarget{
					SymbolRecord: overload,
					Confidence:   0.62,
					Reason:       "direct call expression matched C/C++ overload set in one file",
					Resolution:   "name_only",
					Scope:        "workspace",
				})
			}
			return out
		}
	}
	return nil
}

// resolveUniqueRawImportedCallTarget is the narrow FFI exception to the
// language-filtered short-name index. The imported binding is authoritative
// only when its module path names exactly one callable workspace target. A
// missing or ambiguous raw match blocks same-package/global-name fallback for
// this imported name, leaving the ordinary external edge in place instead of
// guessing from an unrelated declaration with the same spelling.
func resolveUniqueRawImportedCallTarget(name string, from SymbolRecord, candidates []SymbolRecord, moduleSets [][]string, allowMethodTargets bool) ([]resolvedCallTarget, bool) {
	if len(moduleSets) == 0 {
		return nil, false
	}
	seen := map[string]bool{}
	var targets []resolvedCallTarget
	bound := false
	for _, modules := range moduleSets {
		var matched []SymbolRecord
		for _, to := range candidates {
			if to.ID == from.ID || to.Name != name || !callableTargetKind(to.Kind) || (to.Kind == "method" && !nameCallMayTargetMethod(from.Language) && !allowMethodTargets) || !localReachable(from, to) {
				continue
			}
			if importedNameMatchesFile(modules, from.FilePath, to.FilePath) {
				matched = append(matched, to)
			}
		}
		bound = true
		if len(matched) == 1 && !seen[matched[0].ID] {
			seen[matched[0].ID] = true
			targets = append(targets, resolvedCallTarget{
				SymbolRecord: matched[0],
				Confidence:   0.84,
				Reason:       "direct call expression resolved through imported module path",
				Resolution:   "import_resolved",
				Scope:        "module",
			})
		}
	}
	return targets, bound
}

func resolveImportedCallTargets(name string, from SymbolRecord, candidates []SymbolRecord, importsByName map[string][]string, allowMethodTargets bool) []resolvedCallTarget {
	var imported []resolvedCallTarget
	for _, to := range candidates {
		if to.ID == from.ID || !callableTargetKind(to.Kind) || (to.Kind == "method" && !nameCallMayTargetMethod(from.Language) && !allowMethodTargets) || !localReachable(from, to) {
			continue
		}
		if importedNameMatchesFile(importsByName[name], from.FilePath, to.FilePath) {
			imported = append(imported, resolvedCallTarget{
				SymbolRecord: to,
				Confidence:   0.86,
				Reason:       "direct call expression resolved through import path",
				Resolution:   "import_resolved",
				Scope:        "module",
			})
		}
	}
	if len(imported) == 0 {
		imported = jsExportedImportFallbackTargets(name, from, candidates, importsByName[name], allowMethodTargets)
	}
	if len(imported) > 1 {
		// An overload set is not ambiguity. `import { renderList }` followed by
		// `renderList(...)` has exactly one call target — the implementation —
		// even though the file also declares bodyless signatures for it. Without
		// this the fanout below downgrades every candidate to "name_only", which
		// the fast profile then discards wholesale (shallowCallRelationRetained),
		// so `impact` reports a function with real callers as having none.
		if implementation, ok := bodylessOverloadImplementation(imported); ok {
			return []resolvedCallTarget{implementation}
		}
	}
	if len(imported) > 1 {
		for index := range imported {
			imported[index].Confidence = minFloat(imported[index].Confidence, 0.62)
			imported[index].Reason = fmt.Sprintf("ambiguous imported call: candidate among %d same-name declarations", len(imported))
			// Fast-profile shallow resolution retains only single-target
			// import_resolved edges. Keep the candidates in full snapshots,
			// but classify this fanout with the existing broad-resolution value
			// so it cannot inflate caller-degree ranking in fast search graphs.
			imported[index].Resolution = "name_only"
		}
	}
	return imported
}

func jsExportedImportFallbackTargets(name string, from SymbolRecord, candidates []SymbolRecord, modules []string, allowMethodTargets bool) []resolvedCallTarget {
	if language := scriptAnalysisLanguage(from.Language); len(modules) == 0 || (language != "JavaScript" && language != "TypeScript") {
		return nil
	}
	if slices.Contains(modules, missingTSPathAlias) {
		return nil
	}
	var exported []SymbolRecord
	var imported []SymbolRecord
	for _, to := range candidates {
		if to.ID == from.ID || !callableTargetKind(to.Kind) || (to.Kind == "method" && !nameCallMayTargetMethod(from.Language) && !allowMethodTargets) || !localReachable(from, to) {
			continue
		}
		if importedNameMatchesFile(modules, from.FilePath, to.FilePath) {
			imported = append(imported, to)
		}
		if jsExportedSymbol(name, to) {
			exported = append(exported, to)
		}
	}
	if len(exported) != 1 {
		exported = preferExportedSymbols(name, imported)
		if len(exported) != 1 {
			return nil
		}
	}
	return []resolvedCallTarget{{
		SymbolRecord: exported[0],
		Confidence:   0.64,
		Reason:       "JS/TS imported name matched unique exported workspace symbol",
		Resolution:   "import_resolved",
		Scope:        "module",
	}}
}

func preferExportedSymbols(name string, candidates []SymbolRecord) []SymbolRecord {
	var exported []SymbolRecord
	for _, candidate := range candidates {
		if jsExportedSymbol(name, candidate) {
			exported = append(exported, candidate)
		}
	}
	if len(exported) == 1 {
		return exported
	}
	if len(candidates) == 1 {
		return candidates
	}
	return nil
}

func jsExportedSymbol(name string, symbol SymbolRecord) bool {
	signature := strings.TrimSpace(symbol.Signature)
	for _, prefix := range []string{
		"export function " + name,
		"export async function " + name,
		"export const " + name,
		"export let " + name,
		"export var " + name,
		"export class " + name,
	} {
		if strings.HasPrefix(signature, prefix) {
			return true
		}
	}
	return false
}

func appendSQLDerivedDuplicateTargets(targets []resolvedCallTarget, from SymbolRecord, candidates []SymbolRecord) []resolvedCallTarget {
	if from.Language != "SQL" || len(targets) == 0 {
		return targets
	}
	seen := map[string]bool{}
	for _, target := range targets {
		seen[target.ID] = true
	}
	var extras []resolvedCallTarget
	for _, target := range targets {
		if !sqlDerivedScriptPath(target.FilePath) {
			continue
		}
		for _, candidate := range candidates {
			if candidate.ID == from.ID || seen[candidate.ID] || candidate.QualifiedName != target.QualifiedName || candidate.Kind != target.Kind || sqlDerivedScriptPath(candidate.FilePath) || !localReachable(from, candidate) {
				continue
			}
			seen[candidate.ID] = true
			extras = append(extras, resolvedCallTarget{
				SymbolRecord: candidate,
				Confidence:   0.54,
				Reason:       "SQL migration-script call also linked to canonical same-qualified routine",
				Resolution:   "name_only",
				Scope:        "workspace",
			})
		}
	}
	if len(extras) == 0 {
		return targets
	}
	out := append([]resolvedCallTarget(nil), targets...)
	out = append(out, extras...)
	return out
}

func sqlDerivedScriptPath(path string) bool {
	path = strings.ToLower(filepath.ToSlash(path))
	base := filepath.Base(path)
	if strings.Contains(base, "--") {
		return true
	}
	for _, part := range strings.Split(path, "/") {
		switch part {
		case "migration", "migrations", "update", "updates", "upgrade", "upgrades", "downgrade", "downgrades":
			return true
		}
	}
	return false
}

func cFamilyOverloadResolutionEnabled(language string) bool {
	return language == "C" || language == "C++"
}

// bodylessOverloadImplementation collapses a multi-candidate call fanout that
// is really ONE overloaded function: several bodyless declarations (TypeScript
// overload signatures / ambients) plus the single implementation they belong
// to, all in the same file under the same qualified name. It returns that
// implementation, so the call keeps the confidence and reason it resolved with
// instead of being downgraded as ambiguous.
//
// It refuses whenever the set could be genuine ambiguity: two real definitions
// of the name, candidates spread across files or qualified names, or a set with
// no implementation at all (a pure ambient declaration file, where nothing says
// which declaration the call runs).
func bodylessOverloadImplementation(targets []resolvedCallTarget) (resolvedCallTarget, bool) {
	if len(targets) < 2 {
		return resolvedCallTarget{}, false
	}
	first := targets[0].SymbolRecord
	if first.FilePath == "" || first.QualifiedName == "" {
		return resolvedCallTarget{}, false
	}
	implementation := -1
	for index, target := range targets {
		if target.FilePath != first.FilePath || target.Language != first.Language ||
			target.QualifiedName != first.QualifiedName || target.Kind != first.Kind {
			return resolvedCallTarget{}, false
		}
		if target.bodyless {
			continue
		}
		if implementation >= 0 {
			return resolvedCallTarget{}, false
		}
		implementation = index
	}
	if implementation < 0 {
		return resolvedCallTarget{}, false
	}
	return targets[implementation], true
}

func sameFileOverloadSet(candidates []SymbolRecord) ([]SymbolRecord, bool) {
	if len(candidates) < 2 {
		return nil, false
	}
	filePath := candidates[0].FilePath
	language := candidates[0].Language
	name := candidates[0].Name
	if filePath == "" || name == "" {
		return nil, false
	}
	for _, candidate := range candidates {
		if candidate.FilePath != filePath || candidate.Language != language || candidate.Name != name {
			return nil, false
		}
	}
	return candidates, true
}

type structuralSymbol struct {
	ID          string
	FilePath    string
	ContainerID string
}

func compactStructuralSymbols(records []SymbolRecord) []structuralSymbol {
	out := make([]structuralSymbol, 0, len(records))
	for _, record := range records {
		out = append(out, structuralSymbol{
			ID:          record.ID,
			FilePath:    record.FilePath,
			ContainerID: record.ContainerID,
		})
	}
	return out
}

// indexSymbolName borrows a single record from the stable per-file slice.
// Cap the view at one so a second declaration always gets its own bucket
// instead of overwriting a neighboring symbol. Readers never mutate buckets.
func indexSymbolName(index map[string][]SymbolRecord, records []SymbolRecord, i int) {
	name := records[i].Name
	if bucket := index[name]; len(bucket) != 0 {
		index[name] = append(bucket, records[i])
	} else {
		index[name] = records[i : i+1 : i+1]
	}
}

// definitionEmitter shares the file ID across its DEFINES edges. The symbol
// path and repository key are authoritative, even for synthetic file records
// with missing or noncanonical IDs. Files without symbols need no allocation.
func definitionEmitter(repoKey, filePath, recordID string, emit func(RelationRecord)) func(string, string) {
	var sourceID string
	return func(path, symbolID string) {
		if sourceID == "" {
			sourceID = fileID(repoKey, filePath)
			if sourceID == recordID {
				sourceID = recordID
			}
		}
		fromID := sourceID
		if path != filePath {
			fromID = fileID(repoKey, path)
		}
		emit(RelationRecord{
			RecordType:    "relation",
			FromID:        fromID,
			ToID:          symbolID,
			Type:          "DEFINES",
			Confidence:    1,
			Reason:        "symbol parsed from file",
			RelationScope: "file",
			Resolution:    "exact",
			TargetKind:    "symbol",
			WarningCodes:  []string{},
		})
	}
}

func emitStructuralRelations(repoKey string, files []FileRecord, recordsByFile map[string][]SymbolRecord, shouldStop func() bool, emit func(RelationRecord)) {
	for _, file := range files {
		if shouldStop != nil && shouldStop() {
			return
		}
		emitDefinition := definitionEmitter(repoKey, file.Path, file.ID, emit)
		for _, symbol := range recordsByFile[file.Path] {
			if shouldStop != nil && shouldStop() {
				return
			}
			emitDefinition(symbol.FilePath, symbol.ID)
			if symbol.ContainerID != "" {
				emit(RelationRecord{
					RecordType:    "relation",
					FromID:        symbol.ContainerID,
					ToID:          symbol.ID,
					Type:          "CONTAINS",
					Confidence:    1,
					Reason:        "symbol qualified name is nested in container",
					RelationScope: "file",
					Resolution:    "exact",
					TargetKind:    "symbol",
					WarningCodes:  []string{},
				})
			}
		}
	}
}

// emitStructuralRelationsCompact streams the syntax-only relation set. It takes
// shouldStop because the emit sink returning early is not enough: without a stop
// predicate the producer keeps walking every remaining file and symbol after the
// run was cancelled, for the whole remainder of an O(symbol-count) pass.
func emitStructuralRelationsCompact(repoKey string, files []FileRecord, recordsByFile map[string][]structuralSymbol, shouldStop func() bool, emit func(RelationRecord)) {
	for _, file := range files {
		if shouldStop != nil && shouldStop() {
			return
		}
		emitDefinition := definitionEmitter(repoKey, file.Path, file.ID, emit)
		for _, symbol := range recordsByFile[file.Path] {
			if shouldStop != nil && shouldStop() {
				return
			}
			emitDefinition(symbol.FilePath, symbol.ID)
			if symbol.ContainerID != "" {
				emit(RelationRecord{
					RecordType:    "relation",
					FromID:        symbol.ContainerID,
					ToID:          symbol.ID,
					Type:          "CONTAINS",
					Confidence:    1,
					Reason:        "symbol qualified name is nested in container",
					RelationScope: "file",
					Resolution:    "exact",
					TargetKind:    "symbol",
					WarningCodes:  []string{},
				})
			}
		}
	}
}

// routeBridgeRelations pairs every HTTP client call on a route with every
// handler of that route, so one high-cardinality route costs calls x handlers
// records. It takes the stop predicate rather than relying on the caller's
// guard between stages, because that guard cannot run until the whole product
// has already been materialized. stop is nil on the unbudgeted path, so the
// loops carry no check at all there.
func routeBridgeRelations(stop func() bool, routeHandlers map[string][]SymbolRecord, httpCallsByRoute map[string][]RelationRecord) []RelationRecord {
	if stopped(stop) {
		return nil
	}
	var routes []string
	for route := range httpCallsByRoute {
		if len(routeHandlers[route]) > 0 {
			routes = append(routes, route)
		}
	}
	sort.Strings(routes)
	var relations []RelationRecord
	for _, route := range routes {
		if stopped(stop) {
			return relations
		}
		handlers := append([]SymbolRecord(nil), routeHandlers[route]...)
		sort.Slice(handlers, func(i, j int) bool {
			return handlers[i].ID < handlers[j].ID
		})
		calls := append([]RelationRecord(nil), httpCallsByRoute[route]...)
		sort.Slice(calls, func(i, j int) bool {
			if calls[i].FromID == calls[j].FromID {
				return calls[i].ToID < calls[j].ToID
			}
			return calls[i].FromID < calls[j].FromID
		})
		for _, call := range calls {
			if stopped(stop) {
				return relations
			}
			for _, handler := range handlers {
				if stopped(stop) {
					return relations
				}
				if call.FromID == handler.ID {
					continue
				}
				confidence := minFloat(call.Confidence, 0.72)
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        call.FromID,
					ToID:          handler.ID,
					Type:          "CALLS",
					Confidence:    confidence,
					Reason:        "HTTP client call resolved to local route handler through shared route endpoint",
					RelationScope: "workspace",
					Resolution:    "pattern",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:     "route_endpoint_match",
						FilePath: handler.FilePath,
						Detail:   route,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	return relations
}

// graphqlSchemaResolverRelations is the same fields-by-resolvers product shape
// as routeBridgeRelations and takes the predicate for the same reason: the
// caller's guard between stages cannot run until the whole product exists.
func graphqlSchemaResolverRelations(stop func() bool, schemaFields, resolvers map[string][]SymbolRecord) []RelationRecord {
	if stopped(stop) {
		return nil
	}
	var endpoints []string
	for endpoint := range schemaFields {
		if len(resolvers[endpoint]) > 0 {
			endpoints = append(endpoints, endpoint)
		}
	}
	sort.Strings(endpoints)
	var relations []RelationRecord
	for _, endpoint := range endpoints {
		if stopped(stop) {
			return relations
		}
		fields := append([]SymbolRecord(nil), schemaFields[endpoint]...)
		sort.Slice(fields, func(i, j int) bool { return fields[i].ID < fields[j].ID })
		targets := append([]SymbolRecord(nil), resolvers[endpoint]...)
		sort.Slice(targets, func(i, j int) bool { return targets[i].ID < targets[j].ID })
		for _, field := range fields {
			if stopped(stop) {
				return relations
			}
			for _, resolver := range targets {
				if stopped(stop) {
					return relations
				}
				if field.ID == resolver.ID {
					continue
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        field.ID,
					ToID:          resolver.ID,
					Type:          "CALLS",
					Confidence:    0.9,
					Reason:        "GraphQL schema field resolved to local resolver map field",
					RelationScope: "workspace",
					Resolution:    "exact",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:     "graphql_schema_resolver_match",
						FilePath: resolver.FilePath,
						Detail:   endpoint,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	return relations
}

func graphqlBoundaryEndpoint(symbol SymbolRecord, operationRootAliases map[string]string) string {
	switch symbol.Kind {
	case "graphql_schema_field", "graphql_resolver":
	default:
		return ""
	}
	fields := strings.Fields(symbol.Signature)
	if len(fields) < 4 {
		return ""
	}
	if fields[0] != "GraphQL" {
		return ""
	}
	switch symbol.Kind {
	case "graphql_schema_field":
		if fields[1] != "schema" {
			return ""
		}
	case "graphql_resolver":
		if fields[1] != "resolver" {
			return ""
		}
	}
	typeName := strings.ToLower(fields[2])
	if typeName == "" {
		return ""
	}
	if operationRootAliases != nil {
		if alias := operationRootAliases[typeName]; alias != "" {
			typeName = alias
		}
	}
	name := strings.TrimSpace(fields[3])
	if name == "" {
		return ""
	}
	return typeName + " " + name
}

func graphqlRootNameFromSignature(symbol SymbolRecord) string {
	fields := strings.Fields(symbol.Signature)
	if len(fields) < 4 || fields[0] != "GraphQL" {
		return ""
	}
	return strings.ToLower(fields[2])
}

// partialTypeCanonicalIDs maps every declaration of a partial type to the one
// that stands for the whole type — the first part in file order. C# (and F#)
// let a single type be written as several `partial` declarations; each parses
// as its own symbol, so a member's container was whichever part happened to
// declare it and the type's member set was split across parts. Callers rewrite
// member containers through this map so the type has one member set again.
//
// Parts are matched on kind + qualified name + language, and ONLY when the
// declaration says `partial`: two same-named classes that are not partial are
// two different types (different namespaces, different assemblies) and must
// stay separate. The second return value gives each canonical part's file, so
// callers can scope a cross-file CONTAINS edge correctly.
func partialTypeCanonicalIDs(stop func() bool, files []FileRecord, recordsByFile map[string][]SymbolRecord) (map[string]string, map[string]string) {
	canonicalByKey := map[string]SymbolRecord{}
	var parts []SymbolRecord
	for _, file := range files {
		if stop != nil && stop() {
			return nil, nil
		}
		for si, symbol := range recordsByFile[file.Path] {
			if si%stopPollStride == 0 && stop != nil && stop() {
				return nil, nil
			}
			if !typeLikeKind(symbol.Kind) || !declaresPartialType(symbol) {
				continue
			}
			key := symbol.Language + "\x00" + symbol.Kind + "\x00" + symbol.QualifiedName
			parts = append(parts, symbol)
			if existing, ok := canonicalByKey[key]; !ok ||
				symbol.FilePath < existing.FilePath ||
				(symbol.FilePath == existing.FilePath && symbol.StartLine < existing.StartLine) {
				canonicalByKey[key] = symbol
			}
		}
	}
	if len(parts) == 0 {
		return nil, nil
	}
	canonical := make(map[string]string, len(parts))
	canonicalFile := make(map[string]string, len(canonicalByKey))
	for pi, symbol := range parts {
		if pi%stopPollStride == 0 && stop != nil && stop() {
			return nil, nil
		}
		key := symbol.Language + "\x00" + symbol.Kind + "\x00" + symbol.QualifiedName
		anchor := canonicalByKey[key]
		canonical[symbol.ID] = anchor.ID
		canonicalFile[anchor.ID] = anchor.FilePath
	}
	return canonical, canonicalFile
}

// declaresPartialType reports whether a type symbol's declaration carries the
// `partial` modifier, read from the signature the parser captured.
func declaresPartialType(symbol SymbolRecord) bool {
	if symbol.Language != "C#" && symbol.Language != "F#" {
		return false
	}
	for _, field := range strings.Fields(stripGenerics(symbol.Signature)) {
		if field == "partial" {
			return true
		}
	}
	return false
}

// receiverCallRelations resolves `receiver.method()` calls inside a caller's
// body to the target method symbol by inferring the receiver's type. Supported
// cases are this/self receivers, typed parameters, constructor assignments, and
// same-file variables assigned from a factory with an explicit local return
// type. These calls are otherwise dropped (a name preceded by '.'/'->' is not a
// plain call), so this is purely additive. Type containers are skipped as
// callers — calls live in methods/functions, not in the class declaration.
// lookupMethodUpChain finds a method by name starting in the given container and,
// failing that, walking up the superclass chain (superContainerByID). It returns
// the method, whether it was found on an ancestor rather than the start container,
// and ok. A visited set guards against inheritance cycles from misparsed headers;
// the chain is single-inheritance so the first hit is the resolution-order target.
func lookupMethodUpChain(start, name string, methodsByContainer map[string]map[string]SymbolRecord, superContainerByID map[string]string) (SymbolRecord, bool, bool) {
	seen := map[string]bool{}
	for c, hops := start, 0; c != "" && !seen[c] && hops < 32; c, hops = superContainerByID[c], hops+1 {
		seen[c] = true
		if m, ok := methodsByContainer[c][name]; ok {
			return m, hops > 0, true
		}
	}
	return SymbolRecord{}, false, false
}

func typeScriptReceiverTypeResolvesElsewhere(typeName string, from SymbolRecord, importsByName map[string][]string, symbolsByShortName map[string][]SymbolRecord, superContainerByID map[string]string) bool {
	if constraint, generic := typeScriptGenericTypeConstraints(from.Signature)[typeName]; generic {
		if constraint == "" {
			return false
		}
		typeName = constraint
	}
	if len(importsByName[typeName]) > 0 {
		return true
	}
	for _, candidate := range sharedTypeCandidates(from, symbolsByShortName[typeName]) {
		if !typeLikeKind(candidate.Kind) || candidate.FilePath != from.FilePath {
			continue
		}
		if !containerChainContains(from.ContainerID, candidate.ID, superContainerByID) {
			return true
		}
	}
	return false
}

// typeScriptGenericTypeConstraints maps method/function type parameters to the
// first named type in their constraint. Presence with an empty value records an
// unconstrained (or structurally constrained) generic. Receiver resolution
// must consult this lexical binding before a coincidentally same-named
// workspace type (`run<T>(item: T)` beside `interface T {}`).
func typeScriptGenericTypeConstraints(signature string) map[string]string {
	out := map[string]string{}
	open := strings.IndexByte(signature, '<')
	firstParen := strings.IndexByte(signature, '(')
	if open < 0 || (firstParen >= 0 && open > firstParen) {
		return out
	}
	depth := 0
	close := -1
	for index := open; index < len(signature); index++ {
		switch signature[index] {
		case '<':
			depth++
		case '>':
			if index > open && signature[index-1] == '=' {
				continue
			}
			depth--
			if depth == 0 {
				close = index
			}
		}
		if close >= 0 {
			break
		}
	}
	if close <= open {
		return out
	}
	for _, clause := range splitTypeScriptGenericClauses(signature[open+1 : close]) {
		clause = strings.TrimSpace(clause)
		if clause == "" || !(clause[0] == '_' || clause[0] == '$' || clause[0] >= 'A' && clause[0] <= 'Z' || clause[0] >= 'a' && clause[0] <= 'z') {
			continue
		}
		nameEnd := 1
		for nameEnd < len(clause) && isASCIIIdentifierByte(clause[nameEnd]) {
			nameEnd++
		}
		name := clause[:nameEnd]
		out[name] = ""
		rest := strings.TrimSpace(clause[nameEnd:])
		if !strings.HasPrefix(rest, "extends ") {
			continue
		}
		constraint := strings.TrimSpace(strings.TrimPrefix(rest, "extends "))
		if constraint == "" || !(constraint[0] == '_' || constraint[0] == '$' || constraint[0] >= 'A' && constraint[0] <= 'Z' || constraint[0] >= 'a' && constraint[0] <= 'z') {
			continue
		}
		end := 0
		for end < len(constraint) {
			ch := constraint[end]
			if isASCIIIdentifierByte(ch) || ch == '.' {
				end++
				continue
			}
			break
		}
		if end > 0 {
			out[name] = lastTypeSegment(constraint[:end])
		}
	}
	return out
}

func splitTypeScriptGenericClauses(clause string) []string {
	var out []string
	start := 0
	angleDepth, parenDepth, bracketDepth, braceDepth := 0, 0, 0, 0
	for index := 0; index < len(clause); index++ {
		switch clause[index] {
		case '<':
			angleDepth++
		case '>':
			if angleDepth > 0 {
				angleDepth--
			}
		case '(':
			parenDepth++
		case ')':
			if parenDepth > 0 {
				parenDepth--
			}
		case '[':
			bracketDepth++
		case ']':
			if bracketDepth > 0 {
				bracketDepth--
			}
		case '{':
			braceDepth++
		case '}':
			if braceDepth > 0 {
				braceDepth--
			}
		case ',':
			if angleDepth == 0 && parenDepth == 0 && bracketDepth == 0 && braceDepth == 0 {
				out = append(out, clause[start:index])
				start = index + 1
			}
		}
	}
	out = append(out, clause[start:])
	return out
}

func containerChainContains(start, target string, superContainerByID map[string]string) bool {
	seen := map[string]bool{}
	for c, hops := start, 0; c != "" && !seen[c] && hops < 32; c, hops = superContainerByID[c], hops+1 {
		if c == target {
			return true
		}
		seen[c] = true
	}
	return false
}

func uniqueImplementedMethod(start, name string, methodsByContainer map[string]map[string]SymbolRecord, superContainerByID map[string]string, implementersByContainer map[string][]string) (SymbolRecord, bool) {
	seenContainers := map[string]bool{}
	seenMethods := map[string]bool{}
	var out SymbolRecord
	var walk func(string, int) bool
	walk = func(container string, depth int) bool {
		if container == "" || depth > 16 || seenContainers[container] {
			return true
		}
		seenContainers[container] = true
		for _, impl := range implementersByContainer[container] {
			if method, _, ok := lookupMethodUpChain(impl, name, methodsByContainer, superContainerByID); ok {
				if !seenMethods[method.ID] {
					if out.ID != "" {
						return false
					}
					out = method
					seenMethods[method.ID] = true
				}
			}
			if !walk(impl, depth+1) {
				return false
			}
		}
		return true
	}
	if !walk(start, 0) || out.ID == "" {
		return SymbolRecord{}, false
	}
	return out, true
}

// resolveContainerAcrossFiles resolves a member's container name to a
// type-like symbol when per-file linking left the member orphaned. Preference
// order keeps it conservative: a unique same-file type (per-file linking can
// miss a container declared after its member), then a unique same-directory
// type (a Go package — where methods routinely live in sibling files of their
// receiver type — is a directory), then a workspace-unique type. Ambiguity at
// the first populated tier resolves to nothing rather than wrongly.
func resolveContainerAcrossFiles(name, file string, typesByShortName map[string][]*SymbolRecord) *SymbolRecord {
	candidates := typesByShortName[name]
	if len(candidates) == 0 {
		return nil
	}
	if len(candidates) == 1 {
		return candidates[0]
	}
	dir := filepath.ToSlash(filepath.Dir(file))
	var sameFile, sameDir *SymbolRecord
	var dirCount int
	for _, candidate := range candidates {
		switch {
		case candidate.FilePath == file:
			if sameFile != nil {
				return nil
			}
			sameFile = candidate
		case filepath.ToSlash(filepath.Dir(candidate.FilePath)) == dir:
			sameDir = candidate
			dirCount++
		}
	}
	if sameFile != nil {
		return sameFile
	}
	if dirCount == 1 {
		return sameDir
	}
	return nil
}

// pkgQualType is a package-qualified type reference (alias.TypeName), used to
// resolve method calls on package-level vars whose bare type name is ambiguous
// across packages (e.g. zerolog's `enc = json.Encoder{}` where both internal/json
// and internal/cbor define an Encoder with the same methods).
type pkgQualType struct {
	alias    string
	typeName string
}

// pkgQualVarRe matches a package-level composite-literal var assignment:
//
//	enc = json.Encoder{...}   /   var enc = &json.Encoder{...}
var pkgQualVarRe = regexp.MustCompile(`^[ \t]*(?:var\s+)?([A-Za-z_]\w*)\s*=\s*&?([a-z]\w[\w]*)\.([A-Z]\w*)\s*\{`)

// collectPackageVarTypes scans a Go file's package-level (brace-depth 0)
// declarations for package-qualified composite literals and returns
// name -> {alias, type}. Brace depth skips function bodies; the legacy
// `var ( ... )` block uses parens, so its entries stay at depth 0.
func collectPackageVarTypes(content string) map[string]pkgQualType {
	stripped := stripCodeLiteralsAndComments(content)
	out := map[string]pkgQualType{}
	depth := 0
	for _, line := range strings.Split(stripped, "\n") {
		if depth == 0 {
			if m := pkgQualVarRe.FindStringSubmatch(line); m != nil {
				out[m[1]] = pkgQualType{alias: m[2], typeName: m[3]}
			}
		}
		depth += strings.Count(line, "{") - strings.Count(line, "}")
		if depth < 0 {
			depth = 0
		}
	}
	return out
}

// resolveQualifiedType picks the type-like symbol for a package-qualified
// reference. The written qualifier is only a spelling: `import foo "m/realpkg"`
// binds foo to realpkg, and a different in-module package whose directory is
// literally foo/ is an unrelated package. So when the file's imports resolve the
// qualifier, the candidate's directory must match that import PATH; the Go
// convention that a qualifier equals a directory basename (json.Encoder -> the
// Encoder in .../json/) only stands in when the qualifier is unresolved.
// Requires a unique match so an ambiguous qualifier resolves to nothing rather
// than wrongly.
func resolveQualifiedType(from SymbolRecord, qt pkgQualType, importsByName map[string][]string, symbolsByShortName map[string][]SymbolRecord, goModules goModuleIndex) (SymbolRecord, bool) {
	importPaths := importsByName[qt.alias]
	var match SymbolRecord
	found := 0
	for _, cand := range sharedTypeCandidates(from, symbolsByShortName[qt.typeName]) {
		if !typeLikeKind(cand.Kind) {
			continue
		}
		if qualifiedTypeDirMatches(cand.FilePath, qt.alias, goModules, importPaths) {
			match = cand
			found++
		}
	}
	if found == 1 {
		return match, true
	}
	return SymbolRecord{}, false
}

// qualifiedTypeDirMatches reports whether a declaration's directory is the
// package a qualifier names.
//
// With resolved import paths the import must be one a MODULE OF THIS REPOSITORY
// owns, and the declaration's repo-relative directory must be exactly the part
// of that path below its module — the layout Go requires of an in-module
// package. A path SUFFIX is not that test: `foo "external.example/realpkg"` ends
// in `/realpkg`, so a suffix rule let a third-party import bind the repository's
// own `realpkg/` directory and emit a CALLS edge into a package the file never
// imported. An import outside every module in the repository resolves to
// nothing, because no repository symbol can be its declaration.
//
// The owning module is resolved per directory rather than assumed to be the root
// one. A repository may hold several go.mod files (a tools/ module, a local
// `replace` target, a test module), and each re-roots the import paths beneath
// it: with tools/go.mod declaring example.com/tool, tools/lib is
// example.com/tool/lib. Keying that directory off the ROOT module produced
// <root-module>/tools/lib, matched no import, and deleted every qualified
// receiver edge into a nested module.
//
// With no resolved path for the qualifier the alias-equals-basename convention
// (json.Encoder -> the Encoder in .../json/) is all the evidence there is.
func qualifiedTypeDirMatches(filePath, alias string, goModules goModuleIndex, importPaths []string) bool {
	dir := normalizeRepoDir(filepath.Dir(filepath.ToSlash(filePath)))
	if len(importPaths) == 0 {
		return dir != "" && path.Base(dir) == alias
	}
	want, ok := goModules.importPathFor(dir)
	if !ok {
		return false
	}
	for _, importPath := range importPaths {
		if strings.Trim(filepath.ToSlash(importPath), "/") == want {
			return true
		}
	}
	return false
}

func receiverCallRelations(from SymbolRecord, body symbolBody, methodsByContainer map[string]map[string]SymbolRecord, superContainerByID map[string]string, implementersByContainer map[string][]string, symbolsByShortName map[string][]SymbolRecord, returnTypesBySymbolNameAndFile, returnTypesBySymbolNameAndDir map[string]map[string][]string, importsByName map[string][]string, goModules goModuleIndex, goImports *goFileImports, pkgVarTypes map[string]pkgQualType, phpPropTypes, kotlinPropTypes, typeScriptPropTypes map[string]string, fieldsByContainer map[string]map[string]SymbolRecord, swiftTypes swiftFileTypes) []RelationRecord {
	if typeLikeKind(from.Kind) {
		return nil
	}
	if from.Language == "C#" {
		// Multi-line verbatim (@"...") and raw ("""...""") string bodies pass
		// through the generic stripper (which contains string masking to one
		// line), so SQL/text blocks would feed every extractor below.
		body = body.masked(maskCSharpTextBlocks(body.text))
	}
	if from.Language == "Swift" {
		// Multiline string bodies ("""...""") likewise span lines and would
		// feed every extractor below through the line-scoped generic stripper.
		body = body.masked(maskSwiftMultilineStrings(body.text))
	}
	// The language-specific scanners below take the text and strip it their own
	// way, behind their own masks. Only the generic ones share body's copy.
	block := body.text
	calls := receiverCallsForLanguage(body, from.Language)
	allReceiverCalls := calls
	if from.Language == "Dart" {
		// Dart property assignment invokes a setter method when one exists
		// (`request.bodyFields = bodyFields` calls `set bodyFields(...)`), but
		// the generic receiver scanner only sees parenthesized calls.
		calls = mergeReceiverCalls(calls, dartSetterAssignmentCalls(block))
	}
	if from.Language == "C#" {
		// Chain tails (`Dependencies.MigrationsSqlGenerator.Generate(`) look
		// like `MigrationsSqlGenerator.Generate(` to the generic scanner, and
		// the typed tiers misresolve them — EF Core names properties after
		// their concrete type, so the static-call tier hits that class instead
		// of the property's interface. The typed tiers get only clean-receiver
		// calls; the chain loop below resolves the tails, and the extension
		// fallback — receiver-agnostic by construction — sees every pair.
		calls = csharpNonTailReceiverCalls(block)
	}
	chainedCalls := chainedConstructorCalls(body)
	returnedCalls := returnedReceiverCalls(body)
	chainedReturnCalls := chainedConstructorReturnCalls(body)
	deepChainedReturnCalls := chainedConstructorDeepReturnCalls(body)
	returnedChainCalls := returnedReceiverChainCalls(body)
	returnedDeepChainCalls := returnedReceiverDeepChainCalls(body)
	var rubyBareCalls []string
	if from.Language == "Ruby" {
		// Ruby call sites often omit parentheses and method names may end in
		// `!`/`?`; the generic extractors above miss both, and constructor
		// chains are spelled `Klass.new(...).method` rather than `new Klass()`.
		calls = mergeReceiverCalls(calls, rubyReceiverCalls(block))
		chainedCalls = append(chainedCalls, rubyChainedConstructorCalls(block)...)
		rubyBareCalls = rubyBareCallNames(block, from.Signature)
	}
	var kotlinChains []kotlinChainedCall
	if from.Language == "Kotlin" {
		// Kotlin safe calls (`socket?.closeQuietly()`) and trailing-lambda
		// invocations (`taskQueue.execute { ... }`) never match the generic
		// receiverCallRe, which requires a literal `.` and a literal `(`.
		// Chained receivers (`call.application.resolveResource(...)`) carry a
		// property hop the flat scanner misreads as an unknown receiver.
		calls = mergeReceiverCalls(calls, kotlinReceiverCalls(block))
		kotlinChains = kotlinChainedReceiverCalls(block)
	}
	var swiftChains []swiftChainedCall
	if from.Language == "Swift" {
		// Force-unwrapped (`self._buffer!.discardReadBytes()`) and
		// optional-chained (`delegate?.retry(...)`) receivers never match the
		// generic receiverCallRe, which requires a literal `.` directly after
		// the receiver name. Property-chain receivers
		// (`request.fileio.streamFile(...)`, often spelled across lines) carry
		// a property hop the flat scanner misreads as an unknown receiver.
		calls = mergeReceiverCalls(calls, swiftReceiverCalls(block))
		swiftChains = swiftChainedReceiverCalls(block)
	}
	var javaChains []javaCtorChainCall
	if from.Language == "Java" {
		// Nested-type fluent constructor chains
		// (`new Retrofit.Builder().baseUrl(...).build()`): the generic chain
		// regexes handle neither the dotted type nor arbitrary chain depth with
		// nested call arguments.
		javaChains = javaConstructorChainCalls(block)
	}
	if from.Language == "Objective-C" {
		// Objective-C message sends use bracket syntax (`[self setState:...]`),
		// not `receiver.method(...)`, so the generic receiver scanner never sees
		// intra-class selector calls.
		objcCalls := objectiveCMessageReceiverCalls(block)
		calls = mergeReceiverCalls(calls, objcCalls)
		allReceiverCalls = mergeReceiverCalls(allReceiverCalls, objcCalls)
	}
	var phpStatics []phpStaticCall
	var phpPropCalls []receiverCall
	var phpFactoryChains []phpPropertyFactoryChainCall
	var rustPathCalls []rustPathCall
	if from.Language == "PHP" {
		// PHP static calls use `::` (never matched by receiverCallRe) and
		// constructor chains are spelled `(new Klass(...))->m(` rather than
		// `new Klass().m(`; property receivers resolve through the class-level
		// property types the caller collected from this file.
		phpStatics = phpStaticCalls(block)
		phpPropCalls = phpPropertyReceiverCalls(block)
		phpFactoryChains = phpPropertyFactoryChainCalls(block)
		chainedCalls = append(chainedCalls, phpChainedConstructorCalls(block)...)
	}
	if from.Language == "Rust" {
		// Rust module calls (`strings::index_of(...)`) are not receiver calls:
		// the left side is a `use`-bound module alias, not a value. Resolve them
		// through Rust import bindings and Cargo/module alias resolution.
		rustPathCalls = rustModulePathCalls(block)
	}
	if from.Language == "Perl" {
		// Perl method calls commonly omit parentheses (`$self->stash`,
		// `$base->protocol`), which the generic receiver scanner never sees.
		calls = mergeReceiverCalls(calls, perlReceiverCalls(block))
	}
	var csChainCalls []csharpChainCall
	if from.Language == "C#" {
		// One-hop member chains (`Dependencies.ModelDiffer.GetDifferences(`)
		// are matched by receiverCallRe as `ModelDiffer.GetDifferences(`, an
		// untypeable receiver; the dedicated extractor keeps the full chain so
		// class-level member types can resolve it hop by hop.
		csChainCalls = csharpMemberChainCalls(block)
	}
	// In Go, the final selector of h.child.M is not a call on a variable
	// named child. Only pass standalone selectors to the flat scanner.
	var inferred []RelationRecord
	var plan goCallPlan
	var planned bool
	if from.Language == "Go" && goImports != nil && goImports.dispatch != nil {
		plan, planned = goImports.dispatch.plans[from.ID]
	}
	if planned {
		inferred = plan.calls[:len(plan.calls):len(plan.calls)]
		var flat []receiverCall
		for _, c := range calls {
			if plan.flat[c.Receiver+"."+c.Method] {
				flat = append(flat, c)
			}
		}
		calls, allReceiverCalls = flat, flat
		chainedCalls, returnedCalls, chainedReturnCalls, deepChainedReturnCalls, returnedChainCalls, returnedDeepChainCalls = nil, nil, nil, nil, nil, nil
	}
	if len(inferred) == 0 && len(calls) == 0 && len(allReceiverCalls) == 0 && len(chainedCalls) == 0 && len(returnedCalls) == 0 && len(chainedReturnCalls) == 0 && len(deepChainedReturnCalls) == 0 && len(returnedChainCalls) == 0 && len(returnedDeepChainCalls) == 0 && len(rubyBareCalls) == 0 && len(phpStatics) == 0 && len(phpPropCalls) == 0 && len(phpFactoryChains) == 0 && len(rustPathCalls) == 0 && len(csChainCalls) == 0 && len(kotlinChains) == 0 && len(javaChains) == 0 && len(swiftChains) == 0 {
		return nil
	}
	varTypes := parameterVarTypes(from.Signature)
	if from.Language == "Swift" {
		// Swift parameters are `label name: inout Type` (`func f(remainder
		// buffer: inout ByteBuffer)`, `_ buffer: ByteBuffer`): the generic
		// colon branch only understands the bare `name: Type` form.
		for name, typeName := range swiftParameterVarTypes(from.Signature, from.Name) {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
			}
		}
	}
	localTypes := localVarTypes(body)
	// perlVarTypes holds Perl-inferred receiver types. They are kept OUT of the
	// shared localTypes/varTypes maps so a Perl package name can never resolve a
	// receiver call in another language's context (and vice versa); only the
	// language-gated Perl resolution loop below (perlCallableForType) reads them.
	perlVarTypes := map[string]string{}
	if from.Language == "Ruby" {
		for name, typeName := range rubyLocalVarTypes(block) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	if from.Language == "PHP" {
		// The PHP-aware constructor scan understands namespace-qualified
		// `new \Foo\Bar(...)`; its terminal segment wins over the generic
		// scanner's first-segment misread.
		for name, typeName := range phpLocalVarTypes(block) {
			localTypes[name] = typeName
		}
	}
	if from.Language == "Perl" {
		// A hop resolves within a package when some Perl sub of that name lives in
		// the package's own file (perlSymbolFileMatchesType), which is how the
		// fluent gate distinguishes a same-object chain from getter navigation.
		hopResolvable := func(hop, pkgType string) bool {
			for _, candidate := range sharedTypeCandidates(from, symbolsByShortName[hop]) {
				if candidate.Language != "Perl" {
					continue
				}
				if candidate.Kind != "function" && candidate.Kind != "method" {
					continue
				}
				if perlSymbolFileMatchesType(candidate.FilePath, pkgType) {
					return true
				}
			}
			return false
		}
		for name, typeName := range perlLocalVarTypes(block, hopResolvable) {
			perlVarTypes[name] = typeName
		}
	}
	if from.Language == "Kotlin" {
		// Declared-type locals (`val writerToClose: WebSocketWriter?`), which
		// the generic constructor-assignment scan cannot type.
		for name, typeName := range kotlinLocalVarTypes(block) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
		// Trailing-lambda parameters typed by the callee's declared
		// function-type parameter (`status(*code) { call, status -> ... }`
		// against `fun status(..., handler: suspend (ApplicationCall,
		// HttpStatusCode) -> Unit)`) or by an explicit annotation.
		for name, typeName := range kotlinLambdaParamVarTypes(block, from, symbolsByShortName) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	if from.Language == "C++" {
		// Declared locals (`Ledger ledger;`, `Ledger ledger(seed);`), which
		// C++ writes far more often than the constructor-assignment forms the
		// generic scanner understands. Without this a stack-allocated receiver
		// carries no type and every method call on it resolves to nothing.
		//
		// A name that is already a PARAMETER is skipped, and the reason is a
		// rule of the language rather than a heuristic: C++ forbids redeclaring
		// a parameter in the function body's top-level scope, so a declared
		// local sharing a parameter's name is NECESSARILY inside a nested block
		// and shadows the parameter only there. localTypes is function-wide and
		// overwrites varTypes unconditionally below, so without this guard one
		// nested `Account ledger;` retypes a `Ledger ledger` parameter for the
		// whole function: `ledger.Commit()` after the block resolved to
		// Account.Commit at confidence 0.85 with resolution=type_inferred, and
		// the correct edge to Ledger.Commit disappeared. That is a confidently
		// WRONG edge, which is worse than the missing one this scanner exists
		// to fix — so the parameter, whose type is declared rather than
		// inferred, wins. The cost is that calls on the shadowing local inside
		// the block go unresolved until receiver typing is scope-aware.
		for name, typeName := range cppLocalVarTypes(block) {
			if _, isParameter := varTypes[name]; isParameter {
				continue
			}
			// The declared left-hand type is authoritative and must replace the
			// generic constructor inference. For `acct::Ledger* ledger = new
			// acct::Ledger()` the generic `new T` scanner records the first path
			// segment (`acct`), while the C++ declaration scanner deliberately
			// records the terminal type (`Ledger`) used by the symbol index.
			localTypes[name] = typeName
		}
	}
	if scriptAnalysisLanguage(from.Language) == "TypeScript" {
		// Declared-type and Angular-DI locals (`const router: Router = ...`,
		// `const ref = inject(ViewContainerRef)`), which the generic
		// constructor-assignment scan cannot type.
		for name, typeName := range typeScriptLocalVarTypes(block) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	if from.Language == "Rust" {
		// Locals assigned from associated constructors (`let id =
		// task::Id::next()`) carry their receiver type in the path, not a
		// declaration annotation or constructor call shape the generic scanner
		// understands.
		for name, typeName := range rustAssociatedPathVarTypes(block) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	if from.Language == "Java" {
		// Declared-type locals (`BuiltInFactories builtInFactories =
		// Platform.builtInFactories;`), which the generic
		// constructor-assignment scan cannot type.
		for name, typeName := range javaLocalVarTypes(block) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	if from.Language == "Swift" {
		// Declared-type locals (`let decoded: ByteBuffer? = nil`) and
		// enum-case pattern bindings (`case .available(var buffer):` typed by
		// the file's `case available(ByteBuffer)` declaration), which the
		// generic constructor-assignment scan cannot type.
		for name, typeName := range swiftLocalVarTypes(block, swiftTypes.enumPayloads) {
			if _, exists := localTypes[name]; !exists {
				localTypes[name] = typeName
			}
		}
	}
	for name, typeName := range localTypes {
		varTypes[name] = typeName
	}
	if from.Language == "Go" {
		// Named result parameters (`func (c *Command) ExecuteC() (cmd
		// *Command, err error)`) declare typed locals exactly like
		// parameters, but the generic parameter scan reads the signature's
		// first paren group — a method's receiver — so `cmd.execute()`
		// receivers stayed untyped. Parameters and constructor-typed locals
		// win; named results fill the gaps.
		for name, typeName := range goNamedResultVarTypes(from.Signature) {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
			}
		}
	}
	factoryTypes := factoryReturnVarTypes(body, from.FilePath, returnTypesBySymbolNameAndFile)
	if from.Language == "Go" {
		// Multi-value assignments (`cmd, flags, err := c.Find(args)`) type
		// their first variable from the callee's declared first result; the
		// generic factory-assignment scan matches only single-variable,
		// unqualified factories.
		for name, typeName := range goMultiAssignReturnVarTypes(body, from, symbolsByShortName) {
			if _, exists := factoryTypes[name]; !exists {
				factoryTypes[name] = typeName
			}
		}
	}
	if from.Language == "PHP" {
		// `$v = $this->factory()` receivers typed by the factory's declared
		// return type, the PHP spelling of the factory-assignment tier above.
		for name, typeName := range phpThisFactoryVarTypes(block, from.FilePath, returnTypesBySymbolNameAndFile) {
			if _, exists := factoryTypes[name]; !exists {
				factoryTypes[name] = typeName
			}
		}
	}
	if from.Language == "Rust" {
		// Rust locals often come from a typed receiver method, e.g.
		// `let c = ctx.c();` where `ctx: GenerateChunkCtx` and `c()` returns
		// `&mut LinkerContext`. Type the local through the receiver method's
		// declared return type before resolving `c.method(...)`.
		for name, typeName := range rustReceiverFactoryVarTypes(block, varTypes, methodsByContainer, superContainerByID, symbolsByShortName, returnTypesBySymbolNameAndFile, from.FilePath) {
			if _, exists := factoryTypes[name]; !exists {
				factoryTypes[name] = typeName
			}
		}
	}
	for name, typeName := range factoryTypes {
		if _, exists := varTypes[name]; !exists {
			varTypes[name] = typeName
		}
	}
	// Kotlin class-property receivers (`taskQueue.execute(...)` where
	// `taskQueue` is a typed property or constructor val/var parameter). Lowest
	// tier: a same-named parameter or local shadows the property.
	kotlinPropReceivers := map[string]bool{}
	if from.Language == "Kotlin" {
		for name, typeName := range kotlinPropTypes {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
				kotlinPropReceivers[name] = true
			}
		}
		// Properties of the enclosing extension receiver type: inside
		// `fun ApplicationCall.respondStaticResource(...)` a bare receiver
		// `application` is `this.application`, typed by the workspace field
		// symbol `ApplicationCall.application: Application` — a cross-file
		// source kotlinPropTypes (same-file class properties) cannot see.
		if receiverType := kotlinExtensionReceiver(from.Signature, from.Name); receiverType != "" {
			for _, call := range calls {
				if call.Receiver == "this" || call.Receiver == "self" || call.Receiver == "super" {
					continue
				}
				if _, exists := varTypes[call.Receiver]; exists {
					continue
				}
				if typeName := kotlinFieldTypeOnType(receiverType, call.Receiver, from, symbolsByShortName); typeName != "" {
					varTypes[call.Receiver] = typeName
					kotlinPropReceivers[call.Receiver] = true
				}
			}
		}
	}
	typeScriptPropReceivers := map[string]bool{}
	if scriptAnalysisLanguage(from.Language) == "TypeScript" {
		for name, typeName := range typeScriptPropTypes {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
				typeScriptPropReceivers[name] = true
			}
		}
	}
	// Swift stored-property receivers (`_buffer.discardReadBytes()` extracted
	// from `self._buffer!....`, bare `delegate?.retry(...)`). Lowest tier: a
	// same-named parameter or local shadows the property.
	swiftPropReceivers := map[string]bool{}
	swiftChainLocalReceivers := map[string]bool{}
	swiftNestedTypeLocals := map[string]string{}
	if from.Language == "Swift" {
		for name, typeName := range swiftTypes.props {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
				swiftPropReceivers[name] = true
			}
		}
		// Locals bound from property chains (`let contentRange =
		// request.headers.range`), typed by hopping declared property types
		// through the workspace's field symbols. Locals of dotted nested
		// types (`if let firstRange = contentRange.ranges.first` ->
		// HTTPFields.Range.Value) resolve by qualified method name in a
		// dedicated pass below: their type symbols keep the short name, so
		// the flat tiers cannot look methods up on them.
		plainChainLocals, dottedChainLocals := swiftChainBoundLocalTypes(block, varTypes, symbolsByShortName)
		for name, typeName := range plainChainLocals {
			if _, exists := varTypes[name]; !exists {
				varTypes[name] = typeName
				swiftChainLocalReceivers[name] = true
			}
		}
		for name, dotted := range dottedChainLocals {
			if _, exists := varTypes[name]; !exists {
				swiftNestedTypeLocals[name] = dotted
			}
		}
	}
	// On parser recovery there may be no plan for this function. Retain
	// the source-based package-qualified and chain tiers in that case.
	var goQualifiedReceiverVars map[string]pkgQualType
	if from.Language == "Go" && !planned {
		goQualifiedReceiverVars = goInModuleQualifiedReceiverTypes(from.Signature, body, importsByName, goModules)
	}
	deepReturnedCallSuffixes := receiverDeepChainSuffixes(deepChainedReturnCalls, returnedDeepChainCalls)
	paramTypes := parameterVarTypes(from.Signature)
	if from.Language == "Swift" {
		for name, typeName := range swiftParameterVarTypes(from.Signature, from.Name) {
			if _, exists := paramTypes[name]; !exists {
				paramTypes[name] = typeName
			}
		}
	}
	for name := range localTypes {
		delete(paramTypes, name)
	}
	relations := inferred
	methodResolved := map[string]bool{}
	for _, call := range calls {
		method, confidence, reason, resolution, scope, ok := receiverQualifiedMethodTarget(from, call, sharedTypeCandidates(from, symbolsByShortName[call.Method]), returnTypesBySymbolNameAndFile)
		if !ok {
			continue
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    resolution,
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Receiver + "." + call.Method,
			}},
			WarningCodes: []string{},
		})
		methodResolved[call.Receiver+"."+call.Method] = true
	}
	if from.Language == "Perl" {
		for _, call := range calls {
			if methodResolved[call.Receiver+"."+call.Method] {
				continue
			}
			// Type-inferred resolution attributes call.Method to the package of
			// call.Receiver's inferred type, which is only sound when Method is
			// invoked directly on Receiver. perlReceiverCalls flattens multi-hop
			// chains (`$url->path->to_string`) to {head-receiver, terminal-method}
			// with Hops>=2, where the terminal method actually runs on the
			// intermediate object; resolving those here would emit a wrong CALLS
			// edge to a same-named sub in the head receiver's package. Restrict to
			// genuine single-hop calls (Hops<=1; the generic scanner's structurally
			// single-hop calls carry the zero default).
			if call.Hops > 1 {
				continue
			}
			// Read ONLY the Perl-isolated map: the shared varTypes never carries
			// Perl entries, so a same-named local of another language cannot leak in.
			typeName := perlVarTypes[call.Receiver]
			if typeName == "" {
				continue
			}
			target, ok := perlCallableForType(typeName, call.Method, sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			if !ok || target.ID == from.ID {
				continue
			}
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    0.76,
				Reason:        "Perl receiver call resolved via inferred package receiver type",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
			methodResolved[call.Receiver+"."+call.Method] = true
		}
	}
	for _, call := range calls {
		var targetID string
		confidence := 0.85
		reason := "method call resolved via inferred receiver type"
		resolution := "type_inferred"
		receiverTypeKind := ""
		switch call.Receiver {
		case "this", "self":
			if from.ContainerID == "" {
				continue
			}
			targetID = from.ContainerID
			confidence = 0.9
			reason = "method call on this/self resolved to the enclosing type"
		default:
			if typeName, ok := varTypes[call.Receiver]; ok {
				if _, ok := paramTypes[call.Receiver]; ok {
					confidence = 0.83
					reason = "method call resolved via typed parameter receiver"
				}
				if _, ok := factoryTypes[call.Receiver]; ok {
					confidence = 0.77
					reason = "method call resolved via assigned returned receiver type"
				}
				if kotlinPropReceivers[call.Receiver] || swiftPropReceivers[call.Receiver] || typeScriptPropReceivers[call.Receiver] {
					confidence = 0.8
					reason = "method call resolved via typed property receiver"
				}
				if swiftChainLocalReceivers[call.Receiver] {
					confidence = 0.75
					reason = "method call resolved via property-chain-typed local receiver"
				}
				sym, ok := typeLikeNamedWithMethod(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName, from.FilePath, call.Method, methodsByContainer, superContainerByID)
				if !ok {
					continue
				}
				targetID = sym.ID
				receiverTypeKind = sym.Kind
			} else if cls, ok := typeLikeNamedWithMethod(sharedTypeCandidates(from, symbolsByShortName[call.Receiver]), call.Receiver, from.FilePath, call.Method, methodsByContainer, superContainerByID); ok {
				// ClassName.method(): the receiver is itself a type name, not a
				// variable, so this is a static (class-qualified) call and the
				// target is that class's own method.
				confidence = 0.82
				reason = "static method call resolved to the named type"
				targetID = cls.ID
			} else if qt, ok := goQualifiedReceiverVars[call.Receiver]; ok {
				// `comm communicator.Communicator`: resolve the qualifier to the
				// in-module package's type (alias == directory basename, the Go
				// convention resolveQualifiedType already encodes) so the method
				// lookup below runs against the right declaration. For an interface
				// that declaration's members are its method requirements.
				sym, ok := resolveQualifiedType(from, qt, importsByName, symbolsByShortName, goModules)
				if !ok {
					continue
				}
				targetID = sym.ID
				receiverTypeKind = sym.Kind
				confidence = 0.8
				reason = "method call resolved via package-qualified receiver type"
			} else if qt, ok := pkgVarTypes[call.Receiver]; ok {
				// Package-level var of a package-qualified type (alias.Type). Resolve
				// the specific imported type so an ambiguous bare name (Encoder in
				// both json and cbor) maps to the right one.
				sym, ok := resolveQualifiedType(from, qt, importsByName, symbolsByShortName, goModules)
				if !ok {
					continue
				}
				targetID = sym.ID
				confidence = 0.78
				reason = "method call on package var resolved via qualified imported type"
			} else if typeName, ok := csharpReceiverMemberType(from, call.Receiver, fieldsByContainer, superContainerByID); ok {
				// C# class-level member receiver: `Dependencies.Method(...)`
				// where `Dependencies` is a typed property or field of the
				// enclosing class (or a base class).
				sym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName, from.FilePath)
				if !ok {
					continue
				}
				targetID = sym.ID
				confidence = 0.8
				reason = "method call resolved via typed property receiver"
			} else if from.ContainerID != "" && strings.EqualFold(call.Receiver, enclosingTypeShortName(from)) {
				// An untyped receiver named after the enclosing type resolves
				// to it: laravel/framework's Container.getClosure returns a
				// closure whose $container parameter is (by convention) the
				// container itself, so $container->resolve(...) is a call on
				// the enclosing class. The method-existence check below keeps
				// this honest — no edge unless the type defines the method.
				targetID = from.ContainerID
				confidence = 0.62
				reason = "method call receiver named after the enclosing type"
			} else {
				continue
			}
		}
		method, inherited, ok := lookupMethodUpChain(targetID, call.Method, methodsByContainer, superContainerByID)
		if ok && call.SetterAssign && from.Language == "Dart" {
			// A property-assignment call invokes the SETTER. For a read-write
			// property the container's short-name method index holds only the
			// last-declared accessor (getter or setter), so resolve the setter
			// explicitly and prefer it — otherwise the edge lands on the getter
			// about half the time (declaration-order dependent).
			if setter, setterInherited, found := dartSetterAccessor(targetID, call.Method, sharedTypeCandidates(from, symbolsByShortName[call.Method]), superContainerByID); found {
				method, inherited = setter, setterInherited
			}
		}
		if !ok && from.Language == "Ruby" && call.Method == "new" {
			// Ruby spells construction `Klass.new`; the constructor that runs is
			// the class's initialize method.
			method, inherited, ok = lookupMethodUpChain(targetID, "initialize", methodsByContainer, superContainerByID)
			if ok {
				reason = "Ruby Class.new call resolved to the class initialize constructor"
			}
		}
		if !ok && from.Language == "Swift" && receiverTypeKind == "protocol" {
			// A Swift protocol requirement without a default implementation
			// produces no method symbol (only `extension Proto` defaults do), so
			// member lookup on a protocol-typed receiver cannot find it. When
			// exactly one method in the workspace carries the name, resolve to
			// that sole implementation — the same unique-name stance as the Go
			// interface fallback.
			method, ok = uniqueMethodByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			if ok {
				confidence = minFloat(confidence, 0.7)
				reason = "protocol-typed receiver call resolved to the unique implementing method"
				resolution = "name_only"
			}
		}
		if !ok && scriptAnalysisLanguage(from.Language) == "TypeScript" && targetID != "" {
			if impl, implOK := uniqueImplementedMethod(targetID, call.Method, methodsByContainer, superContainerByID, implementersByContainer); implOK {
				method, ok = impl, true
				confidence = minFloat(confidence, 0.72)
				reason = "interface-typed receiver call resolved to the unique TypeScript implementation"
				resolution = "type_inferred"
			}
		}
		if !ok || method.ID == from.ID {
			continue
		}
		if definition, found := cPlusPlusOutOfLineDefinition(method, symbolsByShortName[method.Name]); found {
			// The receiver resolved to a header's in-class DECLARATION. The code
			// that runs is the out-of-line definition in the .cpp, so point the
			// edge there: leaving it on the declaration hides the implementation
			// from its own callers and from impact.
			method = definition
		}
		if inherited {
			// Resolved on a base class, not the receiver's own type. Still a real
			// call (single inheritance makes the target unambiguous), but one
			// resolution hop removed, so cap the confidence and mark it.
			confidence = minFloat(confidence, 0.82)
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    resolution,
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Receiver + "." + call.Method,
			}},
			WarningCodes: []string{},
		})
		if scriptAnalysisLanguage(from.Language) == "TypeScript" && strings.HasPrefix(strings.TrimSpace(method.Signature), "abstract ") {
			if impl, implOK := uniqueImplementedMethod(targetID, call.Method, methodsByContainer, superContainerByID, implementersByContainer); implOK && impl.ID != method.ID {
				implScope := "file"
				if impl.FilePath != from.FilePath {
					implScope = "module"
				}
				relations = append(relations, RelationRecord{
					RecordType: "relation", FromID: from.ID, ToID: impl.ID, Type: "CALLS",
					Confidence:    minFloat(confidence, 0.72),
					Reason:        "interface-typed receiver call resolved to the unique TypeScript implementation",
					RelationScope: implScope, Resolution: "type_inferred", TargetKind: "symbol",
					Evidence:     []Evidence{{Kind: "call_site", FilePath: from.FilePath, StartLine: from.StartLine, EndLine: from.EndLine, Detail: call.Receiver + "." + call.Method}},
					WarningCodes: []string{},
				})
			}
		}
		methodResolved[call.Receiver+"."+call.Method] = true
	}
	// TypeScript receiver expressions frequently carry their useful type one or
	// more property/collection hops away (`def.type._parseSync()`,
	// `option._parseSync()`). When ordinary type inference cannot recover that
	// receiver, accept a same-file method only if it is unique by short name and
	// belongs to the caller's own inheritance chain. This restores polymorphic
	// base-method calls without reviving the old arbitrary `obj.add()` -> bare
	// function `add` false edge or linking unrelated classes.
	if from.Language == "TypeScript" && from.ContainerID != "" {
		for _, call := range calls {
			key := call.Receiver + "." + call.Method
			if methodResolved[key] || len(importsByName[call.Receiver]) > 0 {
				continue
			}
			// A receiver annotation disqualifies the fallback only when it
			// resolves somewhere concrete: an imported type, or a same-file
			// type outside the caller's inheritance chain. A bare generic type
			// parameter (`run<T extends Base>(item: T)`) or an unknown name
			// resolves to nothing and must not suppress the polymorphic
			// base-method call.
			if typeName := varTypes[call.Receiver]; typeName != "" && typeScriptReceiverTypeResolvesElsewhere(typeName, from, importsByName, symbolsByShortName, superContainerByID) {
				continue
			}
			method, _, ok := lookupMethodUpChain(from.ContainerID, call.Method, methodsByContainer, superContainerByID)
			if !ok || method.ID == from.ID || method.FilePath != from.FilePath {
				continue
			}
			unique := 0
			for _, candidate := range sharedTypeCandidates(from, symbolsByShortName[call.Method]) {
				if candidate.Language == from.Language && candidate.Kind == "method" && candidate.FilePath == from.FilePath {
					unique++
				}
			}
			if unique != 1 {
				continue
			}
			methodResolved[key] = true
			relations = append(relations, RelationRecord{
				RecordType: "relation", FromID: from.ID, ToID: method.ID, Type: "CALLS",
				Confidence:    0.64,
				Reason:        "TypeScript receiver call matched unique same-file method on caller inheritance chain",
				RelationScope: "file", Resolution: "name_only", TargetKind: "symbol",
				Evidence:     []Evidence{{Kind: "call_site", FilePath: from.FilePath, StartLine: from.StartLine, EndLine: from.EndLine, Detail: key}},
				WarningCodes: []string{},
			})
		}
	}
	for _, call := range calls {
		if from.Language != "Zig" || call.Receiver == "this" || call.Receiver == "self" {
			continue
		}
		if methodResolved[call.Receiver+"."+call.Method] {
			continue
		}
		m, ok := uniqueMethodByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
		if !ok || m.ID == from.ID || m.FilePath != from.FilePath {
			continue
		}
		methodResolved[call.Receiver+"."+call.Method] = true
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          m.ID,
			Type:          "CALLS",
			Confidence:    0.62,
			Reason:        "Zig namespace-style receiver call matched same-file unique callable",
			RelationScope: "file",
			Resolution:    "name_only",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Receiver + "." + call.Method,
			}},
			WarningCodes: []string{},
		})
	}
	if from.Language == "Perl" {
		for _, call := range calls {
			if methodResolved[call.Receiver+"."+call.Method] {
				continue
			}
			target, ok := uniqueCallableByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]), from.Language)
			if !ok || target.ID == from.ID {
				continue
			}
			methodResolved[call.Receiver+"."+call.Method] = true
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    0.68,
				Reason:        "Perl receiver call matched globally unique subroutine name",
				RelationScope: scope,
				Resolution:    "name_only",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
		}
	}
	// Kotlin extension functions (`fun Closeable.closeQuietly()`) are top-level
	// functions, not members of the receiver's type, so the container lookups
	// above can never resolve `writerToClose.closeQuietly()`. When member
	// resolution failed, match the call against workspace extension functions:
	// by declared receiver type (the receiver's inferred type or one of its
	// spelled supertypes) when the receiver is typed, or by workspace-unique
	// name when it is not.
	if from.Language == "Kotlin" {
		for _, call := range calls {
			if call.Receiver == "this" || call.Receiver == "self" || call.Receiver == "super" {
				continue
			}
			if methodResolved[call.Receiver+"."+call.Method] {
				continue
			}
			receiverType := varTypes[call.Receiver]
			if receiverType == "" && isCapitalized(call.Receiver) {
				// A capitalized untyped receiver is a type/object reference
				// (`Companion.foo()`), not a value an extension is called on.
				continue
			}
			target, typeDirected, ok := kotlinExtensionFunctionTarget(call, receiverType, from, symbolsByShortName)
			if !ok || target.ID == from.ID {
				continue
			}
			confidence, reason, resolution := 0.78, "call resolved to Kotlin extension function matching the receiver type", "type_inferred"
			if !typeDirected {
				confidence, reason, resolution = 0.68, "call matched workspace-unique Kotlin extension function", "name_only"
			}
			methodResolved[call.Receiver+"."+call.Method] = true
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    confidence,
				Reason:        reason,
				RelationScope: scope,
				Resolution:    resolution,
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
		}
	}
	// Kotlin chained receivers (`call.application.resolveResource(...)`): the
	// base is a typed variable, the middle hop a declared property of that type
	// (workspace field symbols), and the terminal call resolves against the
	// property's type — as a member first, then as a type-directed extension
	// function.
	if from.Language == "Kotlin" {
		for _, chain := range kotlinChains {
			key := chain.Property + "." + chain.Method
			if methodResolved[key] {
				continue
			}
			baseType, ok := varTypes[chain.Base]
			if !ok {
				continue
			}
			propType := kotlinFieldTypeOnType(baseType, chain.Property, from, symbolsByShortName)
			if propType == "" {
				continue
			}
			var target SymbolRecord
			resolved := false
			if sym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[propType]), propType, from.FilePath); ok {
				if method, _, ok := lookupMethodUpChain(sym.ID, chain.Method, methodsByContainer, superContainerByID); ok {
					target, resolved = method, true
				}
			}
			if !resolved {
				if ext, typeDirected, ok := kotlinExtensionFunctionTarget(receiverCall{Method: chain.Method}, propType, from, symbolsByShortName); ok && typeDirected {
					target, resolved = ext, true
				}
			}
			if !resolved || target.ID == from.ID {
				continue
			}
			methodResolved[key] = true
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    0.75,
				Reason:        "method call resolved via typed property of chained receiver",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    chain.Detail,
				}},
				WarningCodes: []string{},
			})
		}
	}
	// Swift property-chain receivers (`request.fileio.streamFile(...)`): the
	// base is a typed variable, the middle hop a declared (stored or computed)
	// property — including properties added in `extension` blocks, whose field
	// symbols carry the extended type in their qualified name even when the
	// extension lives away from the type's file — and the terminal call
	// resolves against the property's type. An untyped base (route-handler
	// closure parameters like `app.get { req ... }` carry no annotation) falls
	// back to the workspace-unique property name, still gated by the tail
	// method existing on the property's declared type.
	if from.Language == "Swift" {
		for _, chain := range swiftChains {
			key := chain.Property + "." + chain.Method
			if methodResolved[key] {
				continue
			}
			if chain.Base == "self" || chain.Base == "super" {
				// The flat scanner already reads `self.prop.method(` as
				// `prop.method(`, which the stored-property tier types.
				continue
			}
			baseType, baseTyped := varTypes[chain.Base]
			propType := ""
			nameOnly := false
			if baseTyped {
				propType = swiftFieldTypeOnType(baseType, chain.Property, symbolsByShortName)
			} else {
				propType = swiftUniqueFieldType(chain.Property, symbolsByShortName)
				nameOnly = propType != ""
			}
			if propType == "" {
				continue
			}
			var target SymbolRecord
			resolved := false
			if sym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[propType]), propType, from.FilePath); ok {
				if method, _, ok := lookupMethodUpChain(sym.ID, chain.Method, methodsByContainer, superContainerByID); ok {
					target, resolved = method, true
				}
			}
			if !resolved {
				// Extension members declared in a different file than their
				// type are scoped under the extended type's name but never
				// linked to its container; resolve them by qualified name.
				target, resolved = swiftUniqueQualifiedMethod(propType, chain.Method, symbolsByShortName)
			}
			if !resolved || target.ID == from.ID {
				continue
			}
			confidence, reason, resolution := 0.75, "method call resolved via typed property of chained receiver", "type_inferred"
			if nameOnly {
				confidence, reason, resolution = 0.68, "chained receiver typed via workspace-unique Swift property", "name_only"
			}
			methodResolved[key] = true
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    confidence,
				Reason:        reason,
				RelationScope: scope,
				Resolution:    resolution,
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    chain.Detail,
				}},
				WarningCodes: []string{},
			})
		}
		// Locals chain-bound to dotted nested types (`if let firstRange =
		// contentRange.ranges.first` -> HTTPFields.Range.Value): the nested
		// type's symbol keeps its short name (often ambiguous, e.g. two
		// `Value` enums per header type), so calls on these receivers resolve
		// by the method's unique dotted qualified name instead.
		for _, call := range calls {
			key := call.Receiver + "." + call.Method
			if methodResolved[key] {
				continue
			}
			dottedType := swiftNestedTypeLocals[call.Receiver]
			if dottedType == "" {
				continue
			}
			method, ok := swiftUniqueQualifiedMethod(dottedType, call.Method, symbolsByShortName)
			if !ok || method.ID == from.ID {
				continue
			}
			methodResolved[key] = true
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    0.75,
				Reason:        "method call resolved via nested-type property-chain local receiver",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
		}
	}
	if from.Language == "Swift" {
		swiftChainTails := swiftReceiverCallTailsInLongerChains(block)
		for _, chain := range swiftChains {
			swiftChainTails[chain.Property+"."+chain.Method] = true
		}
		for _, call := range calls {
			key := call.Receiver + "." + call.Method
			if methodResolved[key] || swiftChainTails[key] {
				continue
			}
			target, ok := swiftReceiverMethodByArgumentLabels(call, sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			if !ok || target.ID == from.ID {
				continue
			}
			methodResolved[key] = true
			scope := "file"
			if target.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          target.ID,
				Type:          "CALLS",
				Confidence:    0.66,
				Reason:        "Swift receiver call matched unique argument-label signature",
				RelationScope: scope,
				Resolution:    "signature",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
		}
	}
	// Java fluent constructor chains (`new Retrofit.Builder().baseUrl(...)
	// .build()`): every chained method resolves against the constructed type
	// when the whole chain is defined on it (fluent builders return `this`);
	// otherwise only the first call — dispatched on the constructed value
	// itself — is trusted.
	if from.Language == "Java" {
		for _, chain := range javaChains {
			sym, ok := javaResolveConstructedType(chain, from, symbolsByShortName)
			if !ok {
				continue
			}
			targets := make([]SymbolRecord, 0, len(chain.Methods))
			for _, name := range chain.Methods {
				method, _, ok := lookupMethodUpChain(sym.ID, name, methodsByContainer, superContainerByID)
				if !ok {
					break
				}
				targets = append(targets, method)
			}
			if len(targets) == 0 {
				continue
			}
			if len(targets) < len(chain.Methods) {
				targets = targets[:1]
			}
			for _, method := range targets {
				if method.ID == from.ID {
					continue
				}
				scope := "file"
				if method.FilePath != from.FilePath {
					scope = "module"
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        from.ID,
					ToID:          method.ID,
					Type:          "CALLS",
					Confidence:    0.78,
					Reason:        "method call resolved via fluent constructor chain type",
					RelationScope: scope,
					Resolution:    "type_inferred",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      "call_site",
						FilePath:  from.FilePath,
						StartLine: from.StartLine,
						EndLine:   from.EndLine,
						Detail:    chain.Detail,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	// Ruby receiver-less calls target implicit self: emit an edge when the bare
	// word resolves to a method of the enclosing class (or an ancestor). The
	// candidate list already excludes keywords, locals, parameters, and hash
	// keys; requiring a same-class method match keeps this precise.
	for _, name := range rubyBareCalls {
		if name == from.Name || from.ContainerID == "" {
			continue
		}
		method, inherited, ok := lookupMethodUpChain(from.ContainerID, name, methodsByContainer, superContainerByID)
		if !ok || method.ID == from.ID {
			continue
		}
		confidence := 0.85
		reason := "receiver-less Ruby call resolved to a method of the enclosing class"
		if inherited {
			confidence = 0.8
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    "type_inferred",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    name,
			}},
			WarningCodes: []string{},
		})
	}
	// PHP `Class::method()` / `self::` / `static::` / `parent::` static calls:
	// resolve the class reference (terminal segment against the workspace type
	// index, or the enclosing class / its superclass for the keywords), then
	// look the method up the inheritance chain like every other receiver call.
	for _, call := range phpStatics {
		var targetID string
		confidence := 0.82
		reason := "PHP static method call resolved to the named class"
		switch call.Class {
		case "self", "static":
			targetID = from.ContainerID
			confidence = 0.9
			reason = "PHP self/static call resolved to the enclosing class"
		case "parent":
			targetID = superContainerByID[from.ContainerID]
			confidence = 0.85
			reason = "PHP parent:: call resolved to the superclass"
		default:
			cls, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[call.Class]), call.Class, from.FilePath)
			if !ok {
				continue
			}
			targetID = cls.ID
		}
		if targetID == "" {
			continue
		}
		method, inherited, ok := lookupMethodUpChain(targetID, call.Method, methodsByContainer, superContainerByID)
		if !ok || method.ID == from.ID {
			continue
		}
		if inherited && call.Class != "parent" {
			confidence = minFloat(confidence, 0.82)
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    "type_inferred",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Detail,
			}},
			WarningCodes: []string{},
		})
	}
	// PHP `$this->prop->method()` property receivers: the property's type comes
	// from this file's typed declarations, @var docblocks, or constructor
	// assignments (phpPropertyTypes, computed once per file by the caller).
	for _, call := range phpPropCalls {
		typeName, ok := phpPropTypes[call.Receiver]
		if !ok {
			continue
		}
		sym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName, from.FilePath)
		if !ok {
			continue
		}
		method, inherited, ok := lookupMethodUpChain(sym.ID, call.Method, methodsByContainer, superContainerByID)
		if !ok || method.ID == from.ID {
			continue
		}
		confidence := 0.8
		reason := "method call resolved via typed property receiver"
		if inherited {
			confidence = 0.78
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    "type_inferred",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    "this->" + call.Receiver + "->" + call.Method,
			}},
			WarningCodes: []string{},
		})
	}
	// Generated factory convention: a property typed `CustomerFactory` exposes
	// `create()`, whose returned object is the generated product type
	// (`Customer`). Resolve the terminal chain call on that product.
	for _, call := range phpFactoryChains {
		factoryType, ok := phpPropTypes[call.Property]
		if !ok || call.FactoryMethod != "create" || !strings.HasSuffix(factoryType, "Factory") {
			continue
		}
		typeName := strings.TrimSuffix(factoryType, "Factory")
		if typeName == "" {
			continue
		}
		sym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName, from.FilePath)
		if !ok {
			continue
		}
		method, inherited, ok := lookupMethodUpChain(sym.ID, call.Method, methodsByContainer, superContainerByID)
		if !ok || method.ID == from.ID {
			continue
		}
		confidence := 0.72
		reason := "PHP factory property chain resolved via generated Factory::create product type"
		if inherited {
			confidence = 0.7
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    "type_inferred",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Detail,
			}},
			WarningCodes: []string{},
		})
	}
	relations = append(relations, rustModulePathCallRelations(from, rustPathCalls, importsByName, symbolsByShortName)...)
	// C# one-hop member chains `A.B.Method(...)`: A is a typed member of the
	// enclosing class (or a typed parameter/local), B a typed property on A's
	// type — declared in that type's own file — and Method resolves up B's
	// type's inheritance chain. Interface-typed members resolve to the
	// interface's method symbol, matching how the call is dispatched.
	for _, call := range csChainCalls {
		if methodResolved[call.Property+"."+call.Method] {
			// The generic scanner read this site as `B.Method(` and a typed
			// tier above already resolved that pair (e.g. the enclosing class
			// itself has a member named B of the same type); don't double-emit.
			continue
		}
		// The property is looked up on A's type — or on the enclosing class
		// itself when the chain is spelled `this.B.Method(` / `base.B.Method(`
		// (the member walk already covers inherited members for both).
		propContainer, propFile := "", from.FilePath
		if call.Receiver == "this" || call.Receiver == "base" {
			propContainer = from.ContainerID
		} else {
			receiverType, ok := csharpReceiverMemberType(from, call.Receiver, fieldsByContainer, superContainerByID)
			if !ok {
				receiverType, ok = varTypes[call.Receiver]
			}
			if !ok {
				continue
			}
			receiverSym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[receiverType]), receiverType, from.FilePath)
			if !ok {
				continue
			}
			propContainer, propFile = receiverSym.ID, receiverSym.FilePath
		}
		if propContainer == "" {
			continue
		}
		propType, ok := csharpMemberType(fieldsByContainer, superContainerByID, propContainer, call.Property)
		if !ok {
			continue
		}
		propSym, ok := firstTypeLikeNamedPreferFile(sharedTypeCandidates(from, symbolsByShortName[propType]), propType, propFile)
		if !ok {
			continue
		}
		method, inherited, ok := lookupMethodUpChain(propSym.ID, call.Method, methodsByContainer, superContainerByID)
		if !ok || method.ID == from.ID {
			continue
		}
		confidence := 0.75
		reason := "method call resolved via typed property chain receiver"
		if inherited {
			confidence = 0.73
			reason += " (inherited from a base type)"
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    "type_inferred",
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Detail,
			}},
			WarningCodes: []string{},
		})
		// The generic scanner saw this site as `B.Method(`; mark that pair
		// resolved so the fallback tiers below do not re-emit for it.
		methodResolved[call.Property+"."+call.Method] = true
	}
	// C# extension methods: `x.Ext(...)` never resolves through the receiver's
	// type (the method is a static on an unrelated static class), so a receiver
	// call left unresolved by the typed tiers falls back to the workspace's
	// unique extension-shaped method with that name (static + `this` first
	// parameter). Uniqueness keeps this conflict-free, as in the Go fallback.
	if from.Language == "C#" {
		for _, call := range allReceiverCalls {
			if call.Receiver == "this" || call.Receiver == "self" || call.Receiver == "base" {
				continue
			}
			if methodResolved[call.Receiver+"."+call.Method] {
				continue
			}
			method, ok := csharpUniqueExtensionMethod(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			if !ok || method.ID == from.ID {
				continue
			}
			methodResolved[call.Receiver+"."+call.Method] = true
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    0.7,
				Reason:        "method call resolved to the unique C# extension method",
				RelationScope: scope,
				Resolution:    "name_only",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Receiver + "." + call.Method,
				}},
				WarningCodes: []string{},
			})
		}
	}
	for _, call := range chainedCalls {
		sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[call.TypeName]), call.TypeName)
		if !ok {
			continue
		}
		confidence := 0.8
		reason := "method call resolved via chained constructor type"
		resolution := "type_inferred"
		method, ok := methodsByContainer[sym.ID][call.Method]
		if !ok && interfaceSignatureDeclaresMethod(sym.Signature, call.Method) {
			// The "constructor" here is really an interface-typed accessor: a Go
			// getter is conventionally named after the interface it returns
			// (s.AuthStore().IsAdminPermitted()), and interface methods are
			// declared inside the type declaration rather than as method
			// symbols. When the interface names this method and exactly one
			// method in the workspace carries the name, resolve to that sole
			// implementation — the same unique-name tier as the receiver-call
			// fallback.
			method, ok = uniqueMethodByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			confidence = 0.7
			reason = "interface method call resolved to the unique implementing method"
			resolution = "name_only"
		}
		if !ok || method.ID == from.ID {
			continue
		}
		scope := "file"
		if method.FilePath != from.FilePath {
			scope = "module"
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        from.ID,
			ToID:          method.ID,
			Type:          "CALLS",
			Confidence:    confidence,
			Reason:        reason,
			RelationScope: scope,
			Resolution:    resolution,
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "call_site",
				FilePath:  from.FilePath,
				StartLine: from.StartLine,
				EndLine:   from.EndLine,
				Detail:    call.Detail,
			}},
			WarningCodes: []string{},
		})
	}
	for _, call := range returnedCalls {
		if deepReturnedCallSuffixes[call.Factory+"."+call.Method] {
			continue
		}
		returnTypes := returnTypesBySymbolNameAndFile[call.Factory][from.FilePath]
		if len(returnTypes) == 0 && from.Language == "Go" {
			// A Go factory is commonly declared in a sibling file of the same
			// package (one package spans a directory), so fall back to the
			// package-level return types when this file declares no such factory.
			returnTypes = returnTypesBySymbolNameAndDir[call.Factory][filepath.ToSlash(filepath.Dir(from.FilePath))]
		}
		if len(returnTypes) == 0 && from.Language == "Rust" {
			method, ok := uniqueMethodByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
			if !ok || method.ID == from.ID || method.Language != "Rust" {
				continue
			}
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    0.66,
				Reason:        "Rust returned receiver call matched globally unique method name",
				RelationScope: scope,
				Resolution:    "name_only",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Detail,
				}},
				WarningCodes: []string{},
			})
			continue
		}
		for _, typeName := range returnTypes {
			sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
			if !ok {
				continue
			}
			confidence := 0.78
			reason := "method call resolved via returned receiver type"
			resolution := "type_inferred"
			method, ok := methodsByContainer[sym.ID][call.Method]
			if !ok && interfaceSignatureDeclaresMethod(sym.Signature, call.Method) {
				// Interface-typed return whose requirement carries no method symbol
				// of its own — an embedded interface (`interface { io.Reader }`)
				// contributes requirements the local declaration does not spell.
				// When the locally-known interface names this method and exactly
				// one method in the workspace carries the name, resolve to that
				// sole implementation — the same unique-name tier as the
				// receiver-call fallback.
				method, ok = uniqueMethodByShortName(sharedTypeCandidates(from, symbolsByShortName[call.Method]))
				confidence = 0.7
				reason = "interface-typed return resolved to the unique implementing method"
				resolution = "name_only"
			}
			if !ok || method.ID == from.ID {
				continue
			}
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    confidence,
				Reason:        reason,
				RelationScope: scope,
				Resolution:    resolution,
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Detail,
				}},
				WarningCodes: []string{},
			})
			break
		}
	}
	for _, call := range chainedReturnCalls {
		for _, typeName := range methodReturnChainTypes(from, call.TypeName, []string{call.FirstMethod}, methodsByContainer, symbolsByShortName, returnTypesBySymbolNameAndFile) {
			sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
			if !ok {
				continue
			}
			method, ok := methodsByContainer[sym.ID][call.Method]
			if !ok || method.ID == from.ID {
				continue
			}
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    0.74,
				Reason:        "method call resolved via chained constructor-return type",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Detail,
				}},
				WarningCodes: []string{},
			})
			break
		}
	}
	for _, call := range deepChainedReturnCalls {
		if len(call.Methods) < 2 {
			continue
		}
		intermediateMethods := call.Methods[:len(call.Methods)-1]
		finalMethod := call.Methods[len(call.Methods)-1]
		for _, typeName := range methodReturnChainTypes(from, call.TypeName, intermediateMethods, methodsByContainer, symbolsByShortName, returnTypesBySymbolNameAndFile) {
			sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
			if !ok {
				continue
			}
			method, ok := methodsByContainer[sym.ID][finalMethod]
			if !ok || method.ID == from.ID {
				continue
			}
			scope := "file"
			if method.FilePath != from.FilePath {
				scope = "module"
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          method.ID,
				Type:          "CALLS",
				Confidence:    0.71,
				Reason:        "method call resolved via deep chained constructor-return type",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    call.Detail,
				}},
				WarningCodes: []string{},
			})
			break
		}
	}
	for _, call := range returnedChainCalls {
		for _, factoryTypeName := range returnTypesBySymbolNameAndFile[call.Factory][from.FilePath] {
			for _, typeName := range methodReturnChainTypes(from, factoryTypeName, []string{call.FirstMethod}, methodsByContainer, symbolsByShortName, returnTypesBySymbolNameAndFile) {
				sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
				if !ok {
					continue
				}
				method, ok := methodsByContainer[sym.ID][call.Method]
				if !ok || method.ID == from.ID {
					continue
				}
				scope := "file"
				if method.FilePath != from.FilePath {
					scope = "module"
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        from.ID,
					ToID:          method.ID,
					Type:          "CALLS",
					Confidence:    0.73,
					Reason:        "method call resolved via chained returned receiver type",
					RelationScope: scope,
					Resolution:    "type_inferred",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      "call_site",
						FilePath:  from.FilePath,
						StartLine: from.StartLine,
						EndLine:   from.EndLine,
						Detail:    call.Detail,
					}},
					WarningCodes: []string{},
				})
				break
			}
			break
		}
	}
	for _, call := range returnedDeepChainCalls {
		if len(call.Methods) < 2 {
			continue
		}
		intermediateMethods := call.Methods[:len(call.Methods)-1]
		finalMethod := call.Methods[len(call.Methods)-1]
		for _, factoryTypeName := range returnTypesBySymbolNameAndFile[call.Factory][from.FilePath] {
			for _, typeName := range methodReturnChainTypes(from, factoryTypeName, intermediateMethods, methodsByContainer, symbolsByShortName, returnTypesBySymbolNameAndFile) {
				sym, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
				if !ok {
					continue
				}
				method, ok := methodsByContainer[sym.ID][finalMethod]
				if !ok || method.ID == from.ID {
					continue
				}
				scope := "file"
				if method.FilePath != from.FilePath {
					scope = "module"
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        from.ID,
					ToID:          method.ID,
					Type:          "CALLS",
					Confidence:    0.7,
					Reason:        "method call resolved via deep chained returned receiver type",
					RelationScope: scope,
					Resolution:    "type_inferred",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      "call_site",
						FilePath:  from.FilePath,
						StartLine: from.StartLine,
						EndLine:   from.EndLine,
						Detail:    call.Detail,
					}},
					WarningCodes: []string{},
				})
				break
			}
			break
		}
	}
	return appendGoInterfaceImplementationCalls(relations, from, symbolsByShortName, goImports)
}

func receiverQualifiedMethodTarget(from SymbolRecord, call receiverCall, candidates []SymbolRecord, returnTypesBySymbolNameAndFile map[string]map[string][]string) (SymbolRecord, float64, string, string, string, bool) {
	qualified := call.Receiver + "." + call.Method
	var matches []SymbolRecord
	var sameFile []SymbolRecord
	for _, candidate := range candidates {
		if candidate.ID == from.ID || candidate.Kind != "method" {
			continue
		}
		if candidate.QualifiedName != qualified && candidate.Name != qualified {
			continue
		}
		matches = append(matches, candidate)
		if candidate.FilePath == from.FilePath {
			sameFile = append(sameFile, candidate)
		}
	}
	if len(sameFile) == 1 {
		return sameFile[0], 0.82, "receiver call resolved to same-file qualified method symbol", "exact", "file", true
	}
	if target, ok := receiverQualifiedOverloadByArgReturnType(from, call, sameFile, returnTypesBySymbolNameAndFile); ok {
		return target, 0.8, "receiver call overload resolved from nested argument return type", "type_inferred", "file", true
	}
	if len(matches) == 1 {
		scope := "workspace"
		if matches[0].FilePath != from.FilePath {
			scope = "module"
		}
		return matches[0], 0.66, "receiver call matched globally unique qualified method symbol", "name_only", scope, true
	}
	if target, ok := receiverQualifiedOverloadByArgReturnType(from, call, matches, returnTypesBySymbolNameAndFile); ok {
		scope := "workspace"
		if target.FilePath != from.FilePath {
			scope = "module"
		}
		return target, 0.78, "receiver call overload resolved from nested argument return type", "type_inferred", scope, true
	}
	return SymbolRecord{}, 0, "", "", "", false
}

// goInterfaceImplementationFanoutCap bounds how many concrete implementations a
// single interface-method call may additionally bind to. Past it the call is
// genuinely polymorphic and the interface node alone is the honest answer:
// fanning an `io.Writer.Write` call out to every writer in a repository is noise,
// not resolution.
const goInterfaceImplementationFanoutCap = 8

// goInterfaceRequirementMethod reports whether a Go method symbol is an interface
// method requirement rather than a concrete method with a body. A Go method
// declaration always spells `func (recv T) Name(...)`; a requirement is written
// bare inside the interface body (`Disconnect() error`), so the leading `func`
// keyword is the discriminator and no container lookup is needed.
func goInterfaceRequirementMethod(symbol SymbolRecord) bool {
	return symbol.Language == "Go" && symbol.Kind == "method" &&
		!strings.HasPrefix(strings.TrimSpace(symbol.Signature), "func")
}

// goMethodSignaturesMatch compares signatures using only explicit import evidence.
// The relation path also supplies package declarations through goFileImports.
func goMethodSignaturesMatch(requirement, implementation string, requirementImports, implementationImports map[string]string) bool {
	return compareGoSignatures(requirement, implementation,
		&goTypeScope{imports: requirementImports}, &goTypeScope{imports: implementationImports}) == goTypeMatch
}

// goNormalizedMethodSignature renders a Go method signature — an interface
// requirement (`Upload(path string, r io.Reader) error`) or a concrete
// declaration (`func (c *Communicator) Upload(path string, r io.Reader) error`)
// — as `(paramTypes)(resultTypes)`. The receiver, the method name and every
// parameter/result name are dropped. It declines (false) on a generic
// type-parameter list and on any list it cannot split into types.
func goNormalizedMethodSignature(signature string) (string, bool) {
	return goNormalizedMethodSignatureWithWalk(signature, &goEvidenceWalk{})
}

func goNormalizedMethodSignatureWithWalk(signature string, walk *goEvidenceWalk) (string, bool) {
	if walk == nil || walk.exhausted {
		return "", false
	}
	// Input storage is borrowed rather than constructed key output, but bounding
	// it independently keeps parameter metadata proportional to a fixed input.
	if len(signature) > goEvidenceKeyByteBudget {
		walk.exhausted = true
		return "", false
	}
	rest := strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(signature), "{"))
	if after, ok := strings.CutPrefix(rest, "func"); ok {
		rest = strings.TrimSpace(after)
		if strings.HasPrefix(rest, "(") { // method receiver
			closing := matchingParen(rest, 0)
			if closing < 0 {
				return "", false
			}
			rest = strings.TrimSpace(rest[closing+1:])
		}
	}
	name := 0
	for name < len(rest) && identifierByte(rest[name]) && rest[name] != '.' {
		name++
	}
	if name == 0 {
		return "", false
	}
	rest = strings.TrimSpace(rest[name:])
	if strings.HasPrefix(rest, "[") { // generic method: decline rather than guess
		return "", false
	}
	if !strings.HasPrefix(rest, "(") {
		return "", false
	}
	closing := matchingParen(rest, 0)
	if closing < 0 {
		return "", false
	}
	params, ok := goSignatureTypeList(rest[1:closing], walk)
	if !ok {
		return "", false
	}
	results := strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(rest[closing+1:]), "{"))
	if strings.HasPrefix(results, "(") {
		end := matchingParen(results, 0)
		if end < 0 || strings.TrimSpace(results[end+1:]) != "" {
			return "", false
		}
		results = results[1:end]
	}
	resultTypes, ok := goSignatureTypeList(results, walk)
	if !ok {
		return "", false
	}
	remaining, ok := walk.remaining()
	if !ok {
		return "", false
	}
	length, ok := goEvidenceAddRepeatedLength(0, 1, 4, remaining)
	if !ok {
		walk.exhausted = true
		return "", false
	}
	addTypes := func(types []string) bool {
		for i, typeText := range types {
			if i > 0 {
				length, ok = goEvidenceAddRepeatedLength(length, 1, 1, remaining)
				if !ok {
					return false
				}
			}
			length, ok = goEvidenceAddRepeatedLength(length, len(typeText), 1, remaining)
			if !ok {
				return false
			}
		}
		return true
	}
	if !addTypes(params) || !addTypes(resultTypes) {
		walk.exhausted = true
		return "", false
	}
	if !walk.reserve(length) {
		return "", false
	}
	var normalized strings.Builder
	normalized.Grow(length)
	writeTypes := func(types []string) {
		for i, typeText := range types {
			if i > 0 {
				normalized.WriteByte(',')
			}
			normalized.WriteString(typeText)
		}
	}
	normalized.WriteByte('(')
	writeTypes(params)
	normalized.WriteString(")(")
	writeTypes(resultTypes)
	normalized.WriteByte(')')
	return normalized.String(), true
}

// goSignatureTypeList reduces a Go parameter or result list to its types. Go
// requires a list to be entirely named or entirely unnamed, so one part of the
// form `ident <type>` marks the whole list named; in a named list a bare
// identifier is a grouped name that borrows the type declared to its right
// (`a, b string`).
func goSignatureTypeList(list string, walk *goEvidenceWalk) ([]string, bool) {
	if walk == nil || walk.exhausted {
		return nil, false
	}
	list = strings.TrimSpace(list)
	if list == "" {
		return nil, true
	}
	parts := splitTopLevelParameters(list)
	named := false
	for _, part := range parts {
		if _, _, ok := goNamedParamSplit(part); ok {
			named = true
			break
		}
	}
	types := make([]string, len(parts))
	if !named {
		for i, part := range parts {
			typeText, ok := goCanonicalTypeText(part, walk)
			if !ok || typeText == "" {
				return nil, false
			}
			types[i] = typeText
		}
		return types, true
	}
	pending := ""
	for i := len(parts) - 1; i >= 0; i-- {
		part := strings.TrimSpace(parts[i])
		if _, typeText, ok := goNamedParamSplit(part); ok {
			pending, ok = goCanonicalTypeText(typeText, walk)
			if !ok {
				return nil, false
			}
		} else if !isTypeName(part) {
			// In a named list every remaining part must be a grouped name.
			return nil, false
		}
		if pending == "" {
			return nil, false
		}
		types[i] = pending
	}
	return types, true
}

// goTypeLeadKeywords are the words that open a type expression, so a part
// beginning with one (`chan int`, `func(int) error`) is an unnamed type and not
// a `name type` pair.
var goTypeLeadKeywords = map[string]bool{"chan": true, "func": true, "map": true, "struct": true, "interface": true}

// goNamedParamSplit splits `name type` when the part is unambiguously that.
func goNamedParamSplit(part string) (string, string, bool) {
	part = strings.TrimSpace(part)
	i := 0
	for i < len(part) && identifierByte(part[i]) && part[i] != '.' {
		i++
	}
	if i == 0 || i >= len(part) || (part[i] != ' ' && part[i] != '\t') {
		return "", "", false
	}
	name := part[:i]
	if goTypeLeadKeywords[name] {
		return "", "", false
	}
	typeText := strings.TrimSpace(part[i:])
	if typeText == "" {
		return "", "", false
	}
	return name, typeText, true
}

// goCanonicalTypeText drops whitespace that is not separating two identifier
// characters, so `map[string] int` and `map[string]int` compare equal while
// `chan int` keeps its word break.
func goCanonicalTypeText(text string, walk *goEvidenceWalk) (string, bool) {
	if walk == nil || walk.exhausted {
		return "", false
	}
	length := 0
	prevIdent, pendingSpace := false, false
	for i := 0; i < len(text); i++ {
		c := text[i]
		if c == ' ' || c == '\t' || c == '\n' || c == '\r' {
			pendingSpace = length > 0
			continue
		}
		cur := identifierByte(c)
		if pendingSpace && prevIdent && cur {
			length++
		}
		pendingSpace = false
		length++
		prevIdent = cur
	}
	if !walk.reserve(length) {
		return "", false
	}
	var out strings.Builder
	out.Grow(length)
	prevIdent, pendingSpace = false, false
	for i := 0; i < len(text); i++ {
		c := text[i]
		if c == ' ' || c == '\t' || c == '\n' || c == '\r' {
			pendingSpace = out.Len() > 0
			continue
		}
		cur := identifierByte(c)
		if pendingSpace && prevIdent && cur {
			out.WriteByte(' ')
		}
		pendingSpace = false
		out.WriteByte(c)
		prevIdent = cur
	}
	return out.String(), true
}

// goMethodSymbolByID resolves a symbol ID back to its record using only the
// short-name index. A method's stable ID ends in `:method:<Container>.<Name>`, so
// the trailing dotted segment gives the bucket to search; anything else (a file
// or external target) resolves to nothing.
func goMethodSymbolByID(id string, symbolsByShortName map[string][]SymbolRecord) (SymbolRecord, bool) {
	marker := strings.LastIndex(id, ":method:")
	if marker < 0 {
		return SymbolRecord{}, false
	}
	qualified := id[marker+len(":method:"):]
	shortName := qualified
	if dot := strings.LastIndex(qualified, "."); dot >= 0 {
		shortName = qualified[dot+1:]
	}
	for _, candidate := range symbolsByShortName[shortName] {
		if candidate.ID == id {
			return candidate, true
		}
	}
	return SymbolRecord{}, false
}

// appendGoInterfaceImplementationCalls carries every CALLS edge that landed on a
// Go interface method requirement through to the concrete methods that satisfy
// it. It runs once over the finished relation list rather than at each of the
// dozen typed-receiver tiers, so a call reached through a parameter type, a
// returned type or a constructor chain is treated identically. Existing edges are
// never rewritten — this is purely additive, and the interface node keeps the
// incoming edge that used to be impossible (a Go interface had no method symbols
// at all, so terraform's communicator.Communicator was a dead end).
func appendGoInterfaceImplementationCalls(relations []RelationRecord, from SymbolRecord, symbolsByShortName map[string][]SymbolRecord, goImports *goFileImports) []RelationRecord {
	if from.Language != "Go" || len(relations) == 0 || goImports == nil || goImports.dispatch == nil {
		return relations
	}
	existing := map[string]bool{}
	for _, relation := range relations {
		if relation.Type == "CALLS" {
			existing[relation.ToID] = true
		}
	}
	// Deterministic order: walk the relations, not a map.
	var added []RelationRecord
	for _, relation := range relations {
		if relation.Type != "CALLS" {
			continue
		}
		// The target symbol is found through the short-name index the caller
		// already built (a full by-ID index would cost a workspace scan per
		// function body); a method ID always ends `:method:Container.Name`.
		ifaceMethod, ok := goMethodSymbolByID(relation.ToID, symbolsByShortName)
		if !ok {
			continue
		}
		for _, impl := range goImports.dispatch.candidates[ifaceMethod.ID] {
			if impl.ID == from.ID || existing[impl.ID] {
				continue
			}
			existing[impl.ID] = true
			scope := "file"
			if impl.FilePath != from.FilePath {
				scope = "module"
			}
			detail := ifaceMethod.Name
			if len(relation.Evidence) > 0 && relation.Evidence[0].Detail != "" {
				detail = relation.Evidence[0].Detail
			}
			added = append(added, RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          impl.ID,
				Type:          "CALLS",
				Confidence:    minFloat(relation.Confidence, 0.7),
				Reason:        "interface method call carried to the implementing method",
				RelationScope: scope,
				Resolution:    "type_inferred",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "call_site",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    detail,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return append(relations, added...)
}

// uniqueMethodByShortName returns the sole method whose short name matches, if
// exactly one method (across the workspace) carries that name. Used as a
// last-resort receiver.method() resolver when the receiver type is unknown.
// signatureNamesQualifiedMethod reports whether signature writes
// `Container::Name` as a whole qualified name.
//
// A raw substring test is wrong in both directions. It matches too much --
// `BA::foo` contains `A::foo`, so an unrelated class's definition was accepted
// as the out-of-line body and produced a false CALLS edge -- and too little,
// because a template definition is spelled `A<T>::foo` and never contains the
// bare `A::foo` at all, leaving those calls pointed at the bodyless
// declaration. Both are the same mistake: treating a qualified name as text
// rather than as tokens.
func signatureNamesQualifiedMethod(signature, container, name string) bool {
	ownerParts := strings.Split(container, "::")
	if len(ownerParts) == 0 || ownerParts[0] == "" {
		return false
	}
	for offset := 0; ; {
		index := strings.Index(signature[offset:], ownerParts[0])
		if index < 0 {
			return false
		}
		start := offset + index
		offset = start + len(ownerParts[0])
		// The container must start a token: `BA::foo` must not match `A::foo`.
		if start > 0 && isIdentifierByte(signature[start-1]) {
			continue
		}
		// It must also start the owner qualification, not merely a suffix of
		// one: owner `a::Ledger` must not match `x::a::Ledger`. Whitespace is
		// legal around `::`, so inspect the trimmed prefix.
		if strings.HasSuffix(strings.TrimRight(signature[:start], " \t\r\n"), "::") {
			continue
		}
		rest := signature[offset:]
		matched := true
		for index, part := range append(ownerParts[1:], name) {
			rest = strings.TrimLeft(rest, " \t\r\n")
			// Every owner segment may carry template arguments in the
			// definition (`Outer<T>::Inner<U>::foo`).
			if strings.HasPrefix(rest, "<") {
				after, closed := skipBalancedAngles(rest)
				if !closed {
					matched = false
					break
				}
				rest = strings.TrimLeft(after, " \t\r\n")
			}
			if !strings.HasPrefix(rest, "::") {
				matched = false
				break
			}
			rest = strings.TrimLeft(rest[2:], " \t\r\n")
			if !strings.HasPrefix(rest, part) {
				matched = false
				break
			}
			rest = rest[len(part):]
			if index < len(ownerParts)-1 && len(rest) > 0 && isIdentifierByte(rest[0]) {
				matched = false
				break
			}
		}
		if !matched {
			continue
		}
		// The name must end a token, so `A::foobar` does not match `A::foo`.
		if rest == "" || !isIdentifierByte(rest[0]) {
			return true
		}
	}
}

// skipBalancedAngles returns the text following the template argument list that
// begins at text[0] == '<', and whether that list was closed. Angle brackets
// nest, so the list ends at the bracket that matches the opening one -- the
// SECOND `>` of `<std::vector<T>>` -- and a depth count is the only way to find
// it. `>>` is two ordinary `>` bytes here, so the C++11 spelling and the
// spaced-out `> >` both close at the same depth.
func skipBalancedAngles(text string) (string, bool) {
	depth := 0
	parens, brackets, braces := 0, 0, 0
	var quote byte
	escaped := false
	for i := 0; i < len(text); i++ {
		if quote != 0 {
			if escaped {
				escaped = false
				continue
			}
			if text[i] == '\\' {
				escaped = true
				continue
			}
			if text[i] == quote {
				quote = 0
			}
			continue
		}
		switch text[i] {
		case '\'', '"':
			quote = text[i]
		case '(':
			parens++
		case ')':
			if parens > 0 {
				parens--
			}
		case '[':
			brackets++
		case ']':
			if brackets > 0 {
				brackets--
			}
		case '{':
			braces++
		case '}':
			if braces > 0 {
				braces--
			}
		case '<':
			if parens == 0 && brackets == 0 && braces == 0 {
				depth++
			}
		case '>':
			if parens == 0 && brackets == 0 && braces == 0 {
				depth--
				if depth == 0 {
					return text[i+1:], true
				}
			}
		}
	}
	return text, false
}

// cPlusPlusOutOfLineDefinition returns the definition that a bodyless C++
// in-class method declaration stands for. A header declares
// `int Add(int) const;` inside `class Ledger` and the .cpp defines
// `int Ledger::Add(int) const { ... }`; tree-sitter-cpp gives that qualified
// definition no container, so it parses as a file-scope function and never
// reaches methodsByContainer. A typed receiver therefore resolves `l.Add(3)` to
// the DECLARATION — a symbol with no body — which hides the implementation's
// callers and makes impact on the real code report nothing.
//
// The definition is identified by naming this container explicitly: the
// candidate is a non-bodyless C++ callable of the same short name whose
// AST declarator and lexical namespace name `Container::Name`. Anything less certain is refused — two
// such definitions are overloads the name-keyed method index cannot tell apart,
// and the declaration is then the honest target.
func cPlusPlusOutOfLineDefinition(declaration SymbolRecord, candidates []SymbolRecord) (SymbolRecord, bool) {
	if !declaration.bodyless || declaration.Language != "C++" || declaration.Name == "" {
		return SymbolRecord{}, false
	}
	owners := declaration.cPlusPlusOwners
	if len(owners) == 0 {
		owners = []string{containerName(declaration.QualifiedName)}
	}
	if len(owners) == 0 || owners[0] == "" {
		return SymbolRecord{}, false
	}
	var definition SymbolRecord
	found := 0
	for _, candidate := range candidates {
		if candidate.bodyless || candidate.Language != "C++" || candidate.ID == declaration.ID {
			continue
		}
		if candidate.Name != declaration.Name {
			continue
		}
		ownerMatches := false
		for _, owner := range owners {
			if signatureNamesQualifiedMethodPattern(candidate.cPlusPlusDefinitionName, owner, declaration.Name) {
				ownerMatches = true
				break
			}
		}
		if !ownerMatches {
			continue
		}
		found++
		if found > 1 {
			return SymbolRecord{}, false
		}
		definition = candidate
	}
	return definition, found == 1
}

// signatureNamesQualifiedMethodPattern matches the private owner pattern built
// by cPlusPlusDeclarationOwners. A NUL-prefixed segment is an inline namespace
// and may be present or omitted. Matching uses memoized (segment, remainder)
// states, so deeply nested inline namespaces stay linear in the signature size
// rather than expanding into 2^N owner aliases.
func signatureNamesQualifiedMethodPattern(signature, pattern, name string) bool {
	if !strings.Contains(pattern, "\x00") {
		return signatureNamesQualifiedMethod(signature, pattern, name)
	}
	parts := strings.Split(pattern, "::")
	type state struct{ part, remaining int }
	memo := map[state]bool{}
	seen := map[state]bool{}
	var matchTail func(string, int) bool
	matchTail = func(rest string, index int) bool {
		key := state{part: index, remaining: len(rest)}
		if seen[key] {
			return memo[key]
		}
		seen[key] = true
		if index == len(parts) {
			rest = strings.TrimLeft(rest, " \t\r\n")
			memo[key] = strings.HasPrefix(rest, name) &&
				(len(rest) == len(name) || !isIdentifierByte(rest[len(name)]))
			return memo[key]
		}
		part := parts[index]
		inlineable := strings.HasPrefix(part, "\x00")
		part = strings.TrimPrefix(part, "\x00")
		if inlineable && matchTail(rest, index+1) {
			memo[key] = true
			return true
		}
		after, ok := consumeCPlusPlusOwnerSegment(rest, part)
		memo[key] = ok && matchTail(after, index+1)
		return memo[key]
	}
	for first := 0; first < len(parts); first++ {
		part := strings.TrimPrefix(parts[first], "\x00")
		// A segment can be empty: a global qualifier (`struct ::Foo`, `inline
		// namespace ::v1`) encodes as `\x00v1::::Foo` or `\x00::v1::Foo`. The empty
		// string occurs at every offset, so advancing by len(part) left offset
		// where it was and the scan spun forever on any signature it did not
		// match at the first position. Stepping at least one byte visits the same
		// first candidate as before and then every later one exactly once.
		for offset := 0; offset <= len(signature); {
			at := strings.Index(signature[offset:], part)
			if at < 0 {
				break
			}
			start := offset + at
			offset = start + max(len(part), 1)
			if start > 0 && isIdentifierByte(signature[start-1]) {
				continue
			}
			if strings.HasSuffix(strings.TrimRight(signature[:start], " \t\r\n"), "::") {
				continue
			}
			after, ok := consumeCPlusPlusOwnerSegment(signature[start:], part)
			if ok && matchTail(after, first+1) {
				return true
			}
		}
		if !strings.HasPrefix(parts[first], "\x00") {
			break
		}
	}
	return false
}

func consumeCPlusPlusOwnerSegment(text, part string) (string, bool) {
	text = strings.TrimLeft(text, " \t\r\n")
	if !strings.HasPrefix(text, part) {
		return text, false
	}
	rest := text[len(part):]
	if len(rest) > 0 && isIdentifierByte(rest[0]) {
		return text, false
	}
	rest = strings.TrimLeft(rest, " \t\r\n")
	if strings.HasPrefix(rest, "<") {
		after, closed := skipBalancedAngles(rest)
		if !closed {
			return text, false
		}
		rest = strings.TrimLeft(after, " \t\r\n")
	}
	if !strings.HasPrefix(rest, "::") {
		return text, false
	}
	return rest[2:], true
}

func uniqueMethodByShortName(candidates []SymbolRecord) (SymbolRecord, bool) {
	var methods []SymbolRecord
	for _, c := range candidates {
		if c.Kind == "method" {
			methods = append(methods, c)
		}
	}
	if len(methods) == 1 {
		return methods[0], true
	}
	return SymbolRecord{}, false
}

func uniqueCallableByShortName(candidates []SymbolRecord, language string) (SymbolRecord, bool) {
	var callables []SymbolRecord
	for _, c := range candidates {
		if language != "" && c.Language != language {
			continue
		}
		if c.Kind == "function" || c.Kind == "method" {
			callables = append(callables, c)
		}
	}
	if len(callables) == 1 {
		return callables[0], true
	}
	return SymbolRecord{}, false
}

func receiverQualifiedOverloadByArgReturnType(from SymbolRecord, call receiverCall, candidates []SymbolRecord, returnTypesBySymbolNameAndFile map[string]map[string][]string) (SymbolRecord, bool) {
	if len(candidates) < 2 || strings.TrimSpace(call.Args) == "" {
		return SymbolRecord{}, false
	}
	argTypes := receiverCallArgumentReturnTypes(call.Args, from.FilePath, returnTypesBySymbolNameAndFile)
	if len(argTypes) == 0 {
		return SymbolRecord{}, false
	}
	var matches []SymbolRecord
	for _, candidate := range candidates {
		params := symbolTypeReferences(candidate)["PARAM_TYPE"]
		if typeListIntersects(params, argTypes) {
			matches = append(matches, candidate)
		}
	}
	if len(matches) == 1 {
		return matches[0], true
	}
	return SymbolRecord{}, false
}

var receiverCallArgumentReturnTypesRe = regexp.MustCompile(`^([A-Za-z_][A-Za-z0-9_]*)\s*\(`)

func receiverCallArgumentReturnTypes(args, filePath string, returnTypesBySymbolNameAndFile map[string]map[string][]string) []string {
	seen := map[string]bool{}
	var out []string
	for _, arg := range splitTopLevelStaticComma(args) {
		arg = strings.TrimSpace(arg)
		m := receiverCallArgumentReturnTypesRe.FindStringSubmatch(arg)
		if len(m) != 2 {
			continue
		}
		for _, typeName := range returnTypesBySymbolNameAndFile[m[1]][filePath] {
			if typeName == "" || seen[typeName] {
				continue
			}
			seen[typeName] = true
			out = append(out, typeName)
		}
	}
	return out
}

func typeListIntersects(left, right []string) bool {
	set := map[string]bool{}
	for _, value := range left {
		set[value] = true
	}
	for _, value := range right {
		if set[value] {
			return true
		}
	}
	return false
}

func receiverDeepChainSuffixes(chained []typedMethodDeepChainCall, returned []returnedMethodDeepChainCall) map[string]bool {
	suffixes := map[string]bool{}
	add := func(methods []string) {
		if len(methods) < 2 {
			return
		}
		receiver := methods[len(methods)-2]
		method := methods[len(methods)-1]
		if receiver != "" && method != "" {
			suffixes[receiver+"."+method] = true
		}
	}
	for _, call := range chained {
		add(call.Methods)
	}
	for _, call := range returned {
		add(call.Methods)
	}
	return suffixes
}

func methodReturnChainTypes(from SymbolRecord, typeName string, methodNames []string, methodsByContainer map[string]map[string]SymbolRecord, symbolsByShortName map[string][]SymbolRecord, returnTypesBySymbolNameAndFile map[string]map[string][]string) []string {
	if typeName == "" {
		return nil
	}
	types := []string{typeName}
	for _, methodName := range methodNames {
		if methodName == "" || len(types) == 0 {
			return nil
		}
		var next []string
		seen := map[string]bool{}
		for _, currentType := range types {
			for _, returnedType := range methodReturnTypes(from, currentType, methodName, methodsByContainer, symbolsByShortName, returnTypesBySymbolNameAndFile) {
				if returnedType == "" || seen[returnedType] {
					continue
				}
				seen[returnedType] = true
				next = append(next, returnedType)
			}
		}
		types = next
	}
	return types
}

func methodReturnTypes(from SymbolRecord, typeName, methodName string, methodsByContainer map[string]map[string]SymbolRecord, symbolsByShortName map[string][]SymbolRecord, returnTypesBySymbolNameAndFile map[string]map[string][]string) []string {
	typeSymbol, ok := firstTypeLikeNamed(sharedTypeCandidates(from, symbolsByShortName[typeName]), typeName)
	if !ok {
		return nil
	}
	method, ok := methodsByContainer[typeSymbol.ID][methodName]
	if !ok {
		return nil
	}
	return returnTypesBySymbolNameAndFile[method.Name][method.FilePath]
}

func importedExternalCallRelationsForName(from SymbolRecord, name string, modules []string) []RelationRecord {
	if typeLikeKind(from.Kind) || len(modules) == 0 {
		return nil
	}
	var relations []RelationRecord
	seen := map[string]bool{}
	for _, module := range modules {
		target := importedExternalSymbolName(module, name)
		if target == "" || seen[target] {
			continue
		}
		seen[target] = true
		relations = append(relations, importedExternalCallRelation(from, target, name))
	}
	return relations
}

func importedExternalCallRelation(from SymbolRecord, target, detail string) RelationRecord {
	return RelationRecord{
		RecordType:    "relation",
		FromID:        from.ID,
		ToID:          externalID("symbol", target),
		Type:          "CALLS",
		Confidence:    0.78,
		Reason:        "call expression resolved to imported external symbol",
		RelationScope: "external",
		Resolution:    "import_external",
		TargetKind:    "external",
		Evidence: []Evidence{{
			Kind:      "imported_call_site",
			FilePath:  from.FilePath,
			StartLine: from.StartLine,
			EndLine:   from.EndLine,
			Detail:    detail,
		}},
		WarningCodes: []string{},
	}
}

func importedExternalSymbolName(module, member string) string {
	// Only authored specifiers name external symbols. Skip internal tags.
	if module == missingTSPathAlias || strings.HasPrefix(module, resolvedImportPathPrefix) {
		return ""
	}
	module = strings.Trim(strings.TrimSpace(module), `"'`)
	member = strings.TrimSpace(member)
	if module == "" || member == "" || strings.HasPrefix(module, ".") {
		return ""
	}
	module = strings.TrimSuffix(module, "/")
	return module + "." + member
}

// resourceDependsOnRelations builds the Terraform/HCL resource graph: a
// resource or module block that references another block (e.g. aws_vpc.main.id,
// module.network.id) emits RESOURCE_DEPENDS_ON to that block. Block symbols are
// indexed by their referenceable name (the form used inside expressions).
// resourceDependsOnRelations and its per-format producers below all take stop,
// checked at the top of each producer's outer per-path (or, for the O(resources²)
// selector matchers, per-source) loop. Each producer materializes a complete
// slice with no interruption otherwise, so on a large full-profile snapshot a
// deadline expiring mid-producer used to go unnoticed until the NEXT producer's
// entry, charging the whole remainder of whichever one was running to the
// overshoot.
func resourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var relations []RelationRecord
	relations = append(relations, hclResourceDependsOnRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, dockerfileResourceDependsOnRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, kubernetesResourceDependsOnRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, kubernetesNamedResourceReferenceRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, kubernetesSelectorResourceRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, kubernetesSelectorExpressionResourceRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, kustomizeResourceDependsOnRelations(recordsByFile, readContent, stop)...)
	if stopped(stop) {
		return relations
	}
	relations = append(relations, composeResourceDependsOnRelations(recordsByFile, readContent, stop)...)
	return relations
}

func hclResourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	index := map[string]SymbolRecord{}
	for _, symbols := range recordsByFile {
		for _, symbol := range symbols {
			if symbol.Language == "HCL" && symbol.Kind == "block" {
				index[hclReferenceableName(symbol.QualifiedName)] = symbol
			}
		}
	}
	if len(index) == 0 {
		return nil
	}

	paths := make([]string, 0, len(recordsByFile))
	for path := range recordsByFile {
		paths = append(paths, path)
	}
	sort.Strings(paths)

	var relations []RelationRecord
	for _, path := range paths {
		if stopped(stop) {
			return relations
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		lines := strings.Split(content, "\n")
		for _, symbol := range recordsByFile[path] {
			if symbol.Language != "HCL" || symbol.Kind != "block" {
				continue
			}
			body := symbolBlockFromLines(lines, symbol)
			emitted := map[string]bool{}
			for _, ref := range hclReferences(body) {
				target, ok := lookupHCLReference(index, ref)
				if !ok || target.ID == symbol.ID || emitted[target.ID] {
					continue
				}
				emitted[target.ID] = true
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        symbol.ID,
					ToID:          target.ID,
					Type:          "RESOURCE_DEPENDS_ON",
					Confidence:    0.85,
					Reason:        "block references another block",
					RelationScope: "module",
					Resolution:    "exact",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      "hcl_reference",
						FilePath:  symbol.FilePath,
						StartLine: symbol.StartLine,
						EndLine:   symbol.EndLine,
						Detail:    ref,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	return relations
}

func dockerfileResourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var relations []RelationRecord
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return relations
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		stages := map[string]SymbolRecord{}
		for _, symbol := range recordsByFile[path] {
			if symbol.Language == "Dockerfile" && symbol.Kind == "stage" {
				stages[strings.ToLower(symbol.Name)] = symbol
				stages[strings.ToLower(symbol.QualifiedName)] = symbol
			}
		}
		if len(stages) == 0 {
			continue
		}
		lines := strings.Split(content, "\n")
		for _, symbol := range recordsByFile[path] {
			if symbol.Language != "Dockerfile" || symbol.Kind != "stage" {
				continue
			}
			body := symbolBlockFromLines(lines, symbol)
			for _, sourceStage := range dockerCopyFromStages(body) {
				target, ok := stages[strings.ToLower(sourceStage)]
				if !ok || target.ID == symbol.ID {
					continue
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        symbol.ID,
					ToID:          target.ID,
					Type:          "RESOURCE_DEPENDS_ON",
					Confidence:    0.9,
					Reason:        "Dockerfile stage copies artifacts from another stage",
					RelationScope: "file",
					Resolution:    "exact",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      "dockerfile_copy_from",
						FilePath:  symbol.FilePath,
						StartLine: symbol.StartLine,
						EndLine:   symbol.EndLine,
						Detail:    sourceStage,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	return relations
}

var dockerCopyFromStagesRe = regexp.MustCompile(`(?im)^\s*COPY\s+(?:--[^\s=]+(?:=\S+)?\s+)*--from=([A-Za-z0-9_.-]+)\b`)

func dockerCopyFromStages(content string) []string {
	matches := dockerCopyFromStagesRe.FindAllStringSubmatch(content, -1)
	out := make([]string, 0, len(matches))
	seen := map[string]bool{}
	for _, match := range matches {
		if len(match) < 2 {
			continue
		}
		name := match[1]
		key := strings.ToLower(name)
		if !seen[key] {
			seen[key] = true
			out = append(out, name)
		}
	}
	return out
}

func kubernetesResourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var relations []RelationRecord
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return relations
		}
		content, ok := readContent(path)
		if !ok || !(isKubernetesPath(path) || looksLikeKubernetesManifest(content)) {
			continue
		}
		source, ok := firstSymbol(recordsByFile[path], "YAML", "spec", "template", "metadata")
		if !ok {
			continue
		}
		for _, dep := range kubernetesResourceReferences(content) {
			targetName := dep.ExternalName
			if targetName == "" {
				targetName = dep.Name
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        source.ID,
				ToID:          externalID("config", "kubernetes/"+dep.Kind+"/"+targetName),
				Type:          "RESOURCE_DEPENDS_ON",
				Confidence:    dep.Confidence,
				Reason:        "Kubernetes manifest references another resource",
				RelationScope: "external",
				Resolution:    "pattern",
				TargetKind:    "config",
				Evidence: []Evidence{{
					Kind:      dep.EvidenceKind,
					FilePath:  source.FilePath,
					StartLine: source.StartLine,
					EndLine:   source.EndLine,
					Detail:    dep.Kind + "/" + targetName,
				}},
				WarningCodes: []string{"WEAK_PATTERN"},
			})
		}
	}
	return relations
}

type resourceReference struct {
	Kind         string
	Name         string
	ExternalName string
	EvidenceKind string
	Confidence   float64
}

var (
	kubernetesResourceReferencesRe   = regexp.MustCompile(`(?is)\bconfigMapRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe2  = regexp.MustCompile(`(?is)\bconfigMapKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe3  = regexp.MustCompile(`(?im)^\s*(?:-\s*)?configMap:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe4  = regexp.MustCompile(`(?is)\bsecretRef:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe5  = regexp.MustCompile(`(?is)\bsecretKeyRef:[ \t]*\n(?:[ \t]+[A-Za-z0-9_-]+:[^\n]*\n)*[ \t]+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe6  = regexp.MustCompile(`(?im)^\s*(?:-\s*)?secret:\s*\n\s+name:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe7  = regexp.MustCompile(`(?im)^\s*secretName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe8  = regexp.MustCompile(`(?is)\bimagePullSecrets:\s*\n(?:\s+-\s*)?name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe9  = regexp.MustCompile(`(?im)^\s*serviceAccountName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe10 = regexp.MustCompile(`(?im)^\s*claimName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe11 = regexp.MustCompile(`(?im)^\s*storageClassName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe12 = regexp.MustCompile(`(?im)^\s*volumeName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe13 = regexp.MustCompile(`(?im)^\s*persistentVolumeClaimName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe14 = regexp.MustCompile(`(?im)^\s*ingressClassName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe15 = regexp.MustCompile(`(?im)^\s*runtimeClassName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe16 = regexp.MustCompile(`(?im)^\s*priorityClassName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesResourceReferencesRe17 = regexp.MustCompile(`(?is)\bsubjects:\s*\n(?:\s+-\s*)?kind:\s*ServiceAccount\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe18 = regexp.MustCompile(`(?is)\bservice:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)`)
	kubernetesResourceReferencesRe19 = regexp.MustCompile(`(?im)^\s*serviceName:\s*([A-Za-z0-9_.-]+)\s*$`)
)

func kubernetesResourceReferences(content string) []resourceReference {
	var refs []resourceReference
	metadata := yamlMapAtPath(content, "metadata")
	resourceNamespace := strings.TrimSpace(metadata["namespace"])
	add := func(kind, name, evidence string, confidence float64) {
		name = strings.Trim(strings.TrimSpace(name), `"'`)
		if name == "" {
			return
		}
		refs = append(refs, resourceReference{Kind: strings.ToLower(kind), Name: name, EvidenceKind: evidence, Confidence: confidence})
		if resourceNamespace != "" && kubernetesNamespacedReferenceKind(kind) {
			refs = append(refs, resourceReference{Kind: strings.ToLower(kind), Name: name, ExternalName: resourceNamespace + "/" + name, EvidenceKind: evidence, Confidence: confidence})
		}
	}
	if len(metadata) > 0 {
		if namespace := metadata["namespace"]; namespace != "" {
			add("namespace", namespace, "kubernetes_metadata_namespace", 0.84)
		}
	}
	for _, match := range kubernetesResourceReferencesRe.FindAllStringSubmatch(content, -1) {
		add("configmap", match[1], "kubernetes_configmap_ref", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe2.FindAllStringSubmatch(content, -1) {
		add("configmap", match[1], "kubernetes_configmap_key_ref", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe3.FindAllStringSubmatch(content, -1) {
		add("configmap", match[1], "kubernetes_configmap_volume", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe4.FindAllStringSubmatch(content, -1) {
		add("secret", match[1], "kubernetes_secret_ref", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe5.FindAllStringSubmatch(content, -1) {
		add("secret", match[1], "kubernetes_secret_key_ref", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe6.FindAllStringSubmatch(content, -1) {
		add("secret", match[1], "kubernetes_secret_volume", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe7.FindAllStringSubmatch(content, -1) {
		add("secret", match[1], "kubernetes_secret_name", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe8.FindAllStringSubmatch(content, -1) {
		add("secret", match[1], "kubernetes_image_pull_secret", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe9.FindAllStringSubmatch(content, -1) {
		add("serviceaccount", match[1], "kubernetes_service_account", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe10.FindAllStringSubmatch(content, -1) {
		add("persistentvolumeclaim", match[1], "kubernetes_pvc_claim", 0.78)
	}
	for _, match := range kubernetesResourceReferencesRe11.FindAllStringSubmatch(content, -1) {
		add("storageclass", match[1], "kubernetes_storage_class", 0.78)
	}
	for _, match := range kubernetesResourceReferencesRe12.FindAllStringSubmatch(content, -1) {
		add("persistentvolume", match[1], "kubernetes_persistent_volume", 0.78)
	}
	if kubernetesManifestHasAnyKind(content, "PersistentVolumeClaim") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "dataSource", "kubernetes_pvc_data_source_ref", 0.82, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "dataSourceRef", "kubernetes_pvc_data_source_ref", 0.82, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "VolumeSnapshot") {
		for _, match := range kubernetesResourceReferencesRe13.FindAllStringSubmatch(content, -1) {
			add("persistentvolumeclaim", match[1], "kubernetes_volume_snapshot_pvc_ref", 0.82)
		}
	}
	if kubernetesManifestHasAnyKind(content, "VolumeSnapshotContent") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "volumeSnapshotRef", "kubernetes_volume_snapshot_content_ref", 0.82, kubernetesDefaultReferenceKind("volumesnapshot")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, match := range kubernetesResourceReferencesRe14.FindAllStringSubmatch(content, -1) {
		add("ingressclass", match[1], "kubernetes_ingress_class", 0.8)
	}
	for _, match := range kubernetesResourceReferencesRe15.FindAllStringSubmatch(content, -1) {
		add("runtimeclass", match[1], "kubernetes_runtime_class", 0.78)
	}
	for _, match := range kubernetesResourceReferencesRe16.FindAllStringSubmatch(content, -1) {
		add("priorityclass", match[1], "kubernetes_priority_class", 0.78)
	}
	for _, ref := range kubernetesKindNameBlockReferences(content, "roleRef", "kubernetes_rbac_role_ref", 0.82) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesKindNameBlockReferences(content, "scaleTargetRef", "kubernetes_hpa_scale_target", 0.84) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	if kubernetesManifestHasAnyKind(content, "VerticalPodAutoscaler") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "targetRef", "kubernetes_vpa_target_ref", 0.84, kubernetesDefaultReferenceKind("deployment")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, ref := range kubernetesScaledObjectScaleTargetReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	if kubernetesManifestHasAnyKind(content, "ScaledObject", "ScaledJob") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "authenticationRef", "kubernetes_keda_authentication_ref", 0.84, kubernetesDefaultReferenceKind("triggerauthentication")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "Certificate", "CertificateRequest") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "issuerRef", "kubernetes_cert_manager_issuer_ref", 0.84, kubernetesDefaultReferenceKind("issuer")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, ref := range kubernetesCertManagerIssuerSecretReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	if kubernetesManifestHasAnyKind(content, "ExternalSecret", "ClusterExternalSecret", "PushSecret") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "secretStoreRef", "kubernetes_external_secret_store_ref", 0.84, kubernetesDefaultReferenceKind("secretstore")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "ExternalSecret", "ClusterExternalSecret") {
		for _, ref := range kubernetesExternalSecretTargetReferences(content) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "SealedSecret") {
		for _, ref := range kubernetesSealedSecretTargetReferences(content) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "Workflow", "CronWorkflow", "WorkflowTemplate") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "workflowTemplateRef", "kubernetes_argo_workflow_template_ref", 0.84, kubernetesWorkflowTemplateReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "templateRef", "kubernetes_argo_template_ref", 0.8, kubernetesWorkflowTemplateReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, ref := range kubernetesRolloutsAnalysisTemplateReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesArgoEventsReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesArgoCDApplicationProjectReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	if kubernetesManifestHasAnyKind(content, "PipelineRun", "TaskRun", "Pipeline") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "pipelineRef", "kubernetes_tekton_pipeline_ref", 0.84, kubernetesDefaultReferenceKind("pipeline")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "taskRef", "kubernetes_tekton_task_ref", 0.82, kubernetesDefaultReferenceKind("task")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "ServiceBinding") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "service", "kubernetes_service_binding_service_ref", 0.84, kubernetesDefaultReferenceKind("service")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "workload", "kubernetes_service_binding_workload_ref", 0.84, kubernetesDefaultReferenceKind("deployment")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "Trigger") {
		for _, ref := range kubernetesKnativeTriggerBrokerReferences(content) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "ref", "kubernetes_knative_subscriber_ref", 0.82, kubernetesDefaultReferenceKind("service")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "Subscription") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "channel", "kubernetes_knative_subscription_channel_ref", 0.84, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "subscriber", "kubernetes_knative_subscription_subscriber_ref", 0.82, kubernetesDefaultReferenceKind("service")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "reply", "kubernetes_knative_subscription_reply_ref", 0.82, kubernetesDefaultReferenceKind("service")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, ref := range kubernetesKnativeServingTrafficReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesPrometheusMonitorSecretReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesReloaderAnnotationReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	if kubernetesManifestHasAnyKind(content, "HelmRelease", "HelmChart", "Kustomization", "ImageRepository", "ImagePolicy", "ImageUpdateAutomation") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "sourceRef", "kubernetes_flux_source_ref", 0.84, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "HelmRelease") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "chartRef", "kubernetes_flux_chart_ref", 0.84, kubernetesDefaultReferenceKind("helmchart")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesFluxHelmReleaseValuesFromReferences(content) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kind := kubernetesFluxDependsOnKind(content); kind != "" {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "dependsOn", "kubernetes_flux_depends_on", 0.82, kubernetesDefaultReferenceKind(kind)) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasAnyKind(content, "Gateway") {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "certificateRefs", "kubernetes_gateway_certificate_ref", 0.84, kubernetesGatewayCertificateReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	if kubernetesManifestHasCrossplaneReferences(content) {
		for _, ref := range kubernetesNamedRefBlockReferences(content, "providerConfigRef", "kubernetes_crossplane_provider_config_ref", 0.84, kubernetesDefaultReferenceKind("providerconfig")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "compositionRef", "kubernetes_crossplane_composition_ref", 0.84, kubernetesDefaultReferenceKind("composition")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "compositionRevisionRef", "kubernetes_crossplane_composition_revision_ref", 0.82, kubernetesDefaultReferenceKind("compositionrevision")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "resourceRef", "kubernetes_crossplane_resource_ref", 0.82, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "resourceRefs", "kubernetes_crossplane_resource_ref", 0.82, kubernetesExplicitReferenceKind) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
		for _, ref := range kubernetesNamedRefBlockReferences(content, "writeConnectionSecretToRef", "kubernetes_crossplane_connection_secret_ref", 0.82, kubernetesDefaultReferenceKind("secret")) {
			add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
		}
	}
	for _, ref := range kubernetesKindNameBlockReferences(content, "ownerReferences", "kubernetes_owner_reference", 0.78) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, match := range kubernetesResourceReferencesRe17.FindAllStringSubmatch(content, -1) {
		add("serviceaccount", match[1], "kubernetes_rbac_subject", 0.82)
	}
	for _, match := range kubernetesResourceReferencesRe18.FindAllStringSubmatch(content, -1) {
		add("service", match[1], "kubernetes_ingress_service", 0.82)
	}
	for _, match := range kubernetesResourceReferencesRe19.FindAllStringSubmatch(content, -1) {
		add("service", match[1], "kubernetes_ingress_service_name", 0.8)
	}
	for _, ref := range kubernetesGatewayBackendReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesGatewayParentReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesGatewayPolicyTargetReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	for _, ref := range kubernetesIstioServiceMeshReferences(content) {
		add(ref.Kind, ref.Name, ref.EvidenceKind, ref.Confidence)
	}
	return dedupeResourceReferences(refs)
}

func kubernetesKindNameBlockReferences(content, blockKey, evidence string, confidence float64) []resourceReference {
	re := regexp.MustCompile(`(?is)\b` + regexp.QuoteMeta(blockKey) + `:\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+(?:-\s*)?kind:\s*([A-Za-z][A-Za-z0-9_.-]+)\s*\n(?:\s+(?:-\s*)?[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+name:\s*([A-Za-z0-9_.-]+)`)
	var refs []resourceReference
	for _, match := range re.FindAllStringSubmatch(content, -1) {
		if len(match) == 3 {
			refs = append(refs, resourceReference{Kind: strings.ToLower(match[1]), Name: match[2], EvidenceKind: evidence, Confidence: confidence})
		}
	}
	return refs
}

func kubernetesNamespacedReferenceKind(kind string) bool {
	switch strings.ToLower(strings.TrimSpace(kind)) {
	case "", "namespace", "node", "persistentvolume", "storageclass", "runtimeclass", "priorityclass",
		"clusterissuer", "clustersecretstore", "clustertriggerauthentication", "clusterworkflowtemplate",
		"clusteranalysistemplate", "providerconfig", "composition":
		return false
	default:
		return true
	}
}

func kubernetesNamedRefBlockReferences(content, blockKey, evidence string, confidence float64, kindFor func(map[string]string) string) []resourceReference {
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != blockKey {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		fields := map[string]string{}
		flush := func() {
			name := strings.Trim(strings.TrimSpace(fields["name"]), `"'`)
			if name == "" {
				fields = map[string]string{}
				return
			}
			kind := strings.Trim(strings.TrimSpace(kindFor(fields)), `"'`)
			if kind == "" {
				fields = map[string]string{}
				return
			}
			refs = append(refs, resourceReference{
				Kind:         strings.ToLower(kind),
				Name:         name,
				EvidenceKind: evidence,
				Confidence:   confidence,
			})
			fields = map[string]string{}
		}
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			trimmed := strings.TrimSpace(line)
			if strings.HasPrefix(trimmed, "- ") {
				flush()
				trimmed = strings.TrimSpace(strings.TrimPrefix(trimmed, "- "))
			}
			childKey, ok := yamlLineKey(trimmed)
			if !ok {
				continue
			}
			fields[childKey] = yamlLineValue(trimmed)
		}
		flush()
	}
	return refs
}

func kubernetesDefaultReferenceKind(defaultKind string) func(map[string]string) string {
	return func(fields map[string]string) string {
		if kind := fields["kind"]; kind != "" {
			return kind
		}
		return defaultKind
	}
}

func kubernetesExplicitReferenceKind(fields map[string]string) string {
	return fields["kind"]
}

func kubernetesFluxHelmReleaseValuesFromReferences(content string) []resourceReference {
	var refs []resourceReference
	for _, ref := range kubernetesNamedRefBlockReferences(content, "valuesFrom", "kubernetes_flux_values_from", 0.82, kubernetesExplicitReferenceKind) {
		switch strings.ToLower(ref.Kind) {
		case "configmap", "secret":
			refs = append(refs, ref)
		}
	}
	return refs
}

func kubernetesExternalSecretTargetReferences(content string) []resourceReference {
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != "target" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			childKey, ok := yamlLineKey(line)
			if !ok || childKey != "name" {
				continue
			}
			name := strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
			if name == "" {
				continue
			}
			refs = append(refs, resourceReference{
				Kind:         "secret",
				Name:         name,
				EvidenceKind: "kubernetes_external_secret_target",
				Confidence:   0.82,
			})
			break
		}
	}
	return refs
}

func kubernetesCertManagerIssuerSecretReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `cert-manager\.io/`) || !kubernetesManifestHasAnyKind(content, "Issuer", "ClusterIssuer") {
		return nil
	}
	var refs []resourceReference
	for _, blockKey := range []string{
		"privateKeySecretRef",
		"apiTokenSecretRef",
		"apiKeySecretRef",
		"secretAccessKeySecretRef",
		"clientSecretSecretRef",
		"serviceAccountSecretRef",
	} {
		refs = append(refs, kubernetesNamedRefBlockReferences(content, blockKey, "kubernetes_cert_manager_issuer_secret_ref", 0.82, kubernetesDefaultReferenceKind("secret"))...)
	}
	return dedupeResourceReferences(refs)
}

func kubernetesSealedSecretTargetReferences(content string) []resourceReference {
	name := strings.Trim(strings.TrimSpace(yamlMapAtPath(content, "spec", "template", "metadata")["name"]), `"'`)
	evidence := "kubernetes_sealed_secret_template"
	if name == "" {
		name = strings.Trim(strings.TrimSpace(yamlMapAtPath(content, "metadata")["name"]), `"'`)
		evidence = "kubernetes_sealed_secret_name"
	}
	if name == "" {
		return nil
	}
	return []resourceReference{{
		Kind:         "secret",
		Name:         name,
		EvidenceKind: evidence,
		Confidence:   0.84,
	}}
}

var kubernetesKnativeTriggerBrokerReferencesRe = regexp.MustCompile(`(?im)^\s*broker:\s*([A-Za-z0-9_.-]+)\s*$`)

func kubernetesKnativeTriggerBrokerReferences(content string) []resourceReference {
	var refs []resourceReference
	for _, match := range kubernetesKnativeTriggerBrokerReferencesRe.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			refs = append(refs, resourceReference{
				Kind:         "broker",
				Name:         match[1],
				EvidenceKind: "kubernetes_knative_broker_ref",
				Confidence:   0.82,
			})
		}
	}
	return refs
}

var (
	kubernetesKnativeServingTrafficReferencesRe  = regexp.MustCompile(`(?im)^\s*(?:-\s*)?revisionName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesKnativeServingTrafficReferencesRe2 = regexp.MustCompile(`(?im)^\s*(?:-\s*)?configurationName:\s*([A-Za-z0-9_.-]+)\s*$`)
)

func kubernetesKnativeServingTrafficReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `serving\.knative\.dev/`) || !kubernetesManifestHasAnyKind(content, "Service", "Route") {
		return nil
	}
	var refs []resourceReference
	for _, match := range kubernetesKnativeServingTrafficReferencesRe.FindAllStringSubmatch(content, -1) {
		refs = append(refs, resourceReference{
			Kind:         "revision",
			Name:         match[1],
			EvidenceKind: "kubernetes_knative_traffic_revision_ref",
			Confidence:   0.82,
		})
	}
	for _, match := range kubernetesKnativeServingTrafficReferencesRe2.FindAllStringSubmatch(content, -1) {
		refs = append(refs, resourceReference{
			Kind:         "configuration",
			Name:         match[1],
			EvidenceKind: "kubernetes_knative_traffic_configuration_ref",
			Confidence:   0.82,
		})
	}
	return refs
}

func kubernetesPrometheusMonitorSecretReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `monitoring\.coreos\.com/`) || !kubernetesManifestHasAnyKind(content, "ServiceMonitor", "PodMonitor", "Probe", "ScrapeConfig") {
		return nil
	}
	var refs []resourceReference
	for _, blockKey := range []string{"bearerTokenSecret", "keySecret", "username", "password", "clientSecret", "credentials"} {
		refs = append(refs, kubernetesNamedRefBlockReferences(content, blockKey, "kubernetes_prometheus_monitor_secret_ref", 0.82, kubernetesDefaultReferenceKind("secret"))...)
	}
	return refs
}

func kubernetesReloaderAnnotationReferences(content string) []resourceReference {
	var refs []resourceReference
	for _, path := range [][]string{
		{"metadata", "annotations"},
		{"spec", "template", "metadata", "annotations"},
		{"spec", "jobTemplate", "spec", "template", "metadata", "annotations"},
	} {
		for key, value := range yamlMapAtPath(content, path...) {
			kind := ""
			evidence := ""
			switch key {
			case "configmap.reloader.stakater.com/reload":
				kind = "configmap"
				evidence = "kubernetes_reloader_configmap_ref"
			case "secret.reloader.stakater.com/reload":
				kind = "secret"
				evidence = "kubernetes_reloader_secret_ref"
			default:
				continue
			}
			for _, name := range splitKubernetesNamedList(value) {
				refs = append(refs, resourceReference{
					Kind:         kind,
					Name:         name,
					EvidenceKind: evidence,
					Confidence:   0.82,
				})
			}
		}
	}
	return dedupeResourceReferences(refs)
}

func splitKubernetesNamedList(value string) []string {
	seen := map[string]bool{}
	var out []string
	for _, part := range strings.FieldsFunc(value, func(r rune) bool {
		return r == ',' || r == ';' || r == '\n'
	}) {
		name := strings.Trim(strings.TrimSpace(part), `"'`)
		if name == "" || seen[name] {
			continue
		}
		seen[name] = true
		out = append(out, name)
	}
	sort.Strings(out)
	return out
}

func kubernetesManifestAPIMatches(content, pattern string) bool {
	return regexp.MustCompile(`(?im)^\s*apiVersion:\s*` + pattern).MatchString(content)
}

func kubernetesFluxDependsOnKind(content string) string {
	switch {
	case kubernetesManifestHasAnyKind(content, "HelmRelease"):
		return "helmrelease"
	case kubernetesManifestHasAnyKind(content, "Kustomization"):
		return "kustomization"
	default:
		return ""
	}
}

func kubernetesManifestHasCrossplaneReferences(content string) bool {
	return strings.Contains(content, "providerConfigRef:") ||
		strings.Contains(content, "compositionRef:") ||
		strings.Contains(content, "compositionRevisionRef:") ||
		strings.Contains(content, "resourceRef:") ||
		strings.Contains(content, "resourceRefs:") ||
		strings.Contains(content, "writeConnectionSecretToRef:")
}

func kubernetesWorkflowTemplateReferenceKind(fields map[string]string) string {
	if kind := fields["kind"]; kind != "" {
		return kind
	}
	if strings.EqualFold(fields["clusterScope"], "true") {
		return "clusterworkflowtemplate"
	}
	return "workflowtemplate"
}

func kubernetesGatewayCertificateReferenceKind(fields map[string]string) string {
	kind := strings.Trim(strings.TrimSpace(fields["kind"]), `"'`)
	if kind == "" || strings.EqualFold(kind, "Secret") {
		return "secret"
	}
	return ""
}

func kubernetesRolloutsAnalysisTemplateReferences(content string) []resourceReference {
	if !kubernetesManifestHasAnyKind(content, "Rollout", "AnalysisRun", "Experiment") {
		return nil
	}
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != "templates" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		fields := map[string]string{}
		flush := func() {
			name := strings.Trim(strings.TrimSpace(fields["templateName"]), `"'`)
			if name == "" {
				fields = map[string]string{}
				return
			}
			kind := "analysistemplate"
			if strings.EqualFold(strings.Trim(strings.TrimSpace(fields["clusterScope"]), `"'`), "true") {
				kind = "clusteranalysistemplate"
			}
			refs = append(refs, resourceReference{
				Kind:         kind,
				Name:         name,
				EvidenceKind: "kubernetes_argo_rollouts_analysis_template_ref",
				Confidence:   0.84,
			})
			fields = map[string]string{}
		}
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			trimmed := strings.TrimSpace(line)
			if strings.HasPrefix(trimmed, "- ") {
				flush()
				trimmed = strings.TrimSpace(strings.TrimPrefix(trimmed, "- "))
			}
			childKey, ok := yamlLineKey(trimmed)
			if !ok {
				continue
			}
			fields[childKey] = yamlLineValue(trimmed)
		}
		flush()
	}
	return refs
}

var (
	kubernetesArgoEventsReferencesRe  = regexp.MustCompile(`(?im)^\s*eventSourceName:\s*([A-Za-z0-9_.-]+)\s*$`)
	kubernetesArgoEventsReferencesRe2 = regexp.MustCompile(`(?im)^\s*eventBusName:\s*([A-Za-z0-9_.-]+)\s*$`)
)

func kubernetesArgoEventsReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `argoproj\.io/`) || !kubernetesManifestHasAnyKind(content, "Sensor", "EventSource") {
		return nil
	}
	var refs []resourceReference
	if kubernetesManifestHasAnyKind(content, "Sensor") {
		for _, match := range kubernetesArgoEventsReferencesRe.FindAllStringSubmatch(content, -1) {
			if len(match) == 2 && match[1] != "" {
				refs = append(refs, resourceReference{
					Kind:         "eventsource",
					Name:         match[1],
					EvidenceKind: "kubernetes_argo_events_event_source_ref",
					Confidence:   0.84,
				})
			}
		}
	}
	for _, match := range kubernetesArgoEventsReferencesRe2.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 && match[1] != "" {
			refs = append(refs, resourceReference{
				Kind:         "eventbus",
				Name:         match[1],
				EvidenceKind: "kubernetes_argo_events_event_bus_ref",
				Confidence:   0.82,
			})
		}
	}
	return refs
}

var kubernetesArgoCDApplicationProjectReferencesRe = regexp.MustCompile(`(?im)^\s*project:\s*([A-Za-z0-9_.-]+)\s*$`)

func kubernetesArgoCDApplicationProjectReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `argoproj\.io/`) || !kubernetesManifestHasAnyKind(content, "Application", "ApplicationSet") {
		return nil
	}
	var refs []resourceReference
	for _, match := range kubernetesArgoCDApplicationProjectReferencesRe.FindAllStringSubmatch(content, -1) {
		if len(match) != 2 || match[1] == "" {
			continue
		}
		refs = append(refs, resourceReference{
			Kind:         "appproject",
			Name:         match[1],
			EvidenceKind: "kubernetes_argocd_project_ref",
			Confidence:   0.82,
		})
	}
	return refs
}

func kubernetesManifestHasAnyKind(content string, kinds ...string) bool {
	for _, kind := range kinds {
		re := regexp.MustCompile(`(?im)^\s*kind:\s*` + regexp.QuoteMeta(kind) + `\s*$`)
		if re.MatchString(content) {
			return true
		}
	}
	return false
}

var kubernetesScaledObjectScaleTargetReferencesRe = regexp.MustCompile(`(?im)^\s*kind:\s*ScaledObject\s*$`)

func kubernetesScaledObjectScaleTargetReferences(content string) []resourceReference {
	if !kubernetesScaledObjectScaleTargetReferencesRe.MatchString(content) {
		return nil
	}
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != "scaleTargetRef" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		var name, kind string
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			childKey, ok := yamlLineKey(line)
			if !ok {
				continue
			}
			switch childKey {
			case "name":
				name = yamlLineValue(line)
			case "kind":
				kind = yamlLineValue(line)
			}
		}
		name = strings.Trim(strings.TrimSpace(name), `"'`)
		kind = strings.Trim(strings.TrimSpace(kind), `"'`)
		if name == "" || kind != "" {
			continue
		}
		refs = append(refs, resourceReference{
			Kind:         "deployment",
			Name:         name,
			EvidenceKind: "kubernetes_keda_scale_target",
			Confidence:   0.8,
		})
	}
	return refs
}

func kubernetesGatewayBackendReferences(content string) []resourceReference {
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(lines[i]), "- ")))
		if !ok || key != "backendRefs" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		var name, kind string
		flush := func() {
			name = strings.Trim(strings.TrimSpace(name), `"'`)
			kind = strings.Trim(strings.TrimSpace(kind), `"'`)
			if name == "" {
				name, kind = "", ""
				return
			}
			if kind == "" || strings.EqualFold(kind, "Service") {
				refs = append(refs, resourceReference{
					Kind:         "service",
					Name:         name,
					EvidenceKind: "kubernetes_gateway_backend_ref",
					Confidence:   0.82,
				})
			}
			name, kind = "", ""
		}
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			trimmed := strings.TrimSpace(line)
			if strings.HasPrefix(trimmed, "- ") {
				flush()
				trimmed = strings.TrimSpace(strings.TrimPrefix(trimmed, "- "))
			}
			childKey, ok := yamlLineKey(trimmed)
			if !ok {
				continue
			}
			switch childKey {
			case "name":
				name = yamlLineValue(trimmed)
			case "kind":
				kind = yamlLineValue(trimmed)
			}
		}
		flush()
	}
	return refs
}

func kubernetesGatewayParentReferences(content string) []resourceReference {
	lines := strings.Split(content, "\n")
	var refs []resourceReference
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != "parentRefs" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		var name, kind string
		flush := func() {
			if name == "" {
				return
			}
			if kind == "" || strings.EqualFold(kind, "Gateway") {
				refs = append(refs, resourceReference{
					Kind:         "gateway",
					Name:         name,
					EvidenceKind: "kubernetes_gateway_parent_ref",
					Confidence:   0.82,
				})
			}
			name, kind = "", ""
		}
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			trimmed := strings.TrimSpace(line)
			if strings.HasPrefix(trimmed, "- ") {
				flush()
				trimmed = strings.TrimSpace(strings.TrimPrefix(trimmed, "- "))
			}
			childKey, ok := yamlLineKey(trimmed)
			if !ok {
				continue
			}
			switch childKey {
			case "name":
				name = yamlLineValue(trimmed)
			case "kind":
				kind = yamlLineValue(trimmed)
			}
		}
		flush()
	}
	return refs
}

var kubernetesGatewayPolicyTargetReferencesRe = regexp.MustCompile(`(?im)^\s*kind:\s*[A-Za-z0-9_.-]*Policy\s*$`)

func kubernetesGatewayPolicyTargetReferences(content string) []resourceReference {
	if !kubernetesManifestAPIMatches(content, `gateway\.networking\.k8s\.io/`) || !kubernetesGatewayPolicyTargetReferencesRe.MatchString(content) {
		return nil
	}
	var refs []resourceReference
	for _, blockKey := range []string{"targetRef", "targetRefs"} {
		for _, ref := range kubernetesNamedRefBlockReferences(content, blockKey, "kubernetes_gateway_policy_target_ref", 0.84, kubernetesExplicitReferenceKind) {
			switch strings.ToLower(ref.Kind) {
			case "service", "gateway", "httproute", "grpcroute", "tlsroute", "tcproute", "udproute":
				refs = append(refs, ref)
			}
		}
	}
	return refs
}

var (
	kubernetesIstioServiceMeshReferencesRe  = regexp.MustCompile(`(?is)\bdestination:\s*\n(?:\s+[A-Za-z0-9_-]+:\s*[^\n]*\n)*\s+host:\s*([A-Za-z0-9_.-]+)`)
	kubernetesIstioServiceMeshReferencesRe2 = regexp.MustCompile(`(?im)^\s*host:\s*([A-Za-z0-9_.-]+)\s*$`)
)

func kubernetesIstioServiceMeshReferences(content string) []resourceReference {
	var refs []resourceReference
	if kubernetesManifestHasAnyKind(content, "VirtualService", "DestinationRule") {
		for _, match := range kubernetesIstioServiceMeshReferencesRe.FindAllStringSubmatch(content, -1) {
			service := kubernetesServiceNameFromHost(match[1])
			if service == "" {
				continue
			}
			refs = append(refs, resourceReference{
				Kind:         "service",
				Name:         service,
				EvidenceKind: "kubernetes_istio_destination_host",
				Confidence:   0.8,
			})
		}
	}
	if kubernetesManifestHasAnyKind(content, "DestinationRule") {
		for _, match := range kubernetesIstioServiceMeshReferencesRe2.FindAllStringSubmatch(content, -1) {
			service := kubernetesServiceNameFromHost(match[1])
			if service == "" {
				continue
			}
			refs = append(refs, resourceReference{
				Kind:         "service",
				Name:         service,
				EvidenceKind: "kubernetes_istio_host",
				Confidence:   0.78,
			})
		}
	}
	if !kubernetesManifestHasAnyKind(content, "VirtualService") {
		return refs
	}
	lines := strings.Split(content, "\n")
	for i := 0; i < len(lines); i++ {
		key, ok := yamlLineKey(lines[i])
		if !ok || key != "gateways" {
			continue
		}
		parentIndent := yamlIndent(lines[i])
		for j := i + 1; j < len(lines); j++ {
			line := lines[j]
			if yamlIgnoreLine(line) {
				continue
			}
			indent := yamlIndent(line)
			if indent <= parentIndent {
				break
			}
			trimmed := strings.TrimSpace(line)
			if !strings.HasPrefix(trimmed, "- ") {
				continue
			}
			gateway := kubernetesServiceMeshName(strings.TrimSpace(strings.TrimPrefix(trimmed, "- ")))
			if gateway == "" || strings.EqualFold(gateway, "mesh") {
				continue
			}
			refs = append(refs, resourceReference{
				Kind:         "gateway",
				Name:         gateway,
				EvidenceKind: "kubernetes_istio_gateway_ref",
				Confidence:   0.78,
			})
		}
	}
	return refs
}

func kubernetesServiceNameFromHost(host string) string {
	name := kubernetesServiceMeshName(host)
	if name == "" || strings.Contains(name, "*") {
		return ""
	}
	if dot := strings.Index(name, "."); dot >= 0 {
		name = name[:dot]
	}
	return name
}

func kubernetesServiceMeshName(value string) string {
	name := strings.Trim(strings.TrimSpace(value), `"'`)
	if name == "" {
		return ""
	}
	if slash := strings.LastIndex(name, "/"); slash >= 0 {
		name = name[slash+1:]
	}
	return strings.TrimSpace(name)
}

func kubernetesNamedResourceReferenceRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	resources := map[string]SymbolRecord{}
	var sources []SymbolRecord
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return nil
		}
		content, ok := readContent(path)
		if !ok || !(isKubernetesPath(path) || looksLikeKubernetesManifest(content)) {
			continue
		}
		for _, symbol := range recordsByFile[path] {
			if symbol.Language != "YAML" || symbol.Kind != "resource" {
				continue
			}
			kind, name, ok := strings.Cut(symbol.QualifiedName, ".")
			if !ok {
				continue
			}
			resources[kubernetesResourceKey(kind, name)] = symbol
			sources = append(sources, symbol)
		}
	}
	if len(resources) == 0 || len(sources) == 0 {
		return nil
	}
	var relations []RelationRecord
	emitted := map[string]bool{}
	for _, source := range sources {
		if stopped(stop) {
			return relations
		}
		content, ok := readContent(source.FilePath)
		if !ok {
			continue
		}
		for _, dep := range kubernetesResourceReferences(content) {
			target, ok := resources[kubernetesResourceKey(dep.Kind, dep.Name)]
			if !ok || target.ID == source.ID {
				continue
			}
			key := source.ID + "\x00" + target.ID + "\x00" + dep.EvidenceKind
			if emitted[key] {
				continue
			}
			emitted[key] = true
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        source.ID,
				ToID:          target.ID,
				Type:          "RESOURCE_DEPENDS_ON",
				Confidence:    minFloat(dep.Confidence+0.08, 0.9),
				Reason:        "Kubernetes resource reference resolved to local resource manifest",
				RelationScope: "workspace",
				Resolution:    "exact",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      dep.EvidenceKind,
					FilePath:  source.FilePath,
					StartLine: source.StartLine,
					EndLine:   source.EndLine,
					Detail:    dep.Kind + "/" + dep.Name,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return relations
}

func kubernetesResourceKey(kind, name string) string {
	return strings.ToLower(strings.TrimSpace(kind)) + "\x00" + strings.Trim(strings.TrimSpace(name), `"'`)
}

type kubernetesResourceInfo struct {
	Symbol              SymbolRecord
	Kind                string
	Name                string
	Labels              map[string]string
	Selector            map[string]string
	SelectorExpressions []kubernetesSelectorExpression
	SelectorTargetKinds map[string]bool
	SelectorEvidence    string
	SelectorReason      string
	SelectorConfidence  float64
}

type yamlPathFrame struct {
	indent int
	key    string
}

func kubernetesSelectorResourceRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var resources []kubernetesResourceInfo
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return nil
		}
		content, ok := readContent(path)
		if !ok || !(isKubernetesPath(path) || looksLikeKubernetesManifest(content)) {
			continue
		}
		for _, symbol := range recordsByFile[path] {
			if symbol.Language != "YAML" || symbol.Kind != "resource" {
				continue
			}
			kind, name, ok := strings.Cut(symbol.QualifiedName, ".")
			if !ok {
				continue
			}
			labels := kubernetesWorkloadLabels(strings.ToLower(kind), content)
			selector, targetKinds, evidence, reason, confidence := kubernetesSelectorForResource(strings.ToLower(kind), content)
			resources = append(resources, kubernetesResourceInfo{
				Symbol:              symbol,
				Kind:                strings.ToLower(kind),
				Name:                name,
				Labels:              labels,
				Selector:            selector,
				SelectorTargetKinds: targetKinds,
				SelectorEvidence:    evidence,
				SelectorReason:      reason,
				SelectorConfidence:  confidence,
			})
		}
	}
	var relations []RelationRecord
	for _, source := range resources {
		if stopped(stop) {
			return relations
		}
		if len(source.Selector) == 0 {
			continue
		}
		for _, target := range resources {
			if target.Symbol.ID == source.Symbol.ID || len(target.Labels) == 0 {
				continue
			}
			if len(source.SelectorTargetKinds) > 0 && !source.SelectorTargetKinds[target.Kind] {
				continue
			}
			if !kubernetesSelectorMatches(source.Selector, target.Labels) {
				continue
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        source.Symbol.ID,
				ToID:          target.Symbol.ID,
				Type:          "RESOURCE_DEPENDS_ON",
				Confidence:    source.SelectorConfidence,
				Reason:        source.SelectorReason,
				RelationScope: "file",
				Resolution:    "exact",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      source.SelectorEvidence,
					FilePath:  source.Symbol.FilePath,
					StartLine: source.Symbol.StartLine,
					EndLine:   source.Symbol.EndLine,
					Detail:    source.Name + " -> " + target.Name,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return relations
}

func kubernetesSelectorForResource(kind, content string) (map[string]string, map[string]bool, string, string, float64) {
	switch kind {
	case "service":
		return yamlMapAtPath(content, "spec", "selector"),
			kubernetesWorkloadKinds(),
			"kubernetes_service_selector",
			"Kubernetes Service selector matches workload labels",
			0.88
	case "poddisruptionbudget":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			kubernetesWorkloadKinds(),
			"kubernetes_pdb_selector",
			"Kubernetes PodDisruptionBudget selector matches workload labels",
			0.84
	case "networkpolicy":
		return yamlMapAtPath(content, "spec", "podSelector", "matchLabels"),
			kubernetesWorkloadKinds(),
			"kubernetes_network_policy_selector",
			"Kubernetes NetworkPolicy podSelector matches workload labels",
			0.82
	case "servicemonitor":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			map[string]bool{"service": true},
			"kubernetes_service_monitor_selector",
			"Kubernetes ServiceMonitor selector matches Service labels",
			0.8
	case "podmonitor":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			kubernetesWorkloadKinds(),
			"kubernetes_pod_monitor_selector",
			"Kubernetes PodMonitor selector matches workload labels",
			0.8
	default:
		return nil, nil, "", "", 0
	}
}

func kubernetesWorkloadKinds() map[string]bool {
	return map[string]bool{
		"pod":                   true,
		"deployment":            true,
		"statefulset":           true,
		"daemonset":             true,
		"replicaset":            true,
		"replicationcontroller": true,
		"job":                   true,
		"cronjob":               true,
		"rollout":               true,
	}
}

func kubernetesWorkloadLabels(kind, content string) map[string]string {
	if strings.EqualFold(kind, "cronjob") {
		if labels := yamlMapAtPath(content, "spec", "jobTemplate", "spec", "template", "metadata", "labels"); len(labels) > 0 {
			return labels
		}
	}
	if labels := yamlMapAtPath(content, "spec", "template", "metadata", "labels"); len(labels) > 0 {
		return labels
	}
	return yamlMapAtPath(content, "metadata", "labels")
}

func yamlMapAtPath(content string, path ...string) map[string]string {
	var stack []yamlPathFrame
	out := map[string]string{}
	for _, line := range strings.Split(content, "\n") {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		for len(stack) > 0 && indent <= stack[len(stack)-1].indent {
			stack = stack[:len(stack)-1]
		}
		key, ok := yamlLineKey(line)
		if !ok {
			continue
		}
		value := strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
		if len(stack) == len(path) && yamlPathMatches(stack, path) && value != "" {
			out[key] = value
		}
		stack = append(stack, yamlPathFrame{indent: indent, key: key})
	}
	return out
}

func yamlPathMatches(stack []yamlPathFrame, path []string) bool {
	if len(stack) != len(path) {
		return false
	}
	for i := range path {
		if stack[i].key != path[i] {
			return false
		}
	}
	return true
}

func kubernetesSelectorMatches(selector, labels map[string]string) bool {
	for key, want := range selector {
		if labels[key] != want {
			return false
		}
	}
	return true
}

type kubernetesSelectorExpression struct {
	Key      string
	Operator string
	Values   []string
}

func kubernetesSelectorExpressionResourceRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var resources []kubernetesResourceInfo
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return nil
		}
		content, ok := readContent(path)
		if !ok || !(isKubernetesPath(path) || looksLikeKubernetesManifest(content)) {
			continue
		}
		for _, symbol := range recordsByFile[path] {
			if symbol.Language != "YAML" || symbol.Kind != "resource" {
				continue
			}
			kind, name, ok := strings.Cut(symbol.QualifiedName, ".")
			if !ok {
				continue
			}
			labels := kubernetesWorkloadLabels(strings.ToLower(kind), content)
			selector, expressions, targetKinds, evidence, reason, confidence := kubernetesExpressionSelectorForResource(strings.ToLower(kind), content)
			resources = append(resources, kubernetesResourceInfo{
				Symbol:              symbol,
				Kind:                strings.ToLower(kind),
				Name:                name,
				Labels:              labels,
				Selector:            selector,
				SelectorExpressions: expressions,
				SelectorTargetKinds: targetKinds,
				SelectorEvidence:    evidence,
				SelectorReason:      reason,
				SelectorConfidence:  confidence,
			})
		}
	}
	var relations []RelationRecord
	for _, source := range resources {
		if stopped(stop) {
			return relations
		}
		if len(source.SelectorExpressions) == 0 {
			continue
		}
		for _, target := range resources {
			if target.Symbol.ID == source.Symbol.ID || len(target.Labels) == 0 {
				continue
			}
			if len(source.SelectorTargetKinds) > 0 && !source.SelectorTargetKinds[target.Kind] {
				continue
			}
			if !kubernetesSelectorMatches(source.Selector, target.Labels) || !kubernetesSelectorExpressionsMatch(source.SelectorExpressions, target.Labels) {
				continue
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        source.Symbol.ID,
				ToID:          target.Symbol.ID,
				Type:          "RESOURCE_DEPENDS_ON",
				Confidence:    source.SelectorConfidence,
				Reason:        source.SelectorReason,
				RelationScope: "file",
				Resolution:    "exact",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      source.SelectorEvidence,
					FilePath:  source.Symbol.FilePath,
					StartLine: source.Symbol.StartLine,
					EndLine:   source.Symbol.EndLine,
					Detail:    source.Name + " -> " + target.Name,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return relations
}

func kubernetesExpressionSelectorForResource(kind, content string) (map[string]string, []kubernetesSelectorExpression, map[string]bool, string, string, float64) {
	switch kind {
	case "poddisruptionbudget":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			yamlMatchExpressionsAtPath(content, "spec", "selector"),
			kubernetesWorkloadKinds(),
			"kubernetes_pdb_match_expression_selector",
			"Kubernetes PodDisruptionBudget matchExpressions selector matches workload labels",
			0.82
	case "networkpolicy":
		return yamlMapAtPath(content, "spec", "podSelector", "matchLabels"),
			yamlMatchExpressionsAtPath(content, "spec", "podSelector"),
			kubernetesWorkloadKinds(),
			"kubernetes_network_policy_match_expression_selector",
			"Kubernetes NetworkPolicy podSelector matchExpressions matches workload labels",
			0.8
	case "servicemonitor":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			yamlMatchExpressionsAtPath(content, "spec", "selector"),
			map[string]bool{"service": true},
			"kubernetes_service_monitor_match_expression_selector",
			"Kubernetes ServiceMonitor matchExpressions selector matches Service labels",
			0.78
	case "podmonitor":
		return yamlMapAtPath(content, "spec", "selector", "matchLabels"),
			yamlMatchExpressionsAtPath(content, "spec", "selector"),
			kubernetesWorkloadKinds(),
			"kubernetes_pod_monitor_match_expression_selector",
			"Kubernetes PodMonitor matchExpressions selector matches workload labels",
			0.78
	default:
		return nil, nil, nil, "", "", 0
	}
}

func yamlMatchExpressionsAtPath(content string, path ...string) []kubernetesSelectorExpression {
	var stack []yamlPathFrame
	var out []kubernetesSelectorExpression
	var current kubernetesSelectorExpression
	inValues := false
	flush := func() {
		if current.Key != "" && current.Operator != "" {
			out = append(out, current)
		}
		current = kubernetesSelectorExpression{}
		inValues = false
	}
	targetPath := append(append([]string{}, path...), "matchExpressions")
	for _, line := range strings.Split(content, "\n") {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		for len(stack) > 0 && indent <= stack[len(stack)-1].indent {
			if yamlPathMatches(stack, targetPath) {
				flush()
			}
			stack = stack[:len(stack)-1]
		}
		insideExpressions := len(stack) == len(targetPath) && yamlPathMatches(stack, targetPath) && indent > stack[len(stack)-1].indent
		trimmed := strings.TrimSpace(line)
		if insideExpressions {
			switch {
			case strings.HasPrefix(trimmed, "- key:"):
				flush()
				current.Key = strings.Trim(strings.TrimSpace(strings.TrimPrefix(trimmed, "- key:")), `"'`)
			case strings.HasPrefix(trimmed, "key:"):
				current.Key = strings.Trim(strings.TrimSpace(strings.TrimPrefix(trimmed, "key:")), `"'`)
			case strings.HasPrefix(trimmed, "operator:"):
				current.Operator = strings.Trim(strings.TrimSpace(strings.TrimPrefix(trimmed, "operator:")), `"'`)
				inValues = false
			case strings.HasPrefix(trimmed, "values:"):
				inValues = true
				current.Values = append(current.Values, yamlInlineListValues(strings.TrimSpace(strings.TrimPrefix(trimmed, "values:")))...)
			case inValues && strings.HasPrefix(trimmed, "- "):
				current.Values = append(current.Values, strings.Trim(strings.TrimSpace(strings.TrimPrefix(trimmed, "- ")), `"'`))
			case strings.HasPrefix(trimmed, "- "):
				flush()
			}
			continue
		}
		key, ok := yamlLineKey(line)
		if !ok {
			continue
		}
		stack = append(stack, yamlPathFrame{indent: indent, key: key})
	}
	flush()
	return out
}

func yamlInlineListValues(value string) []string {
	value = strings.TrimSpace(value)
	if !strings.HasPrefix(value, "[") || !strings.HasSuffix(value, "]") {
		return nil
	}
	value = strings.TrimSuffix(strings.TrimPrefix(value, "["), "]")
	var out []string
	for _, part := range strings.Split(value, ",") {
		part = strings.Trim(strings.TrimSpace(part), `"'`)
		if part != "" {
			out = append(out, part)
		}
	}
	return out
}

func kubernetesSelectorExpressionsMatch(expressions []kubernetesSelectorExpression, labels map[string]string) bool {
	for _, expression := range expressions {
		value, exists := labels[expression.Key]
		switch strings.ToLower(expression.Operator) {
		case "in":
			if !exists || !stringInSlice(value, expression.Values) {
				return false
			}
		case "notin":
			if exists && stringInSlice(value, expression.Values) {
				return false
			}
		case "exists":
			if !exists {
				return false
			}
		case "doesnotexist":
			if exists {
				return false
			}
		default:
			return false
		}
	}
	return true
}

func stringInSlice(value string, values []string) bool {
	for _, candidate := range values {
		if candidate == value {
			return true
		}
	}
	return false
}

func kustomizeResourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var relations []RelationRecord
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return relations
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		source, ok := firstSymbol(recordsByFile[path], "Kustomize", "resources", "patches", "components")
		if !ok {
			continue
		}
		for _, ref := range kustomizeFileReferences(content) {
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        source.ID,
				ToID:          externalID("config", "kustomize/file/"+ref),
				Type:          "RESOURCE_DEPENDS_ON",
				Confidence:    0.82,
				Reason:        "Kustomize manifest references another resource file",
				RelationScope: "external",
				Resolution:    "pattern",
				TargetKind:    "config",
				Evidence: []Evidence{{
					Kind:      "kustomize_file_reference",
					FilePath:  source.FilePath,
					StartLine: source.StartLine,
					EndLine:   source.EndLine,
					Detail:    ref,
				}},
				WarningCodes: []string{"WEAK_PATTERN"},
			})
		}
	}
	return relations
}

var (
	kustomizeFileReferencesRe  = regexp.MustCompile(`^(resources|patches|components):\s*$`)
	kustomizeFileReferencesRe2 = regexp.MustCompile(`^[A-Za-z0-9_-]+:`)
)

func kustomizeFileReferences(content string) []string {
	var refs []string
	inList := false
	for _, line := range strings.Split(content, "\n") {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || strings.HasPrefix(trimmed, "#") {
			continue
		}
		switch {
		case kustomizeFileReferencesRe.MatchString(trimmed):
			inList = true
			continue
		case kustomizeFileReferencesRe2.MatchString(trimmed):
			inList = false
		}
		if !inList || !strings.HasPrefix(trimmed, "-") {
			continue
		}
		ref := strings.TrimSpace(strings.TrimPrefix(trimmed, "-"))
		ref = strings.Trim(ref, `"'`)
		if ref != "" {
			refs = append(refs, ref)
		}
	}
	sort.Strings(refs)
	return dedupeStrings(refs)
}

func composeResourceDependsOnRelations(recordsByFile map[string][]SymbolRecord, readContent contentReader, stop func() bool) []RelationRecord {
	var relations []RelationRecord
	for _, path := range sortedKeysOf(recordsByFile) {
		if stopped(stop) {
			return relations
		}
		if !yamlDockerComposePath(path) {
			continue
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		services := map[string]SymbolRecord{}
		for _, symbol := range recordsByFile[path] {
			if !composeServiceSymbol(symbol) {
				continue
			}
			services[composeServiceName(symbol)] = symbol
		}
		if len(services) == 0 {
			continue
		}
		lines := strings.Split(content, "\n")
		for _, symbol := range recordsByFile[path] {
			if !composeServiceSymbol(symbol) {
				continue
			}
			body := symbolBlockFromLines(lines, symbol)
			for _, dep := range composeServiceDependencyRefs(body) {
				target, ok := services[dep.Name]
				if !ok || target.ID == symbol.ID {
					continue
				}
				relations = append(relations, RelationRecord{
					RecordType:    "relation",
					FromID:        symbol.ID,
					ToID:          target.ID,
					Type:          "RESOURCE_DEPENDS_ON",
					Confidence:    dep.Confidence,
					Reason:        dep.Reason,
					RelationScope: "file",
					Resolution:    "exact",
					TargetKind:    "symbol",
					Evidence: []Evidence{{
						Kind:      dep.EvidenceKind,
						FilePath:  symbol.FilePath,
						StartLine: symbol.StartLine,
						EndLine:   symbol.EndLine,
						Detail:    composeServiceName(symbol) + " -> " + dep.Name,
					}},
					WarningCodes: []string{},
				})
			}
		}
	}
	return relations
}

type composeServiceDependencyRef struct {
	Name         string
	Reason       string
	EvidenceKind string
	Confidence   float64
}

func composeServiceDependencyRefs(block string) []composeServiceDependencyRef {
	var refs []composeServiceDependencyRef
	add := func(name, reason, evidenceKind string, confidence float64) {
		name = normalizeComposeServiceReference(name)
		if name == "" {
			return
		}
		refs = append(refs, composeServiceDependencyRef{
			Name:         name,
			Reason:       reason,
			EvidenceKind: evidenceKind,
			Confidence:   confidence,
		})
	}
	for _, value := range composeBlockListValues(block, "depends_on") {
		add(value, "Docker Compose service depends_on references another service", "compose_depends_on", 0.9)
	}
	for _, value := range composeBlockMapKeys(block, "depends_on") {
		add(value, "Docker Compose service depends_on references another service", "compose_depends_on", 0.9)
	}
	for _, value := range composeBlockListValues(block, "links") {
		add(value, "Docker Compose service link references another service", "compose_link", 0.78)
	}
	if value := composeNestedMapScalarValue(block, "extends", "service"); value != "" {
		add(value, "Docker Compose service extends another service", "compose_extends", 0.82)
	}
	if value := composeBlockScalarValue(block, "network_mode"); strings.HasPrefix(strings.TrimSpace(value), "service:") {
		add(strings.TrimPrefix(strings.TrimSpace(value), "service:"), "Docker Compose service network_mode references another service", "compose_network_mode", 0.76)
	}
	return dedupeComposeServiceDependencyRefs(refs)
}

func normalizeComposeServiceReference(value string) string {
	value = strings.Trim(strings.TrimSpace(value), `"'`)
	value = strings.TrimPrefix(value, "service:")
	if before, _, ok := strings.Cut(value, ":"); ok {
		value = before
	}
	return strings.Trim(strings.TrimSpace(value), `"'`)
}

func dedupeComposeServiceDependencyRefs(refs []composeServiceDependencyRef) []composeServiceDependencyRef {
	seen := map[string]bool{}
	var out []composeServiceDependencyRef
	for _, ref := range refs {
		key := ref.Name + "\x00" + ref.EvidenceKind
		if ref.Name == "" || seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, ref)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Name != out[j].Name {
			return out[i].Name < out[j].Name
		}
		return out[i].EvidenceKind < out[j].EvidenceKind
	})
	return out
}

func firstSymbol(symbols []SymbolRecord, language string, preferredNames ...string) (SymbolRecord, bool) {
	for _, name := range preferredNames {
		for _, symbol := range symbols {
			if symbol.Language == language && strings.EqualFold(symbol.Name, name) {
				return symbol, true
			}
		}
	}
	for _, symbol := range symbols {
		if symbol.Language == language {
			return symbol, true
		}
	}
	return SymbolRecord{}, false
}

func dedupeResourceReferences(refs []resourceReference) []resourceReference {
	seen := map[string]bool{}
	var out []resourceReference
	for _, ref := range refs {
		key := ref.Kind + "/" + ref.Name + "/" + ref.ExternalName
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, ref)
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Kind == out[j].Kind {
			if out[i].Name == out[j].Name {
				return out[i].ExternalName < out[j].ExternalName
			}
			return out[i].Name < out[j].Name
		}
		return out[i].Kind < out[j].Kind
	})
	return out
}

func dedupeStrings(values []string) []string {
	seen := map[string]bool{}
	out := values[:0]
	for _, value := range values {
		if seen[value] {
			continue
		}
		seen[value] = true
		out = append(out, value)
	}
	return out
}

func composeServiceSymbol(symbol SymbolRecord) bool {
	return symbol.Language == "YAML" && symbol.Kind == "resource" && strings.HasPrefix(symbol.QualifiedName, "compose.service.")
}

func composeServiceName(symbol SymbolRecord) string {
	return strings.TrimPrefix(symbol.QualifiedName, "compose.service.")
}

var composeServiceImagesRe = regexp.MustCompile(`(?im)^\s*image:\s*["']?([^"'\s#]+)`)

func composeBlockListValues(block, key string) []string {
	lines := strings.Split(block, "\n")
	var values []string
	inBlock := false
	blockIndent := 0
	for _, line := range lines {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		lineKey, hasKey := yamlLineKey(line)
		if inBlock && indent <= blockIndent {
			inBlock = false
		}
		if hasKey && lineKey == key {
			value := strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
			if value != "" && value != "[]" && value != "{}" {
				values = append(values, value)
			}
			inBlock = true
			blockIndent = indent
			continue
		}
		if !inBlock || indent <= blockIndent {
			continue
		}
		trimmed := strings.TrimSpace(line)
		if !strings.HasPrefix(trimmed, "-") {
			continue
		}
		value := strings.TrimSpace(strings.TrimPrefix(trimmed, "-"))
		if value != "" {
			values = append(values, strings.Trim(value, `"'`))
		}
	}
	return values
}

func composeBlockMapKeys(block, key string) []string {
	lines := strings.Split(block, "\n")
	var keys []string
	inBlock := false
	blockIndent := 0
	childIndent := -1
	for _, line := range lines {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		lineKey, hasKey := yamlLineKey(line)
		if inBlock && indent <= blockIndent {
			inBlock = false
			childIndent = -1
		}
		if hasKey && lineKey == key {
			inBlock = true
			blockIndent = indent
			childIndent = -1
			continue
		}
		if !inBlock || !hasKey || indent <= blockIndent {
			continue
		}
		if childIndent < 0 {
			childIndent = indent
		}
		if indent == childIndent {
			keys = append(keys, strings.Trim(lineKey, `"'`))
		}
	}
	sort.Strings(keys)
	return dedupeStrings(keys)
}

func composeBlockScalarValue(block, key string) string {
	for _, line := range strings.Split(block, "\n") {
		if yamlIgnoreLine(line) {
			continue
		}
		lineKey, hasKey := yamlLineKey(line)
		if !hasKey || lineKey != key {
			continue
		}
		return strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
	}
	return ""
}

func composeNestedMapScalarValue(block, key, childKey string) string {
	lines := strings.Split(block, "\n")
	inBlock := false
	blockIndent := 0
	for _, line := range lines {
		if yamlIgnoreLine(line) {
			continue
		}
		indent := yamlIndent(line)
		lineKey, hasKey := yamlLineKey(line)
		if inBlock && indent <= blockIndent {
			inBlock = false
		}
		if hasKey && lineKey == key {
			value := strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
			if value != "" && childKey == "" {
				return value
			}
			inBlock = true
			blockIndent = indent
			continue
		}
		if !inBlock || !hasKey || indent <= blockIndent || lineKey != childKey {
			continue
		}
		return strings.Trim(strings.TrimSpace(yamlLineValue(line)), `"'`)
	}
	return ""
}

// hclReferenceableName maps a block symbol name to the form used to reference it
// in expressions: resource.<t>.<n> -> <t>.<n>, variable.<n> -> var.<n>; module,
// data, output, local blocks are referenced by their own name.
func hclReferenceableName(name string) string {
	switch {
	case strings.HasPrefix(name, "resource."):
		return strings.TrimPrefix(name, "resource.")
	case strings.HasPrefix(name, "variable."):
		return "var." + strings.TrimPrefix(name, "variable.")
	default:
		return name
	}
}

// lookupHCLReference matches a dotted reference token against the index, trying
// the longest prefix first (aws_vpc.main.id -> aws_vpc.main).
func lookupHCLReference(index map[string]SymbolRecord, ref string) (SymbolRecord, bool) {
	parts := strings.Split(ref, ".")
	for n := len(parts); n >= 2; n-- {
		if sym, ok := index[strings.Join(parts[:n], ".")]; ok {
			return sym, true
		}
	}
	return SymbolRecord{}, false
}

// testRelations links a test function to the unit it covers, using the test
// naming convention (TestFoo -> Foo, test_foo -> foo, FooTest -> Foo). The
// subject must resolve to a non-test function/method/type symbol. This is a
// high-precision convention match, not call-graph analysis.
// testRelations materializes its whole result slice before returning, so a
// between-stage budget check in the caller cannot interrupt it.
// resolveTestSubject can itself scan a large
// same-name candidate set per call (a common test-subject name in a big
// repository resolves against every symbol sharing it), making the pass
// quadratic in the worst case rather than the single linear pass over symbols
// this loop otherwise is. stop is threaded into both the outer loops and
// resolveTestSubject's own candidate scan so a cancelled run is interrupted
// where the cost actually accrues, not just at the already-too-late edges of
// this function.
func testRelations(stop func() bool, recordsByFile map[string][]SymbolRecord, symbolsByShortName map[string][]SymbolRecord, resolvedImportsByFile map[string]map[string][]string) []RelationRecord {
	paths := make([]string, 0, len(recordsByFile))
	for path := range recordsByFile {
		paths = append(paths, path)
	}
	sort.Strings(paths)

	var relations []RelationRecord
	for _, path := range paths {
		if stop != nil && stop() {
			return relations
		}
		for _, symbol := range recordsByFile[path] {
			if stop != nil && stop() {
				return relations
			}
			if symbol.Kind != "function" && symbol.Kind != "method" {
				continue
			}
			subject := testSubjectName(symbol.Name)
			if subject == "" {
				continue
			}
			target, resolution, ok := resolveTestSubject(stop, subject, symbol, symbolsByShortName[subject], resolvedImportsByFile[path])
			if !ok {
				continue
			}
			relations = append(relations, RelationRecord{
				RecordType:    "relation",
				FromID:        symbol.ID,
				ToID:          target.ID,
				Type:          "TESTS",
				Confidence:    0.8,
				Reason:        "test name maps to the unit under test by convention",
				RelationScope: "module",
				Resolution:    resolution,
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "test_name",
					FilePath:  symbol.FilePath,
					StartLine: symbol.StartLine,
					EndLine:   symbol.EndLine,
					Detail:    subject,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return relations
}

// resolveTestSubject binds a test's conventional subject name to the unit
// under test among the non-test function/method/type symbols with that name:
// same-file first, then the test file's import bindings, then a unique
// same-directory or workspace-unique match. An ambiguous subject with no
// import evidence resolves to nothing rather than to whichever same-name
// symbol sorts first, which produced cross-crate TESTS edges to unrelated
// units in Cargo workspaces.
func resolveTestSubject(stop func() bool, subject string, test SymbolRecord, candidates []SymbolRecord, importsByName map[string][]string) (SymbolRecord, string, bool) {
	var eligible []SymbolRecord
	for _, symbol := range candidates {
		if stop != nil && stop() {
			return SymbolRecord{}, "", false
		}
		if symbol.ID == test.ID || isTestName(symbol.Name) {
			continue
		}
		if symbol.Kind == "function" || symbol.Kind == "method" || typeLikeKind(symbol.Kind) {
			eligible = append(eligible, symbol)
		}
	}
	if len(eligible) == 0 {
		return SymbolRecord{}, "", false
	}
	for _, symbol := range eligible {
		if symbol.FilePath == test.FilePath {
			return symbol, "exact", true
		}
	}
	if modules := importsByName[subject]; len(modules) > 0 {
		for _, symbol := range eligible {
			if importedNameMatchesFile(modules, test.FilePath, symbol.FilePath) {
				return symbol, "import_resolved", true
			}
		}
	}
	if len(eligible) == 1 {
		return eligible[0], "name_only", true
	}
	testDir := filepath.ToSlash(filepath.Dir(test.FilePath))
	var sameDir []SymbolRecord
	for _, symbol := range eligible {
		if filepath.ToSlash(filepath.Dir(symbol.FilePath)) == testDir {
			sameDir = append(sameDir, symbol)
		}
	}
	if len(sameDir) == 1 {
		return sameDir[0], "package", true
	}
	return SymbolRecord{}, "", false
}

// emitSignatureRelations preserves snapshot order: all USES_TYPE edges,
// then PARAM_TYPE and RETURNS_TYPE together for each callable. Each pass
// streams to the sink instead of buffering a repository's worth of edges.
func emitSignatureRelations(stop func() bool, recordsByFile, symbolsByShortName map[string][]SymbolRecord, resolvedImportsByFile map[string]map[string][]string, spec profileSpec, emit func(RelationRecord)) {
	if stopped(stop) {
		return
	}
	paths := make([]string, 0, len(recordsByFile))
	for path := range recordsByFile {
		paths = append(paths, path)
	}
	sort.Strings(paths)

	visit := func(uses bool) {
		for _, path := range paths {
			if stopped(stop) {
				return
			}
			records := recordsByFile[path]
			// Match firstTypeLikeNamed's first declaration, without rescanning
			// the entire file for every identifier in every signature.
			localTypes := make(map[string]*SymbolRecord)
			for i := range records {
				if i%stopPollStride == 0 && stopped(stop) {
					return
				}
				sym := &records[i]
				if typeLikeKind(sym.Kind) && localTypes[sym.Name] == nil {
					localTypes[sym.Name] = sym
				}
			}
			resolver := signatureResolver{
				localTypes: localTypes,
				byName:     symbolsByShortName,
				imports:    resolvedImportsByFile[path],
				stop:       stop,
				emit:       emit,
			}
			for _, symbol := range records {
				if stopped(stop) {
					return
				}
				componentTypes := !uses && symbol.Kind == "component" && symbol.signatureTypesKnown
				if symbol.Kind != "function" && symbol.Kind != "method" && !componentTypes || symbol.Signature == "" {
					continue
				}
				qualified := qualifiedTypeImports(symbol.Signature, resolver.imports)
				if uses {
					var names []string
					for name := range identifiersIn(symbol.Signature) {
						if name != symbol.Name {
							names = append(names, name)
						}
					}
					resolver.emitNames(symbol, qualified, "USES_TYPE", names)
				} else {
					refs := symbolTypeReferences(symbol)
					for _, kind := range []string{"PARAM_TYPE", "RETURNS_TYPE"} {
						if spec.emits(kind) {
							resolver.emitNames(symbol, qualified, kind, refs[kind])
						}
					}
				}
			}
		}
	}
	if spec.emits("USES_TYPE") {
		visit(true)
	}
	if spec.emits("PARAM_TYPE") || spec.emits("RETURNS_TYPE") {
		visit(false)
	}
}

type signatureResolver struct {
	localTypes map[string]*SymbolRecord
	byName     map[string][]SymbolRecord
	imports    map[string][]string
	stop       func() bool
	emit       func(RelationRecord)
}

func (r signatureResolver) emitNames(symbol SymbolRecord, qualified map[string][]string, kind string, names []string) {
	sort.Strings(names)
	emitted := map[string]bool{}
	for _, name := range names {
		if stopped(r.stop) {
			return
		}
		target, resolution, scope, confidence, ok := resolveTypeReference(name, symbol, r.localTypes, r.byName, r.imports, qualified)
		if !ok || emitted[target.ID] {
			continue
		}
		emitted[target.ID] = true
		r.emit(RelationRecord{
			RecordType:    "relation",
			FromID:        symbol.ID,
			ToID:          target.ID,
			Type:          kind,
			Confidence:    confidence,
			Reason:        signatureTypeReason(kind),
			RelationScope: scope,
			Resolution:    resolution,
			TargetKind:    "symbol",
			Evidence: []Evidence{{
				Kind:      "signature",
				FilePath:  symbol.FilePath,
				StartLine: symbol.StartLine,
				EndLine:   symbol.EndLine,
				Detail:    name,
			}},
			WarningCodes: []string{},
		})
	}
}

func signatureTypeReason(relationType string) string {
	if relationType == "USES_TYPE" {
		return "type referenced in signature"
	}
	if relationType == "RETURNS_TYPE" {
		return "return type referenced in signature"
	}
	return "parameter type referenced in signature"
}

var qualifiedTypeReferencePattern = regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*)((?:\s*(?:\.|::)\s*[A-Za-z_][A-Za-z0-9_]*)+)`)
var qualifiedTypeSegmentPattern = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_]*`)

// qualifiedTypeImports maps the terminal name of a qualified signature type
// (`cfg.Config`, `models::Config`) to the modules bound to its leading import
// qualifier. Import maps themselves are keyed by the local qualifier (`cfg`),
// while the symbol index is keyed by the declaration name (`Config`); keeping
// this bridge prevents a qualified type from falling through to an unrelated
// same-file or same-directory declaration with the same terminal name.
func qualifiedTypeImports(signature string, importsByName map[string][]string) map[string][]string {
	if signature == "" || len(importsByName) == 0 {
		return nil
	}
	qualified := map[string][]string{}
	for _, match := range qualifiedTypeReferencePattern.FindAllStringSubmatch(signature, -1) {
		if len(match) != 3 {
			continue
		}
		modules := importsByName[match[1]]
		if len(modules) == 0 {
			continue
		}
		segments := qualifiedTypeSegmentPattern.FindAllString(match[2], -1)
		if len(segments) == 0 {
			continue
		}
		name := segments[len(segments)-1]
		qualified[name] = append(qualified[name], modules...)
	}
	for name, modules := range qualified {
		qualified[name] = uniqueStrings(modules)
	}
	// A name that ALSO appears bare in the signature must not become import-authoritative:
	// `func New(hc *http.Client) *Client` mixes qualified http.Client with a bare Client — treating
	// "Client" as import-only would early-return in resolveTypeReference and drop the legitimate
	// same-file *Client edges. Only names whose every occurrence is qualified stay authoritative.
	for name := range qualified {
		if typeNameOccursBare(signature, name) {
			delete(qualified, name)
		}
	}
	return qualified
}

// typeNameOccursBare reports whether name appears in the signature NOT preceded by a
// qualifier separator (`.` or `:`) or an identifier character — i.e. as a bare type name.
func typeNameOccursBare(signature, name string) bool {
	for idx := 0; ; {
		i := strings.Index(signature[idx:], name)
		if i < 0 {
			return false
		}
		start := idx + i
		end := start + len(name)
		idx = start + 1
		if start > 0 {
			prev := signature[start-1]
			if prev == '.' || prev == ':' || prev == '_' ||
				(prev >= 'a' && prev <= 'z') || (prev >= 'A' && prev <= 'Z') || (prev >= '0' && prev <= '9') {
				continue
			}
		}
		if end < len(signature) {
			next := signature[end]
			if next == '_' || (next >= 'a' && next <= 'z') || (next >= 'A' && next <= 'Z') || (next >= '0' && next <= '9') {
				continue
			}
		}
		return true
	}
}

// resolveTypeReference binds a type name from a signature to a type
// declaration. A qualified reference is import-authoritative; a bare name uses
// same-file, import-resolved, workspace-unique, then same-directory-unique
// resolution. An ambiguous name with no import evidence resolves to nothing —
// picking the lexically-first same-name type poisons the graph with
// cross-crate/cross-package edges.
//
// Candidates are restricted to languages that genuinely share type
// declarations with the referring symbol (see languagesShareTypes). The
// workspace short-name index is keyed by name alone, so without that filter a
// workspace-unique name bound across any language boundary — an Erlang record
// became the resolved parameter type of an R function that happened to reuse
// the name. Filtering candidates rather than filtering emitted edges also
// removes those impossible declarations from the ambiguity count, so a foreign
// same-name declaration no longer suppresses the real, resolvable edge.
func resolveTypeReference(name string, from SymbolRecord, localTypes map[string]*SymbolRecord, symbolsByShortName map[string][]SymbolRecord, importsByName, qualifiedImportsByName map[string][]string) (SymbolRecord, string, string, float64, bool) {
	// A qualified import overrides the local declaration. Otherwise a local
	// match needs no scan of potentially many same-named workspace symbols.
	if sym := localTypes[name]; sym != nil && sym.ID != from.ID && len(qualifiedImportsByName[name]) == 0 {
		return *sym, "exact", "file", 0.85, true
	}
	// The language filter is sharedTypeCandidates' job and only its job. Repeating
	// languagesShareTypes here re-asked the LANGUAGE-pair question about a list
	// already filtered by candidateSharesDeclarations, which is the finer of the
	// two: it answers per DECLARATION where a language pair cannot. The duplicate
	// silently overrode the finer answer -- a `struct` declared `extern "C"` in a
	// C++-labelled header passed the candidate filter and was then dropped again
	// here, so `C/renderWidget -> C++/Widget` was missing while the CALLS edge to
	// the function beside it resolved.
	candidates := typeReferenceCandidates(name, from, sharedTypeCandidates(from, symbolsByShortName[name]))
	if modules := qualifiedImportsByName[name]; len(modules) > 0 {
		for _, sym := range candidates {
			if importedNameMatchesFile(modules, from.FilePath, sym.FilePath) {
				return sym, "import_resolved", "module", 0.85, true
			}
		}
		// An explicit qualifier is authoritative. If its imported target is not
		// represented locally, dropping the edge is safer than binding its
		// terminal name to an unrelated local declaration.
		return SymbolRecord{}, "", "", 0, false
	}
	if len(candidates) == 0 {
		return SymbolRecord{}, "", "", 0, false
	}
	if modules := importsByName[name]; len(modules) > 0 {
		for _, sym := range candidates {
			if importedNameMatchesFile(modules, from.FilePath, sym.FilePath) {
				return sym, "import_resolved", "module", 0.85, true
			}
		}
	}
	if len(candidates) == 1 {
		return candidates[0], "name_only", "module", 0.75, true
	}
	// Only the count matters and at most one match is returned, so remember
	// the first rather than collecting them. inSlashDir keeps the per-candidate
	// directory check allocation-free on Windows too; see its comment.
	fromDir := filepath.ToSlash(filepath.Dir(from.FilePath))
	sameDirCount, sameDirIndex := 0, -1
	for index, sym := range candidates {
		if inSlashDir(sym.FilePath, fromDir) {
			sameDirCount++
			if sameDirCount > 1 {
				break
			}
			sameDirIndex = index
		}
	}
	if sameDirCount == 1 {
		return candidates[sameDirIndex], "package", "module", 0.75, true
	}
	return SymbolRecord{}, "", "", 0, false
}

// typeReferenceCandidates keeps the declarations a type reference named name
// can bind to: type-like symbols of that exact name other than the referrer.
//
// Like sharedTypeCandidates it returns its input unchanged when every entry
// qualifies, and resolveTypeReference only reads the result. As there, the
// cap stops appends from reaching the index but not element writes: the result
// may alias symbolsByShortName and must be treated as read-only. Copying here was
// the second half of the same quadratic: one resolution per reference, each
// copying every same-name declaration, so a name declared in every file of a
// generated package cost references times declarations in allocations.
func typeReferenceCandidates(name string, from SymbolRecord, shared []SymbolRecord) []SymbolRecord {
	keep := func(sym SymbolRecord) bool {
		return sym.ID != from.ID && sym.Name == name && typeLikeKind(sym.Kind)
	}
	for index, sym := range shared {
		if keep(sym) {
			continue
		}
		var filtered []SymbolRecord
		if index > 0 {
			filtered = make([]SymbolRecord, index, len(shared)-1)
			copy(filtered, shared[:index])
		}
		for _, rest := range shared[index+1:] {
			if keep(rest) {
				if filtered == nil {
					filtered = make([]SymbolRecord, 0, len(shared)-1)
				}
				filtered = append(filtered, rest)
			}
		}
		return filtered
	}
	return shared[:len(shared):len(shared)]
}

// fileChangesWithRelations returns the co-change edges for files. A non-nil
// error means the history could not be read, so the edges are missing rather
// than absent: the caller discloses it as W_COCHANGE_HISTORY_UNAVAILABLE instead
// of dropping them silently. No revision means there is no history to read,
// which is not a failure (prepareSource already reports E_NO_GIT_HEAD).
func fileChangesWithRelations(ctx context.Context, repo, revision, repoKey string, files []FileRecord, captured ...*capturedFileCochanges) ([]RelationRecord, error) {
	if revision == "" {
		return nil, nil
	}
	var cochanges []gitutil.FileCochange
	if len(captured) > 0 && captured[0] != nil {
		if captured[0].unavailable {
			reason := captured[0].reason
			if reason == "" {
				reason = "git history was unavailable when the records cache transaction began"
			}
			return nil, errors.New(reason)
		}
		cochanges = captured[0].pairs
	} else {
		var err error
		cochanges, err = gitutil.FileCochanges(ctx, repo, revision, 256)
		if err != nil {
			return nil, err
		}
	}
	if len(cochanges) == 0 {
		return nil, nil
	}
	known := map[string]bool{}
	for _, file := range files {
		known[file.Path] = true
	}
	var relations []RelationRecord
	for _, pair := range cochanges {
		if !known[pair.Left] || !known[pair.Right] {
			continue
		}
		confidence := 0.55
		if pair.Count >= 3 {
			confidence = 0.7
		}
		relations = append(relations, RelationRecord{
			RecordType:    "relation",
			FromID:        fileID(repoKey, pair.Left),
			ToID:          fileID(repoKey, pair.Right),
			Type:          "FILE_CHANGES_WITH",
			Confidence:    confidence,
			Reason:        fmt.Sprintf("files changed together in %d recent commits", pair.Count),
			RelationScope: "workspace",
			Resolution:    "git_history",
			TargetKind:    "file",
			Evidence: []Evidence{{
				Kind:   "git_log",
				Detail: fmt.Sprintf("%d commits", pair.Count),
			}},
			WarningCodes: []string{},
		})
	}
	return relations, nil
}

// CochangeHistoryUnavailableCode names the warning a snapshot carries when its
// FILE_CHANGES_WITH edges are missing because the history read failed.
const CochangeHistoryUnavailableCode = "W_COCHANGE_HISTORY_UNAVAILABLE"

// cochangeHistoryUnavailableWarning discloses that co-change edges were not
// collected. Without it, a snapshot whose history read failed (for example a
// partial clone whose history needs a missing blob for rename detection) is
// indistinguishable from one whose files never changed together.
func cochangeHistoryUnavailableWarning(err error) ProviderWarning {
	return ProviderWarning{
		Code:                 CochangeHistoryUnavailableCode,
		Severity:             "warning",
		EffectOnCompleteness: "git history could not be read, so this snapshot has no FILE_CHANGES_WITH (co-change) relations; an empty co-change answer means unknown, not uncoupled",
		Detail:               err.Error(),
	}
}

// overrideRelations derives OVERRIDES edges from resolved EXTENDS/IMPLEMENTS
// relations: a method on the subtype that shares a name with a method on the
// resolved supertype overrides it. It only fires when both the supertype and
// its methods are known local symbols, so external base classes never produce
// guessed overrides.
// overrideRelations is polled every stopPollStride inheritance edges, like
// the other bounded scans in this package: the caller's shouldStop check
// above only ran BEFORE this call, so a large class hierarchy -- many
// EXTENDS/IMPLEMENTS edges, each sorting its subtype's whole method set --
// kept consuming CPU and memory after a cancellation until the entire slice
// was materialized and returned.
func overrideRelations(relations []RelationRecord, methodsByContainer map[string]map[string]SymbolRecord, stop func() bool) []RelationRecord {
	var overrides []RelationRecord
	for i, relation := range relations {
		if i%stopPollStride == 0 && stopped(stop) {
			return overrides
		}
		if relation.Type != "EXTENDS" && relation.Type != "IMPLEMENTS" {
			continue
		}
		if relation.TargetKind != "symbol" {
			continue
		}
		subMethods := methodsByContainer[relation.FromID]
		superMethods := methodsByContainer[relation.ToID]
		if len(subMethods) == 0 || len(superMethods) == 0 {
			continue
		}
		for _, name := range sortedKeysOf(subMethods) {
			subMethod := subMethods[name]
			superMethod, ok := superMethods[name]
			if !ok || superMethod.ID == subMethod.ID {
				continue
			}
			overrides = append(overrides, RelationRecord{
				RecordType:    "relation",
				FromID:        subMethod.ID,
				ToID:          superMethod.ID,
				Type:          "OVERRIDES",
				Confidence:    0.85,
				Reason:        "method shares a name with a method on a resolved supertype",
				RelationScope: "module",
				Resolution:    "exact",
				TargetKind:    "symbol",
				Evidence: []Evidence{{
					Kind:      "method_declaration",
					FilePath:  subMethod.FilePath,
					StartLine: subMethod.StartLine,
					EndLine:   subMethod.EndLine,
					Detail:    name,
				}},
				WarningCodes: []string{},
			})
		}
	}
	return overrides
}

func firstTypeLikeNamed(records []SymbolRecord, name string) (SymbolRecord, bool) {
	for _, symbol := range records {
		if symbol.Name == name && typeLikeKind(symbol.Kind) {
			return symbol, true
		}
	}
	return SymbolRecord{}, false
}

// pathProximityRank scores how close a candidate declaration is to the site that
// references it. Lower is nearer:
//
//	0            the same file
//	1            the same directory — a Go package IS a directory, and a Go
//	             module routinely reuses one type name across sibling packages
//	             (prometheus declares 14 `Discovery` types with a `refresh`
//	             method, one per discovery/<provider>/), so "same package" is the
//	             decisive tier for receiver-method resolution
//	2 + n        a shared module-path prefix, n = the number of path segments
//	             that separate the two directories; a nearer sibling package wins
//	             over a distant one
//
// Callers keep input order for equal ranks, so an unscoped tie still falls back
// to whatever the previous first-match behaviour picked.
func pathProximityRank(candidateFile, siteFile string) int {
	candidate := filepath.ToSlash(candidateFile)
	site := filepath.ToSlash(siteFile)
	if candidate == site {
		return 0
	}
	candidateDir := path.Dir(candidate)
	siteDir := path.Dir(site)
	if candidateDir == siteDir {
		return 1
	}
	candidateSegments := strings.Split(candidateDir, "/")
	siteSegments := strings.Split(siteDir, "/")
	shared := 0
	for shared < len(candidateSegments) && shared < len(siteSegments) && candidateSegments[shared] == siteSegments[shared] {
		shared++
	}
	return 2 + (len(candidateSegments) - shared) + (len(siteSegments) - shared)
}

// nearestToSite picks the candidate whose declaration lives closest to the
// referencing file, by pathProximityRank. Selection is stable: equal-rank
// candidates keep the order the caller supplied, which is snapshot-deterministic,
// so this only ever changes which of several equally-named declarations wins —
// never whether one is found.
func nearestToSite(candidates []SymbolRecord, siteFile string) (SymbolRecord, bool) {
	if len(candidates) == 0 {
		return SymbolRecord{}, false
	}
	best := candidates[0]
	bestRank := pathProximityRank(best.FilePath, siteFile)
	for _, candidate := range candidates[1:] {
		if rank := pathProximityRank(candidate.FilePath, siteFile); rank < bestRank {
			best, bestRank = candidate, rank
		}
	}
	return best, true
}

// firstTypeLikeNamedPreferFile resolves a type name to a symbol, preferring a
// declaration in the given file before falling back to the first global match.
// Same-file preference matters when a repo vendors a mirror copy of its sources
// (e.g. a Deno build alongside src/): without it a class-qualified call could
// bind to the twin in the wrong file.
// enclosingTypeShortName extracts the short name of a symbol's enclosing
// type from its container ID (".../class:Outer.Inner" -> "Inner").
func enclosingTypeShortName(from SymbolRecord) string {
	id := from.ContainerID
	if idx := strings.LastIndex(id, ":"); idx >= 0 {
		id = id[idx+1:]
	}
	if idx := strings.LastIndex(id, "."); idx >= 0 {
		id = id[idx+1:]
	}
	return id
}

// typeLikeNamedWithMethod resolves a type name to the declaration that
// actually defines the called method. C# partial classes declare the same
// type in several files, and the lexically-first declaration may not hold
// the method (roslyn's Contract.InterpolatedStringHandlers.cs sorts before
// Contract.cs, which defines ThrowIfFalse); probing only the first
// candidate dropped every such static call. Preference order: a same-file
// declaration defining the method, the nearest-package declaration defining it
// (directly or up its supertype chain), then the plain prefer-file lookup.
//
// Package scoping is what keeps this honest across a module that reuses one type
// name per sibling package: before it, `d.refresh(ctx)` in
// discovery/puppetdb/puppetdb_test.go bound to discovery/azure's identically
// named Discovery.refresh purely because azure sorted first.
func typeLikeNamedWithMethod(records []SymbolRecord, name, file, method string, methodsByContainer map[string]map[string]SymbolRecord, superContainerByID map[string]string) (SymbolRecord, bool) {
	var withMethod []SymbolRecord
	for _, symbol := range records {
		if symbol.Name != name || !typeLikeKind(symbol.Kind) {
			continue
		}
		if _, _, ok := lookupMethodUpChain(symbol.ID, method, methodsByContainer, superContainerByID); ok {
			withMethod = append(withMethod, symbol)
		}
	}
	if len(withMethod) > 0 {
		return nearestToSite(withMethod, file)
	}
	return firstTypeLikeNamedPreferFile(records, name, file)
}

// firstTypeLikeNamedPreferFile resolves a type name to a declaration, preferring
// the referencing file, then the nearest package (see pathProximityRank), and
// only then the first global match.
func firstTypeLikeNamedPreferFile(records []SymbolRecord, name, file string) (SymbolRecord, bool) {
	var named []SymbolRecord
	for _, symbol := range records {
		if symbol.Name == name && typeLikeKind(symbol.Kind) {
			named = append(named, symbol)
		}
	}
	return nearestToSite(named, file)
}

func minFloat(a, b float64) float64 {
	if a < b {
		return a
	}
	return b
}

// recordIndexes builds id lookups for file and symbol records. stop is polled
// every stopPollStride symbols (mirroring parser.go's cadence): this whole-
// corpus pass runs BEFORE relation generation even starts, so on a large
// full-profile snapshot a deadline expiring here previously went unnoticed
// until relationsShouldStop was next consulted in forEachRelation, charging
// the entire indexing pass to the overshoot. A stopped pass returns whatever
// it has indexed so far — every downstream lookup (boundarySourceLocation,
// externalRecordFor) already treats a missing id as "no evidence available"
// rather than an error, so a partial index only degrades evidence richness,
// never correctness.
//
// The file and symbol slices are complete before this pass. Borrow their
// entries rather than copying each full record into the evidence lookup.
// Container resolution may update ContainerID before parallel reads begin,
// but no boundary source field changes.
func recordIndexes(files []FileRecord, recordsByFile map[string][]SymbolRecord, stop func() bool) (map[string]*SymbolRecord, map[string]*FileRecord) {
	filesByID := make(map[string]*FileRecord, len(files))
	for i := range files {
		if i%stopPollStride == 0 && stopped(stop) {
			return map[string]*SymbolRecord{}, filesByID
		}
		filesByID[files[i].ID] = &files[i]
	}
	symbolsByID := map[string]*SymbolRecord{}
	count := 0
	for _, records := range recordsByFile {
		for i := range records {
			if count%stopPollStride == 0 && stopped(stop) {
				return symbolsByID, filesByID
			}
			count++
			symbolsByID[records[i].ID] = &records[i]
		}
	}
	return symbolsByID, filesByID
}

// externalRecordFor builds the external endpoint record implied by one relation
// endpoint id, attaching a boundary source location when the relation provides
// one.
func externalRecordFor(relation RelationRecord, id string, symbolsByID map[string]*SymbolRecord, filesByID map[string]*FileRecord, compact rustBoundaryIndex) ExternalRecord {
	kind, value := externalParts(id)
	record := ExternalRecord{RecordType: "external", ID: id, Kind: kind, Value: value, External: true}
	if source, ok := boundarySourceLocation(relation, id, symbolsByID, filesByID, compact); ok {
		record.FilePath = source.FilePath
		record.StartLine = source.StartLine
		record.EndLine = source.EndLine
		record.Signature = source.Signature
		record.Language = source.Language
		record.External = false
		record.SourceSymbol = source.SourceSymbol
		record.SourceDetails = relation.Reason
	}
	return record
}

// mergeExternalRecord keeps the best record per id: a source-located record
// wins over a bare external endpoint.
func mergeExternalRecord(seen map[string]ExternalRecord, record ExternalRecord) {
	if existing, ok := seen[record.ID]; ok && existing.FilePath != "" {
		return
	}
	seen[record.ID] = record
}

type boundarySource struct {
	FilePath     string
	StartLine    int
	EndLine      int
	Signature    string
	Language     string
	SourceSymbol string
}

func boundarySourceLocation(relation RelationRecord, externalID string, symbolsByID map[string]*SymbolRecord, filesByID map[string]*FileRecord, compact rustBoundaryIndex) (boundarySource, bool) {
	if !isBoundaryRelation(relation.Type) {
		return boundarySource{}, false
	}
	sourceID := relation.FromID
	if sourceID == externalID {
		sourceID = relation.ToID
	}
	if compact != nil {
		if source, ok := compact.lookup(sourceID); ok {
			return source, true
		}
	}
	if symbol, ok := symbolsByID[sourceID]; ok {
		return symbolBoundarySource(symbol), true
	}
	if file, ok := filesByID[sourceID]; ok {
		return boundarySource{
			FilePath:  file.Path,
			StartLine: 1,
			EndLine:   1,
			Signature: file.Path,
			Language:  file.Language,
		}, true
	}
	return boundarySource{}, false
}

func isBoundaryRelation(relationType string) bool {
	switch relationType {
	case "HANDLES_ROUTE", "HANDLES_GRPC", "HANDLES_GRAPHQL", "HANDLES_TRPC", "HTTP_CALLS", "EMITS", "LISTENS_ON", "CONFIGURES":
		return true
	default:
		return false
	}
}

func externalParts(id string) (string, string) {
	rest := strings.TrimPrefix(id, "external:")
	kind, value, ok := strings.Cut(rest, ":")
	if !ok {
		return "unknown", rest
	}
	return kind, value
}

// sourceOptions are the listing and reading bounds openSource enforces.
type sourceOptions struct {
	indexReaders int
	ignoreFiles  []string
	includeFiles []string
	cachePolicy  *capturedIgnorePolicy
	// maxReadBytes caps how large a file the content reader will materialize.
	// Zero or negative removes the cap.
	maxReadBytes int
	// maxFiles caps how many paths the listing returns. Zero uses the provider
	// default; negative removes the cap.
	maxFiles int
	// trackRepoIgnored opts into building a real repoIgnoreLedger. See
	// ProviderSnapshotOptions.trackRepoIgnored for why this defaults to off.
	trackRepoIgnored bool
	searchInventory  *committedSearchInventory
}

// openedSource is what openSource resolves: the file list, the per-file readers,
// the oversize registry that explains refused reads, a closer, and any
// listing-level warnings.
type openedSource struct {
	workspace  workspaceCheckoutPolicies
	checkouts  []Checkout
	paths      []string
	emptyFiles map[string]bool // only paths the listing proved empty
	read       contentReader
	readPrefix prefixReader
	oversize   oversizeReader
	ignores    ignoreMatcher
	// prime deterministically admits the final filtered committed-tree paths
	// to any shared bounded metadata reader before parallel workers start.
	prime    func([]string) error
	close    func() error
	warnings []ProviderWarning
	// repoIgnored reports what the REPOSITORY's own ignore files removed from the
	// listing Git produced, or nil when they removed nothing. See RepoIgnoreReport.
	repoIgnored *RepoIgnoreReport
	// worktreeMounts are the mount points a working-tree listing skipped. The
	// readers above already refuse them; see refuseWorktreeMountReads.
	worktreeMounts []string
	// aliases maps a committed symlink to the listed regular file it names.
	aliases map[string]string
	// skipped are the committed paths the listing left out without a parse
	// diagnostic: submodules, symlinks and the built-in directory rule.
	skipped []SkippedPath
}

// openSource lists the repository's files and returns a per-file content reader
// that fetches one file at a time from an exact committed revision (when
// non-empty) or the working tree, so the snapshot never holds all source
// content in memory.
//
// Two bounds make that claim true rather than aspirational. Reads are capped at
// sourceOptions.maxReadBytes: a file above the cap is never materialized (it
// costs its own size twice — the byte slice plus the string conversion — and the
// snapshot cannot parse it anyway), and is instead recorded in the oversize
// registry from a streamed digest. Listings are capped at
// sourceOptions.maxFiles, with a W_FILE_LIMIT warning when that truncates.
func openSource(ctx context.Context, repo, committedRevision string, options sourceOptions) (openedSource, error) {
	maxReadBytes := int64(options.maxReadBytes)
	emptyFiles := make(map[string]bool)
	if committedRevision != "" {
		var ignores ignoreMatcher
		var err error
		if options.cachePolicy != nil {
			if err = options.cachePolicy.validate(repo, options.ignoreFiles, options.includeFiles); err == nil {
				ignores, err = options.cachePolicy.matcher()
			}
		} else {
			ignores, err = loadExplicitIgnoreMatcher(repo, options.ignoreFiles, options.includeFiles)
		}
		if err != nil {
			return openedSource{}, err
		}
		// Regular files only. A tracked symlink is a blob whose content is its
		// target path, so listing one as source hands that path to a parser as
		// if it were code; the worktree branch below already refuses them.
		paths, links, err := gitutil.ListTreeFiles(ctx, repo, committedRevision, emptyFiles)
		if err != nil {
			return openedSource{}, err
		}
		// Preserve the unfiltered tree for negative manifest probes, including
		// excluded manifests and symlinks. The filtered paths below are mutated.
		var listed map[string]bool
		if options.indexReaders > 0 || options.searchInventory != nil {
			listed = make(map[string]bool, len(paths)+len(links))
			for _, p := range paths {
				listed[p] = true
			}
			for _, link := range links {
				listed[link.Path] = true
			}
		}
		vendorRules, err := headVendorIgnoreRules(ctx, repo, committedRevision, paths, ignores)
		if err != nil {
			return openedSource{}, err
		}
		ignores.nested = vendorRules.byDir
		ignores.badPatterns = append(ignores.badPatterns, vendorRules.base.badPatterns...)
		var skipped []SkippedPath
		// The caller's --ignore-file and --include-file rules can spare a
		// vendored path as well as the committed .gitignore files can.
		vendored := anyReincludes{vendorRules, ignores}
		paths, skipped = filterVendoredPathsRecording(paths, vendored, ignores, skipped)
		// Every path in a committed-tree listing is tracked by construction, so
		// anything the ignore rules drop here is source Git itself would show the
		// reader. That is precisely the set worth disclosing. A nil ledger (every
		// caller but search) makes every method below a no-op: see
		// trackRepoIgnored.
		var ledger *repoIgnoreLedger
		if options.trackRepoIgnored {
			ledger = &repoIgnoreLedger{listingLimit: resolveMaxSourceFiles(options.maxFiles)}
		}
		paths = filterIgnoredPaths(paths, ignores, ledger)
		paths, capWarnings := capSourceFiles(paths, options.maxFiles)
		warnings := ignores.withPolicyWarnings(capWarnings)
		treePathPrefix, err := gitutil.RepoPrefix(ctx, repo)
		if err != nil {
			return openedSource{}, err
		}
		if options.searchInventory != nil {
			*options.searchInventory = committedSearchInventory{paths: listed, atRoot: treePathPrefix == ""}
		}
		batch, err := gitutil.NewBatchFileReader(ctx, repo, committedRevision)
		if err != nil {
			return openedSource{}, err
		}
		batch.SetMaxBytes(maxReadBytes)
		limited := gitutil.NewLimitedFileReader(ctx, repo, committedRevision, maxReadBytes)
		// The oversize registry for the paths the batch reader cannot carry.
		// batch.OversizeBlob only knows blobs that streamed past IT, so a
		// refusal in the line-unsafe fallback below has to be recorded here or the
		// file has no record at all and the snapshot drops it for being NAMED
		// with a newline.
		fallback := newFallbackOversizeRegistry(repo, committedRevision, maxReadBytes)
		// Each cat-file stream serializes request/response pairs. Distribute
		// the ordered inventory across bounded readers of the same revision.
		// Always take oversized metadata from the reader that read the path.
		batches := []*gitutil.BatchFileReader{batch}
		var shard map[string]int
		if count := min(options.indexReaders, len(paths)/256); count > 1 {
			extra := make([]*gitutil.BatchFileReader, count-1)
			var start sync.WaitGroup
			for i := range extra {
				start.Go(func() { extra[i], _ = gitutil.NewBatchFileReader(ctx, repo, committedRevision) })
			}
			start.Wait()
			for _, other := range extra {
				if other != nil {
					other.SetMaxBytes(maxReadBytes)
					batches = append(batches, other)
				}
			}
		}
		if len(batches) > 1 {
			shard = make(map[string]int, len(paths))
			for i, p := range paths {
				shard[p] = i % len(batches)
			}
		}
		for _, reader := range batches {
			reader.SetOversizePrefixSelector(func(path string) bool {
				_, known := fallback.route.forPath(path)
				return !known
			})
		}
		read := func(path string) (string, bool) {
			if listed != nil && !listed[path] && gitutil.IsCanonicalGitTreePath(path) {
				return "", false
			}
			if !batch.IsPathSafe(path) {
				// The batch protocol is line based, so a newline-bearing Git
				// path needs the exact-object bounded reader. Sharing it across
				// files also shares its component cache and process allowance.
				// The ceiling is passed DOWN rather than applied to the returned string: this
				// fallback is selected by the file's NAME, which the repository
				// under analysis chooses, so an unbounded read here would let
				// any repository opt one blob out of the cap that makes this
				// reader's memory claim true.
				result, err := limited.ReadFile(treePathPrefix + path)
				if err != nil {
					return "", false
				}
				if result.Status != gitutil.LimitedFileContent {
					// An oversize refusal has to leave the same trace the batch reader
					// leaves, or processProviderFile cannot tell a file it
					// declined from one it could not read: the file record is
					// dropped, the warning becomes an error-severity
					// E_FILE_READ, and completeness falls to degraded.
					// LimitedFileReader gives the exact size without reading, but
					// the digest MaxParseBytes promises is still owed — noted here and
					// resolved lazily below. An absent path records nothing.
					if result.Status == gitutil.LimitedFileOversize {
						fallback.note(path)
					}
					return "", false
				}
				return result.Content, true
			}
			content, ok, err := batches[shard[path]].ReadFile(path)
			if err != nil || !ok {
				return "", false
			}
			return content, true
		}
		oversize := func(path string) (oversizeFile, bool) {
			if over, ok := fallback.lookup(ctx, path); ok {
				return over, true
			}
			blob, ok := batches[shard[path]].TakeOversizeBlob(path)
			if !ok {
				return oversizeFile{}, false
			}
			return oversizeFile{Bytes: blob.Bytes, Hash: blob.Hash, Lines: blob.Lines, Prefix: blob.Prefix}, true
		}
		// Git blob reads are all-or-nothing, so the HEAD-tree prefix reader
		// fetches the blob and truncates.
		readPrefix := func(path string, limit int) (string, bool) {
			content, ok := read(path)
			if !ok {
				return "", false
			}
			if limit >= 0 && len(content) > limit {
				content = content[:limit]
			}
			return content, true
		}
		closeReaders := func() error {
			err := limited.Close()
			for _, reader := range batches {
				err = errors.Join(err, reader.Close())
			}
			return err
		}
		aliases, skipped := resolveTreeLinks(links, paths, ignores, vendored, read, skipped)
		prime := func(paths []string) error {
			var unsafeTreePaths []string
			for _, path := range paths {
				if batch.IsPathSafe(path) {
					continue
				}
				// Priming asks Git for the size of every line-unsafe blob.
				// Its listing already settled that for empty inputs. Keep
				// recognised sources in the batch for the normal read path.
				if emptyFiles[path] {
					if _, known := fallback.route.forPath(path); !known {
						continue
					}
				}
				treePath := treePathPrefix + path
				if gitutil.IsCanonicalGitTreePath(treePath) {
					unsafeTreePaths = append(unsafeTreePaths, treePath)
				}
			}
			return limited.Prime(unsafeTreePaths)
		}
		return openedSource{
			paths:       paths,
			emptyFiles:  emptyFiles,
			read:        read,
			readPrefix:  readPrefix,
			oversize:    oversize,
			ignores:     ignores,
			prime:       prime,
			close:       closeReaders,
			warnings:    warnings,
			repoIgnored: ledger.report(),
			aliases:     aliases,
			skipped:     skipped,
		}, nil
	}
	ignores, err := loadWorktreeIgnoreMatcher(repo, options.ignoreFiles, options.includeFiles)
	if err != nil {
		return openedSource{}, err
	}
	// A nil ledger (every caller but search) makes every method below a
	// no-op, including the pruned-directory walk that would otherwise descend
	// into an ignored tree just to produce a report nobody reads: see
	// trackRepoIgnored.
	var worktreeLedger *repoIgnoreLedger
	if options.trackRepoIgnored {
		worktreeLedger = &repoIgnoreLedger{listingLimit: resolveMaxSourceFiles(options.maxFiles)}
	}
	info := worktreeListingInfo{empty: emptyFiles}
	paths, sweepWarnings, mounts, err := worktreeSourceListing(ctx, repo, &ignores, len(options.includeFiles) > 0, worktreeLedger, &info)
	if err != nil {
		return openedSource{}, err
	}
	skipped := info.skipped
	for _, link := range info.gitlinks {
		if !ignores.Ignored(link, true) {
			skipped = append(skipped, SkippedPath{Path: link, Reason: SkipSubmodule, Detail: "submodule contents are not part of the parent worktree"})
		}
	}
	paths, warnings := capSourceFiles(paths, options.maxFiles)
	// An incomplete `.git` pointer sweep changes what the listing MEANS — the
	// exclusions below it are wider than a complete sweep's — so it is reported
	// beside the file-limit warning rather than inferred from a short listing.
	warnings = ignores.withPolicyWarnings(append(warnings, sweepWarnings...))
	// One os.Root for the lifetime of this source makes the repository boundary
	// structural. Joining a path onto repo and checking the result with os.Lstat
	// bounds only the final component: an intermediate symlinked directory is
	// followed, and filepath.Join normalizes a leading "../" into a path above the
	// root before the check ever runs. The paths reaching these readers are not all
	// listing output — jsLocalImportCandidates derives candidates from an import
	// specifier written in a repository file, so "../../secret.env" arrives here as
	// "../secret.env" — which is why the confinement cannot be left as a property of
	// the callers.
	//
	// The root is opened once rather than per read: os.Root methods are
	// goroutine-safe (provider_parallel.go drives these closures concurrently), and
	// the per-file cost is unchanged because root.Lstat and root.Open are the same
	// two syscalls, resolved relative to the root's descriptor.
	//
	// Containment is not all this changes. os.Root resolves every component inside
	// the root, so a listed path that reached its file THROUGH a symlinked directory
	// is now refused unless that link resolves within the repository: an
	// intermediate link pointing outside is refused (the escape being closed), and
	// so is an absolute link target even when it points back inside the repository,
	// because os.Root will not rebase an absolute path onto itself. filepath.Join
	// plus os.Lstat followed both, so both used to yield content. A relative link
	// that resolves within the repository is still followed, and is the only one of
	// the three that behaves as before.
	//
	// The listing can hold such a path: it comes from `git ls-files --cached`
	// (gitutil.ListWorktreeFiles), so a directory tracked in the index but replaced
	// on disk by a symlink still lists the files under it. Each one is now omitted
	// from the snapshot with an error-severity E_FILE_READ partial failure
	// (provider_parallel.go:119-125) where it previously contributed symbols and
	// relations, which also drops the snapshot's completeness_level to "unsafe".
	// filepath.WalkDir, the fallback listing, never descends a symlinked directory
	// and so cannot produce the path at all.
	root, err := os.OpenRoot(repo)
	if err != nil {
		if !errors.Is(err, fs.ErrPermission) {
			return openedSource{}, err
		}
		// A rootless reader cannot prove repository identity across concurrent
		// pathname replacement. Keep the source shape so this defensive branch
		// reports per-file read failures, but make every content read fail closed.
		// The listing preflight already refuses a persistently execute-only root;
		// this branch covers permissions changing between listing and reading.
		// The listing above already ran the ignore rules and filled the ledger,
		// so the disclosure is owed on this branch exactly as on the one below.
		// Losing it here would make an unreadable repository root the one place a
		// repo-controlled exclusion goes unreported, which is the silence this
		// report exists to close.
		confined := openManuallyConfinedWorktreeSource(repo, paths, ignores, warnings, maxReadBytes)
		confined.emptyFiles = emptyFiles
		confined.workspace = info.workspace
		confined.skipped = skipped
		confined.repoIgnored = worktreeLedger.report()
		return refuseWorktreeMountReads(confined, mounts), nil
	}
	// Taken once, from the descriptor os.OpenRoot just pinned, and consulted by
	// every fallback read below. See pinnedRootIdentity.
	pinned := pinnedRootIdentity(root)
	registry := newOversizeRegistry(root, repo)
	read := func(path string) (string, bool) {
		name := filepath.FromSlash(path)
		// Lstat before Open keeps the previous refusal of a symlinked final
		// component: Root.Lstat does not traverse the link, and Root.Open would not
		// leave the root anyway. The paths os.Root additionally refuses — those
		// resolved through a symlinked directory it cannot resolve within the root —
		// are described above the root.
		info, err := root.Lstat(name)
		if err != nil {
			// os.Root's own resolution refused this path outright — a symlink
			// chain over its hardcoded 8-hop limit, or an intermediate
			// symlink with an absolute target, are the two shapes that reach
			// here despite resolving to a location inside the repository. See
			// readFallback: it re-verifies containment on the DESTINATION, so
			// a path that genuinely escapes is refused there exactly as it is
			// refused here.
			return readFallback(pinned, repo, path, maxReadBytes, func(size int64) { registry.note(path, size) })
		}
		if info.Mode()&fs.ModeSymlink != 0 || !info.Mode().IsRegular() {
			return "", false
		}
		if maxReadBytes > 0 && info.Size() > maxReadBytes {
			registry.note(path, info.Size())
			return "", false
		}
		file, err := openRootBoundedRegularFile(root, name)
		if err != nil {
			return readFallback(pinned, repo, path, maxReadBytes, func(size int64) { registry.note(path, size) })
		}
		defer file.Close()
		opened, err := file.Stat()
		if err != nil || !opened.Mode().IsRegular() || !os.SameFile(info, opened) {
			return "", false
		}
		content, err := io.ReadAll(file)
		if err != nil {
			return "", false
		}
		return string(content), true
	}
	readPrefix := func(path string, limit int) (string, bool) {
		name := filepath.FromSlash(path)
		info, err := root.Lstat(name)
		if err != nil {
			return readPrefixFallback(pinned, repo, path, limit)
		}
		if info.Mode()&fs.ModeSymlink != 0 || !info.Mode().IsRegular() {
			return "", false
		}
		file, err := openRootBoundedRegularFile(root, name)
		if err != nil {
			return readPrefixFallback(pinned, repo, path, limit)
		}
		defer file.Close()
		opened, err := file.Stat()
		if err != nil || !opened.Mode().IsRegular() || !os.SameFile(info, opened) {
			return "", false
		}
		return readFilePrefix(file, limit)
	}
	closeSource := root.Close
	if len(mounts) > 0 {
		var closeFiles func() error
		read, readPrefix, closeFiles, err = mountRefusingWorktreeReaders(repo, pinned, maxReadBytes, registry)
		if err != nil {
			_ = root.Close()
			return openedSource{}, err
		}
		closeSource = func() error { return errors.Join(closeFiles(), root.Close()) }
	}
	return refuseWorktreeMountReads(openedSource{
		workspace:  info.workspace,
		paths:      paths,
		emptyFiles: emptyFiles,
		read:       read,
		readPrefix: readPrefix,
		oversize:   registry.lookup,
		ignores:    ignores,
		// This field was nil while the working-tree reader held no handle. The root
		// outlives every closure above, so the caller that closes the source is what
		// releases it; every consumer already guards for a nil closer.
		close:       closeSource,
		warnings:    warnings,
		repoIgnored: worktreeLedger.report(),
		skipped:     skipped,
	}, mounts), nil
}

func readFilePrefix(file *os.File, limit int) (string, bool) {
	buf := make([]byte, limit)
	n, err := io.ReadFull(file, buf)
	if err != nil && err != io.EOF && err != io.ErrUnexpectedEOF {
		return "", false
	}
	return string(buf[:n]), true
}

// mountRefusingWorktreeReaders replaces a worktree source's readers once its
// listing skipped a mount point. Every read opens its file through
// sweepDirectoryRoot.OpenFile, which refuses `..`, every symlink and every
// mount crossing as part of the open itself. A check made before the open would
// not be enough: a listed directory replaced by a link into a skipped mount
// point after the listing would pass it, and even a Root.Lstat of the path
// would look the file up through that link. Nothing falls back to a reader that
// follows links, and the size cap and regular-file check run on the opened
// descriptor. The oversize digest opens the same way.
//
// So while a mount point is skipped, a path that reaches its file through a
// symlinked directory is unreadable. The listing never follows one, so only
// by-name reads (an import specifier) can name such a path.
//
// The repository is reopened by its resolved absolute name, which the mount
// table check needs, so the reopened root must be the directory pinned (the
// one the source's os.Root holds) and on the anchor's device. A repository
// path repointed in between fails the source instead of reading elsewhere.
func mountRefusingWorktreeReaders(repo string, pinned fs.FileInfo, maxReadBytes int64, registry *oversizeRegistry) (
	read func(string) (string, bool), readPrefix func(string, int) (string, bool), closeFiles func() error, err error,
) {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return nil, nil, nil, err
	}
	anchor, resolvedRepo, err := newPathTraversalAnchor(repoAbs, repoAbs)
	if err != nil {
		return nil, nil, nil, err
	}
	root, err := newSweepDirectoryRoot(resolvedRepo)
	if err != nil {
		return nil, nil, nil, err
	}
	held, err := root.Stat()
	if err != nil || pinned == nil || !os.SameFile(held, pinned) || !anchor.allows(held) {
		_ = root.Close()
		return nil, nil, nil, errors.Join(
			fmt.Errorf("%w: the worktree root changed while it was being opened", errSymlinkChainOffVolume), err)
	}
	open := func(path string) (*os.File, fs.FileInfo, error) {
		file, err := root.OpenFile(anchor, path)
		if err != nil {
			return nil, nil, err
		}
		info, err := file.Stat()
		if err != nil || !info.Mode().IsRegular() {
			_ = file.Close()
			return nil, nil, errors.Join(fs.ErrInvalid, err)
		}
		return file, info, nil
	}
	registry.open = open
	read = func(path string) (string, bool) {
		file, info, err := open(path)
		if err != nil {
			return "", false
		}
		defer file.Close()
		if maxReadBytes > 0 && info.Size() > maxReadBytes {
			registry.note(path, info.Size())
			return "", false
		}
		content, err := io.ReadAll(file)
		if err != nil {
			return "", false
		}
		return string(content), true
	}
	readPrefix = func(path string, limit int) (string, bool) {
		file, _, err := open(path)
		if err != nil {
			return "", false
		}
		defer file.Close()
		return readFilePrefix(file, limit)
	}
	return read, readPrefix, root.Close, nil
}

// refuseWorktreeMountReads keeps a worktree source's readers out of the mount
// points its listing skipped. No listed path is at or below one, but readers
// are also asked for paths by name: an import specifier can name one, and a
// whole-tree Git grep can return one. Matching folds case and Unicode
// normalization like the mount guard's rejections, so an alias a folding
// filesystem would resolve into the mount is refused too. This check is by
// name only and does no I/O; a spelling that reaches a mount point through a
// symlinked directory is refused by the readers' own open (see
// mountRefusingWorktreeReaders).
//
// The mount points are kept on the source so search can keep Git's
// working-tree grep, which reads tracked paths wherever they are mounted, out of
// them as well.
func refuseWorktreeMountReads(opened openedSource, mounts []string) openedSource {
	if len(mounts) == 0 {
		return opened
	}
	opened = guardSourceReads(opened, skippedMountMatcher(mounts))
	opened.worktreeMounts = append([]string(nil), mounts...)
	return opened
}

// skippedMountMatcher reports whether a repo-relative path is, or is beneath,
// one of mounts. Matching folds case and Unicode normalization like the mount
// guard's rejections, so an alias a folding filesystem would resolve into a
// mount matches too. It does no I/O.
func skippedMountMatcher(mounts []string) func(string) bool {
	keys := make([]string, 0, len(mounts))
	for _, mount := range mounts {
		keys = append(keys, mountPathKey(filepath.FromSlash(mount)))
	}
	return func(rel string) bool {
		key := mountPathKey(filepath.FromSlash(rel))
		for _, mount := range keys {
			if mountPathContainsExact(mount, key) {
				return true
			}
		}
		return false
	}
}

// guardSourceReads makes both of opened's readers answer "unreadable" for every
// path refused names, without consulting the reader underneath.
func guardSourceReads(opened openedSource, refused func(string) bool) openedSource {
	if read := opened.read; read != nil {
		opened.read = func(rel string) (string, bool) {
			if refused(rel) {
				return "", false
			}
			return read(rel)
		}
	}
	if readPrefix := opened.readPrefix; readPrefix != nil {
		opened.readPrefix = func(rel string, limit int) (string, bool) {
			if refused(rel) {
				return "", false
			}
			return readPrefix(rel, limit)
		}
	}
	return opened
}

// The fallback directory translation resolves the DIRECTORY portion of
// repo/relPath through every symlink it contains — repo itself included, so a
// repository reached through its own symlink does not make an in-repository
// file look external. The final component stays unresolved so the caller can
// still refuse a symlinked leaf, matching root.Lstat's own refusal.
//
// This exists because os.Root refuses two shapes of pointer that resolve to a
// location inside the repository just as validly as any other: a symlink
// chain longer than its hardcoded 8-hop limit (os.Root's rootMaxSymlinks;
// filepath.EvalSymlinks allows 255, in line with __POSIX_SYMLOOP_MAX's more
// common real-world value), and any symlink whose target is spelled as an
// absolute path, which os.Root refuses outright because it has no root-
// relative meaning to rebase onto — even when that absolute path names a real
// location this repository already owns. Both are refused by os.Root's own
// design, not by anything this package controls, so a path os.Root refuses is
// re-verified here on its DESTINATION before being treated as genuinely
// outside the repository: what determines whether a read leaks anything is
// where it ends up, not how many hops it took or how a symlink spelled its
// target.
//
// Resolution supplies only a repository-relative translation, never an open
// authority. containedRealDir re-enters through an identity-checked os.Root,
// so concurrent pathname changes either remain confined to that repository or
// make the descriptor-relative open fail.
// pinnedRootIdentity records WHICH directory a worktree source selected, so the
// fallback readers can refuse to answer from a different one.
//
// os.OpenRoot gives the ordinary reads a descriptor that no later rename can
// move. The fallback readers re-resolve the repository only to translate a
// special absolute or long-chain alias into a repository-relative path. Before
// reading, containedRealDir reopens that repository, compares the new descriptor
// to this identity, and descends only through the confined handle. root.Stat(".")
// is the only accepted source: a pathname FileInfo without a retained handle
// cannot resist replacement or inode-reuse ABA and therefore fails closed.
func pinnedRootIdentity(root *os.Root) fs.FileInfo {
	if root == nil {
		return nil
	}
	if info, err := root.Stat("."); err == nil {
		return info
	}
	return nil
}

// containedRealDirPath resolves relPath's parent and translates it into a path
// relative to the canonical repository. Neither returned name is a read
// authority: containedRealDir must open and identity-check realRepo, then open
// relDir through that confined descriptor.
func containedRealDirPath(repo, dir string) (realRepo, relDir string, ok bool) {
	realRepo, err := filepath.EvalSymlinks(repo)
	if err != nil {
		return "", "", false
	}
	realDir, err := filepath.EvalSymlinks(dir)
	if err != nil {
		return "", "", false
	}
	rel, err := filepath.Rel(realRepo, realDir)
	if err != nil || rel == ".." || strings.HasPrefix(rel, ".."+string(filepath.Separator)) {
		return "", "", false
	}
	return realRepo, rel, true
}

// containedRealDir pins the directory holding relPath's final component and
// returns a descriptor on it, so the caller opens the leaf RELATIVE to a handle
// rather than by re-resolving a validated pathname.
//
// Validating a name and then opening that name are two resolutions of the same
// string, and the filesystem can change between them. An in-repository directory
// renamed and replaced with a symlink in that window made the open follow the
// replacement outside the repository, with the containment check already passed
// -- the check said one thing and the read did another. A descriptor cannot be
// redirected that way: once opened it names an inode, and a later rename of the
// path it came from leaves the handle where it was.
//
// The canonical path is used only to obtain a repository-relative directory
// name. The repository itself is then opened and identity-checked by descriptor,
// and the child is opened through that confined root. A concurrent swap can
// select another in-repository object or make OpenRoot refuse, but it cannot
// redirect the returned handle outside the repository this source pinned.
//
// The caller closes the returned root.
func containedRealDir(pinned fs.FileInfo, repo, relPath string) (*os.Root, string, bool) {
	return containedRealDirWithOpen(pinned, repo, relPath, (*os.Root).OpenRoot)
}

func containedRealDirWithOpen(
	pinned fs.FileInfo,
	repo, relPath string,
	openDir func(*os.Root, string) (*os.Root, error),
) (*os.Root, string, bool) {
	dir, base := filepath.Split(filepath.Join(repo, filepath.FromSlash(relPath)))
	if pinned == nil || base == "" || base == "." || base == ".." {
		return nil, "", false
	}
	realRepo, relativeDir, ok := containedRealDirPath(repo, dir)
	if !ok {
		return nil, "", false
	}
	repoRoot, err := os.OpenRoot(realRepo)
	if err != nil {
		return nil, "", false
	}
	defer repoRoot.Close()
	openedRepoInfo, err := repoRoot.Stat(".")
	if err != nil || !os.SameFile(pinned, openedRepoInfo) {
		return nil, "", false
	}
	dirRoot, err := openDir(repoRoot, relativeDir)
	if err != nil {
		return nil, "", false
	}
	return dirRoot, base, true
}

// openContainedRegularFile is the one place the fallback readers turn a
// repository-relative path into an open file. Lstat and Open both go through the
// pinned directory handle, so the leaf cannot be a symlink and no component
// above it can be swapped between the check and the read.
func openContainedRegularFile(pinned fs.FileInfo, repo, relPath string) (*os.File, fs.FileInfo, bool) {
	dirRoot, base, ok := containedRealDir(pinned, repo, relPath)
	if !ok {
		return nil, nil, false
	}
	defer dirRoot.Close()
	info, err := dirRoot.Lstat(base)
	if err != nil || info.Mode()&fs.ModeSymlink != 0 || !info.Mode().IsRegular() {
		return nil, nil, false
	}
	file, err := dirRoot.Open(base)
	if err != nil {
		return nil, nil, false
	}
	// The size that governs the caller's bound is the one belonging to the OPEN
	// file, not to the earlier Lstat of the same name.
	opened, err := file.Stat()
	if err != nil || !opened.Mode().IsRegular() {
		_ = file.Close()
		return nil, nil, false
	}
	return file, opened, true
}

// readFallback reads relPath the way os.Root would have, had it not refused
// one of the two shapes the fallback-directory comment describes: it refuses a
// symlinked or non-regular final component exactly as the root.Lstat check
// above does, verifies containment on the resolved destination, and only then
// reads.
func readFallback(pinned fs.FileInfo, repo, relPath string, maxReadBytes int64, noteOversize func(int64)) (string, bool) {
	file, info, ok := openContainedRegularFile(pinned, repo, relPath)
	if !ok {
		return "", false
	}
	defer file.Close()
	if maxReadBytes > 0 && info.Size() > maxReadBytes {
		if noteOversize != nil {
			noteOversize(info.Size())
		}
		return "", false
	}
	content, err := io.ReadAll(file)
	if err != nil {
		return "", false
	}
	// A file that grew between the size check and the read is refused rather than
	// truncated: the bound is on what this reader may return, and half a file is
	// not a smaller answer, it is a wrong one.
	if maxReadBytes > 0 && int64(len(content)) > maxReadBytes {
		if noteOversize != nil {
			noteOversize(int64(len(content)))
		}
		return "", false
	}
	return string(content), true
}

// readPrefixFallback is readFallback's counterpart for a bounded prefix read.
func readPrefixFallback(pinned fs.FileInfo, repo, relPath string, limit int) (string, bool) {
	file, _, ok := openContainedRegularFile(pinned, repo, relPath)
	if !ok {
		return "", false
	}
	defer file.Close()
	buf := make([]byte, limit)
	n, err := io.ReadFull(file, buf)
	if err != nil && err != io.EOF && err != io.ErrUnexpectedEOF {
		return "", false
	}
	return string(buf[:n]), true
}

// openManuallyConfinedWorktreeSource builds a refusal-only worktree source for
// the defensive case where the repository root could not be held open. Without
// that descriptor, pathname identity cannot be trusted across concurrent
// replacement, so every content read fails closed.
func openManuallyConfinedWorktreeSource(repo string, paths []string, ignores ignoreMatcher, warnings []ProviderWarning, maxReadBytes int64) openedSource {
	var pinned fs.FileInfo
	registry := newOversizeRegistry(nil, repo)
	return openedSource{
		paths: paths,
		read: func(path string) (string, bool) {
			return readFallback(pinned, repo, path, maxReadBytes, func(size int64) { registry.note(path, size) })
		},
		readPrefix: func(path string, limit int) (string, bool) {
			return readPrefixFallback(pinned, repo, path, limit)
		},
		oversize: registry.lookup,
		ignores:  ignores,
		// No root descriptor was ever opened, so there is nothing to close;
		// every consumer already guards for a nil closer.
		close:    nil,
		warnings: warnings,
	}
}

// fallbackOversizeRegistry remembers the HEAD-tree paths the bounded line-unsafe
// fallback refused, and resolves each one's record at most once. It is the
// committed-revision counterpart of oversizeRegistry below, and defers for the
// same reason: resolving costs a streaming pass over the blob, and preselection
// only needs to know the file is out of reach, so paying that pass to answer a
// question nobody asked would trade a memory blow-up for an I/O one.
//
// A noted path is already known to be oversized from typed metadata, but its
// content hash and line count still require one streaming pass.
// gitutil.OversizeBlobAtRev computes those against the same ceiling; a path it
// cannot re-establish as oversized resolves to no record rather than being
// misreported.
type fallbackOversizeRegistry struct {
	route    languageRouter
	repo     string
	rev      string
	maxBytes int64
	mu       sync.Mutex
	pending  map[string]struct{}
	// resolved caches the answer, nil meaning "asked, and not oversized".
	resolved map[string]*oversizeFile
}

func newFallbackOversizeRegistry(repo, rev string, maxBytes int64) *fallbackOversizeRegistry {
	return &fallbackOversizeRegistry{
		route:    newLanguageRouter(),
		repo:     repo,
		rev:      rev,
		maxBytes: maxBytes,
		pending:  map[string]struct{}{},
		resolved: map[string]*oversizeFile{},
	}
}

// note records that the fallback refused path. Files are processed in parallel
// and the batch reader's own registry is private to it, so this keeps its lock.
func (r *fallbackOversizeRegistry) note(path string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if _, done := r.resolved[path]; done {
		return
	}
	r.pending[path] = struct{}{}
}

// lookup resolves a noted path to the record MaxParseBytes promises. The lock is
// not held across the git call; a concurrent duplicate would only recompute the
// same answer, because the revision it reads is immutable.
func (r *fallbackOversizeRegistry) lookup(ctx context.Context, path string) (oversizeFile, bool) {
	r.mu.Lock()
	record, done := r.resolved[path]
	if !done {
		_, done = r.pending[path]
		if !done {
			r.mu.Unlock()
			return oversizeFile{}, false
		}
		r.mu.Unlock()
		blob, over, err := gitutil.OversizeBlobAtRev(ctx, r.repo, r.rev, path, r.maxBytes)
		if err == nil && over {
			prefix := blob.Prefix
			if _, known := r.route.forPath(path); known {
				prefix = ""
			}
			record = &oversizeFile{Bytes: blob.Bytes, Hash: blob.Hash, Lines: blob.Lines, Prefix: prefix}
		}
		r.mu.Lock()
		stored := record
		if record != nil && record.Prefix != "" {
			cached := *record
			cached.Prefix = ""
			stored = &cached
		}
		r.resolved[path] = stored
		delete(r.pending, path)
	}
	r.mu.Unlock()
	if record == nil {
		return oversizeFile{}, false
	}
	return *record, true
}

// oversizeRegistry remembers the working-tree files the reader refused, and
// digests each one at most once. The digest is deferred until a caller actually
// asks: preselection only needs to know the file is out of reach, and paying a
// streaming pass over a multi-gigabyte file to answer a question nobody asked
// would trade the memory blow-up for an I/O one.
type oversizeRegistry struct {
	// root confines the deferred digest exactly as the reader that refused the file
	// was confined. The registry holds repository-relative paths only: an absolute
	// path resolved later would reintroduce the traversal the refusal just stopped,
	// one call after the reader declined to read the same file.
	//
	// root is nil when the source that created this registry never opened one
	// at all — see openManuallyConfinedWorktreeSource — in which case
	// digestContained goes straight to digestFallback.
	root *os.Root
	// repo backs digestFallback the same way it backs readFallback: the path
	// os.Root refused to resolve for the reader is re-verified here, on its
	// destination, before the deferred digest reads it.
	repo string
	// pinned is the identity of the directory this registry's source selected.
	// digestFallback re-resolves repo by name exactly as readFallback does, so it
	// needs the same guard against that name being repointed mid-scan.
	pinned fs.FileInfo
	// open, when set, is the only way the digest reaches a file: the source's
	// listing skipped a mount point, and its readers open through it too. See
	// mountRefusingWorktreeReaders.
	open    func(string) (*os.File, fs.FileInfo, error)
	mu      sync.Mutex
	pending map[string]oversizePending
	digests map[string]oversizeFile
}

type oversizePending struct {
	bytes int64
}

func newOversizeRegistry(root *os.Root, repo string) *oversizeRegistry {
	return &oversizeRegistry{
		root:    root,
		repo:    repo,
		pinned:  pinnedRootIdentity(root),
		pending: map[string]oversizePending{},
		digests: map[string]oversizeFile{},
	}
}

func (r *oversizeRegistry) note(path string, size int64) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if _, done := r.digests[path]; done {
		return
	}
	r.pending[path] = oversizePending{bytes: size}
}

// digestContained streams a refused file through the registry's root. It repeats
// the reader's Lstat check so a symlinked final component is refused here too,
// and streams rather than materializing because the file is over the read cap by
// definition.
//
// A path os.Root itself refused to resolve — or a registry that never opened a
// root at all — falls back to digestFallback, exactly as read/readPrefix do
// through readFallback/readPrefixFallback: the destination is re-verified as
// still inside the repository before the digest reads it.
func (r *oversizeRegistry) digestContained(path string) (filedigest.Digest, error) {
	if r.open != nil {
		file, _, err := r.open(path)
		if err != nil {
			return filedigest.Digest{}, err
		}
		defer file.Close()
		return filedigest.Stream(file)
	}
	if r.root == nil {
		return r.digestFallback(path)
	}
	name := filepath.FromSlash(path)
	info, err := r.root.Lstat(name)
	if err != nil {
		return r.digestFallback(path)
	}
	if info.Mode()&fs.ModeSymlink != 0 || !info.Mode().IsRegular() {
		return filedigest.Digest{}, fs.ErrInvalid
	}
	file, err := r.root.Open(name)
	if err != nil {
		return r.digestFallback(path)
	}
	defer file.Close()
	return filedigest.Stream(file)
}

// digestFallback streams a refused file's digest through the same containment
// check readFallback applies, for the destination os.Root's own resolution
// rules would not reach.
func (r *oversizeRegistry) digestFallback(path string) (filedigest.Digest, error) {
	file, _, ok := openContainedRegularFile(r.pinned, r.repo, path)
	if !ok {
		return filedigest.Digest{}, fs.ErrInvalid
	}
	defer file.Close()
	return filedigest.Stream(file)
}

func (r *oversizeRegistry) lookup(path string) (oversizeFile, bool) {
	r.mu.Lock()
	if record, ok := r.digests[path]; ok {
		r.mu.Unlock()
		return record, true
	}
	pending, ok := r.pending[path]
	r.mu.Unlock()
	if !ok {
		return oversizeFile{}, false
	}
	record := oversizeFile{Bytes: pending.bytes}
	if digest, err := r.digestContained(path); err == nil {
		record = oversizeFile{Bytes: digest.Bytes, Hash: digest.Hash, Lines: digest.Lines}
	}
	r.mu.Lock()
	r.digests[path] = record
	delete(r.pending, path)
	r.mu.Unlock()
	return record, true
}

// resolveMaxSourceFiles resolves the listing cap: the caller's value, else the
// ENTIRE_GRAPH_MAX_FILES override, else the provider default. A negative value
// removes the cap.
func resolveMaxSourceFiles(requested int) int {
	resolved := requested
	if requested == 0 {
		resolved = defaultMaxSourceFiles
		if raw := strings.TrimSpace(os.Getenv(maxSourceFilesEnv)); raw != "" {
			if parsed, err := strconv.Atoi(raw); err == nil {
				resolved = parsed
			}
		}
	}
	// Every non-positive resolved value has the same documented meaning: no
	// listing cap. Canonicalizing it prevents cache and replay identities from
	// distinguishing spellings that cannot change provider output.
	if resolved <= 0 {
		return -1
	}
	return resolved
}

// capSourceFiles truncates an over-long listing and says so. Truncation is
// deterministic (the listing is already sorted) and always reported, so a
// snapshot of a runaway tree is visibly partial instead of quietly wrong.
func capSourceFiles(paths []string, requested int) ([]string, []ProviderWarning) {
	limit := resolveMaxSourceFiles(requested)
	if limit <= 0 || len(paths) <= limit {
		return paths, nil
	}
	total := len(paths)
	return paths[:limit], []ProviderWarning{{
		Code:                 "W_FILE_LIMIT",
		Severity:             "warning",
		EffectOnCompleteness: "snapshot lists only the first files of this repository; symbols and relations in the remainder are absent",
		Detail: fmt.Sprintf(
			"repository lists %d files, above the %d-file limit (%s overrides it); the listing was truncated in sorted path order",
			total, limit, maxSourceFilesEnv,
		),
	}}
}

// bundledRuntimeDirNames are directory basenames of third-party C/C++ runtime,
// libc, libc++, and sanitizer source trees that projects vendor to build
// against (e.g. Zig's lib/libc and lib/libcxx). They are matched only when
// nested (not the repository's own top-level directory) so a project that *is*
// one of these (e.g. the LLVM libcxx repo) is not excluded.
var bundledRuntimeDirNames = map[string]struct{}{
	"libc": {}, "libcxx": {}, "libcxxabi": {}, "libunwind": {}, "libtsan": {},
	"libubsan": {}, "libasan": {}, "compiler-rt": {}, "musl": {}, "glibc": {},
	"mingw": {}, "mingw-w64": {}, "wasi-libc": {},
}

// isVendoredScanDir reports whether a directory is unambiguously vendored
// third-party (or generated) and must be skipped during the scan regardless of
// git tracked-ness: these names mean third-party even when committed (Go
// vendor/, checked-in node_modules, third_party trees) plus nested bundled
// C/C++ runtime trees. Ambiguous names like build/ or deps/ are handled
// separately by skipVendoredDir, which consults git tracked-ness.
func isVendoredScanDir(rel, name string) bool {
	switch name {
	case ".git", "node_modules", "vendor", ".next",
		"third_party", "third-party", "thirdparty", "3rdparty",
		"Pods", "Carthage":
		return true
	}
	// Nested bundled-runtime trees: require a parent segment so the project's own
	// top-level directory of the same name is preserved.
	if strings.Contains(rel, "/") {
		if _, ok := bundledRuntimeDirNames[name]; ok {
			return true
		}
	}
	return false
}

// isAmbiguousVendoredDirName reports whether a directory name usually denotes
// generated or fetched content (build output, dist bundles, fetched deps) but
// is also a common first-party source directory name (next.js keeps its
// compiler in packages/next/src/build; rabbitmq keeps its applications in
// deps/). Generated output is virtually never committed, so these names are
// skipped only when the directory is not tracked in git — a tracked directory
// of this name is first-party source.
func isAmbiguousVendoredDirName(name string) bool {
	switch name {
	case "build", "dist", "external", "deps":
		return true
	}
	return false
}

// isInstalledDependencyDirName reports whether a directory name denotes an
// installed-dependency tree or a tool cache: a virtual environment, a package
// cache, a build-tool scratch directory, or Entire's own per-repository state.
//
// A project's exclude rules normally keep these out, but the rules are not always
// where a scanner can see them (a nested .gitignore, an untracked clone, a stray
// checkout) — that gap is what let a `.venv` full of site-packages into the graph.
// Like the ambiguous generated-output names, these are skipped only when the
// directory is NOT tracked in git: a project that commits such a tree as test
// data (terraform commits `.terraform/modules` fixtures) means it, and dropping
// tracked content would change what `--head` sees too.
func isInstalledDependencyDirName(rel, name string) bool {
	switch name {
	case ".venv", "venv", "site-packages", "__pycache__", ".pytest_cache",
		".mypy_cache", ".ruff_cache", ".tox", ".nox", ".eggs",
		".gradle", ".terraform", ".yarn", ".pnpm-store", "bower_components",
		".stack-work", ".dart_tool", ".svelte-kit", ".nuxt", ".parcel-cache",
		".turbo", ".idea", ".vs", "DerivedData":
		return true
	}
	// Entire's own state: session transcripts, checkpoint scratch space and
	// caches, which are Entire's records of the work rather than the project's
	// source. Matched by path so a project's own `.entire/*.md` documentation
	// stays visible.
	switch rel {
	case ".entire/metadata", ".entire/tmp", ".entire/cache", ".entire/checkpoints":
		return true
	}
	return false
}

// vendorIgnoreRules is the one question the vendored-directory heuristic asks of
// a project's exclude rules: does the project re-include part of this tree, and
// therefore mean to keep it? Both a root-only matcher and a set of per-directory
// .gitignore files can answer it.
type vendorIgnoreRules interface {
	ReincludesDescendant(rel string) bool
	// ReincludesPath is the same question asked about one path rather than
	// about a whole subtree. Directory pruning needs the subtree answer (a
	// re-included package can only be reached by descending); a per-file
	// verdict needs this one, or a single negation anywhere under a vendored
	// tree re-admits all of it.
	ReincludesPath(rel string) bool
}

// hasGitDirComponent reports whether a repo-relative path IS a git directory, or
// lies inside one, by whole path component at ANY depth.
//
// Depth is deliberate. A vendored dependency that carries its own checkout
// (`vendor/dep/.git/`) is a git directory too, and its config holds that
// dependency's remote credentials — a nested git directory is never program
// text, so there is nothing to weigh against excluding it. Matching a whole
// component rather than a name prefix keeps `.github/` and `.repo-github/`
// first-party, and matching a component rather than a directory also covers a
// `.git` FILE: the `gitdir:` pointer of a linked worktree or of a nested clone,
// which the directory decision never sees.
func hasGitDirComponent(rel string) bool {
	for _, component := range strings.Split(filepath.ToSlash(rel), "/") {
		if component == ".git" {
			return true
		}
	}
	return false
}

// PathLandsInGitDir reports whether a repo-relative path RESOLVES into a git directory. It
// answers hasGitDirComponent's question for a caller outside this package that is about to hand
// the path to the KERNEL, rather than reading the name back out of a directory walk.
//
// Everything above about depth applies here unchanged — a nested checkout's `vendor/dep/.git` and
// a linked worktree's `.git` pointer file are both git directories — and this deliberately reuses
// that whole-component rule rather than inventing a second one.
//
// It differs in exactly one way, and the difference belongs to the filesystem rather than to
// taste. hasGitDirComponent judges names the walker ENUMERATED, which are the names as they exist
// on disk. This judges a name the caller RESOLVED — on the far end of a symlink chain whose text a
// repository chose — and on the two platforms most development happens on, macOS and Windows, the
// kernel matches that text case-insensitively: a committed `CLAUDE.md -> .GIT/config` opens
// `.git/config`. An exact comparison is a bypass on precisely those platforms, so this folds.
//
// Folding where the filesystem does not can only refuse a path through a directory genuinely
// named `.GIT`, which is not a git directory — and is not an instruction file's home either. The
// trade therefore runs the safe way: it fails closed, and only on a spelling nothing legitimate
// uses.
func PathLandsInGitDir(rel string) bool {
	for _, component := range strings.Split(filepath.ToSlash(rel), "/") {
		if strings.EqualFold(component, ".git") {
			return true
		}
	}
	return false
}

// maxGitPointerBytes bounds how much of a `commondir` file is READ. It bounds
// the read, not the file: `commondir` carries no size limit of git's own, so
// this is a read-safety bound this tool chooses, not one git enforces. See
// readGitPointerFile.
//
// 64 KiB, not the original 4 KiB: gitPointerPath refuses a window with no NUL
// in it on the theory that "no path that long names anything on any
// filesystem" — true of the REAL path a `commondir` resolves to, but not of
// its LEXICAL text. Git concatenates and hands the raw string to the kernel
// without collapsing it (see gitJoinRelative), so a legitimate commondir
// padded with repeated `./` components — or produced by a tool that emits
// one per intermediate symlink hop it flattened — can be lexically many times
// longer than the real directory it names while still resolving on any OS's
// actual path-length limit (Windows extended-length paths alone go to 32767
// characters). A real linked worktree whose commondir happened to be that
// long, with no NUL at all, was refused here though git accepts it — hiding
// its genuinely credentialed config and hooks from exclusion instead of the
// intended fail-closed direction. 64 KiB clears every OS's real path-length
// ceiling with room to spare while still bounding the read.
const maxGitPointerBytes = 64 << 10

// maxGitFileBytes is git's own limit on a `.git` FILE. read_gitfile_gently()
// stats the path and dies "Too large to be a .git file" above this size — a
// check of the file's REAL size, performed before a single byte is read, so
// the NUL that ends the target plays no part in it: a 5 MiB file with a NUL on
// line one is refused by git exactly as a 5 MiB file with no NUL at all is.
// Bounding only the READ instead — accepting whatever NUL falls inside a
// smaller window — disagrees with git on every file between that window and
// this one, in both directions: it accepts what git refuses above the window,
// and (at a window narrower than this) it refuses what git accepts below it.
// This is the gitfile reader's own bound; `commondir` keeps maxGitPointerBytes
// because git enforces no ceiling on it at all. Verified on git 2.54.0:
//
//	$ { printf 'gitdir: x\0'; head -c 1048569 /dev/zero | tr '\0' A; } > .git
//	$ git rev-parse --git-dir
//	fatal: too large to be a .git file: '<abs>/.git'
const maxGitFileBytes = 1 << 20

// gitDirPointerPrefix is the prefix git's read_gitfile_gently() requires at BYTE
// 0 of a `.git` file, the space after the colon included.
const gitDirPointerPrefix = "gitdir: "

// gitPointerPath is git's byte rule for a file whose content is a PATH — the
// `.git` gitfile and the `commondir` file alike — and it is the ONE place that
// rule lives. Every reader of either file goes through it, because git applies
// one rule to both and a reader that applies its own disagrees with git in a way
// that is always a leak or always an over-exclusion.
//
// The rule is two steps, in this order:
//
//  1. Trailing `\n` and `\r` are stripped off the RAW buffer. Git does this
//     explicitly in read_gitfile_gently() and in get_common_dir_noenv(), and
//     nothing else is stripped: a second space after `gitdir:`, or a space or
//     tab at the end, belongs to the name.
//  2. The result is handed on as a C STRING, so the first NUL ends the path and
//     everything after it is neither part of the path nor an error. Git reads
//     into a NUL-terminated strbuf and passes `buf` to is_absolute_path(),
//     is_git_directory() and real_pathdup(); those see a C string.
//
// Both wants come from git 2.54.0 run as an oracle, on both files:
//
//	$ printf 'gitdir: .repo-git\0junkjunk\n' > .git
//	$ git rev-parse --git-dir
//	<worktree>/.repo-git
//
//	$ printf '../realcommon\0junkjunkjunk\n' > adm/commondir
//	$ git --git-dir=adm rev-parse --git-common-dir
//	<tmp>/realcommon
//	$ git --git-dir=adm rev-parse --git-dir
//	adm                                  <- git ACCEPTS the git directory
//
// Keeping the NUL produced a name nothing on disk is called, and the two files
// failed the same way: on the gitfile no target was recorded and the separate
// git directory was indexed, and on `commondir` the objects/ and refs/ lookup
// missed, so BOTH the pointer rule and the structural rule called a linked
// worktree's administrative directory ordinary content and its config — remote
// URL, credential and all — was ranked as a search snippet.
//
// `whole` says whether content is the entire file. It is false when the file is
// longer than the read window, and then two things change: the trailing-newline
// strip is skipped, since the file's last byte is not in hand — and it cannot
// matter, because any byte it could strip lies beyond the NUL — and a window
// with no NUL in it is REFUSED, since the path does not end inside the window
// and no path that long names anything on any filesystem.
func gitPointerPath(content []byte, whole bool) (string, bool) {
	text := string(content)
	if whole {
		text = strings.TrimRight(text, "\r\n")
	}
	if nul := strings.IndexByte(text, 0); nul >= 0 {
		return text[:nul], true
	}
	return text, whole
}

// readGitPointerFromOpened reads up to maxBytes from a git pointer file. The
// limit bounds the read rather than the file's real size: commondir has no size
// ceiling and Git accepts an early NUL-terminated path from a longer file. The
// stricter `.git` gitfile reader below requires a whole read and separately
// enforces Git's 1 MiB real-size ceiling.
func readGitPointerFromOpened(file *os.File, maxBytes int, observedSize int64) (string, bool) {
	buffer, whole, ok := readGitPointerWindowFromOpened(file, maxBytes, observedSize)
	if !ok {
		return "", false
	}
	return gitPointerPath(buffer, whole)
}

func readGitPointerWindowFromOpened(file *os.File, maxBytes int, observedSize int64) ([]byte, bool, bool) {
	// One byte past the window tells a file that fits from one that is longer,
	// which is what `whole` reports.
	window := int64(maxBytes) + 1
	if observedSize >= 0 && observedSize < int64(maxBytes) {
		window = observedSize + 1
	}
	buffer := make([]byte, int(window))
	read, err := io.ReadFull(file, buffer)
	if err != nil && !errors.Is(err, io.EOF) && !errors.Is(err, io.ErrUnexpectedEOF) {
		return nil, false, false
	}
	whole := err != nil && read <= maxBytes
	if !whole {
		read = min(read, maxBytes)
	}
	return buffer[:read], whole, true
}

// parseGitDirPointer reads the bytes of a `.git` FILE the way git's
// read_gitfile_gently() reads them, and reports the target path git would
// resolve — or that this is not a gitfile at all.
//
// Git checks the prefix against byte 0 and strips only trailing NEWLINE bytes
// (`\n`, `\r`). Everything else after the prefix is the path: a second space
// after the colon, or a space or tab at the end, belongs to the name. Trimming
// the buffer before the prefix check — and the target after it — disagreed with
// git in both directions, and each direction was a bug of its own:
//
//   - Too lenient. ` gitdir: x`, `\tgitdir: x` and `gitdir:x` are `invalid
//     gitfile format` to git, so no directory is named at all; accepting them
//     let an ordinary text file named `.git` — a fixture, a stray note — name
//     any directory in the tree and delete it from the index.
//   - Too eager. `gitdir: .repo-git ` names `.repo-git ` WITH the space;
//     trimming recorded `.repo-git`, which nothing on disk is called, and the
//     real git directory was walked and its config indexed.
//
// Both wants come from git 2.54.0, not from its documentation:
// `git init --separate-git-dir='<path>/trailspace '` writes the trailing space
// into the pointer and `git rev-parse --git-dir` reads it back with the space,
// while every rejected spelling above fails `git rev-parse --git-dir`.
//
// A NUL byte ENDS the target. Git reads the file into a NUL-terminated buffer,
// trims the trailing newlines off the raw length, and then hands `buf + 8` on as
// a C string to is_absolute_path(), is_git_directory() and real_pathdup() — so
// the first NUL is the end of the name and everything after it is neither part
// of the path nor an error. Keeping it produced a name nothing on disk is
// called: the structure test could not find the directory, no target was
// recorded, and the git directory the pointer named was indexed. Verified on
// git 2.54.0 with a `--separate-git-dir=.repo-git` worktree:
//
//	$ printf 'gitdir: .repo-git\0junkjunk\n' > .git
//	$ git rev-parse --git-dir
//	<worktree>/.repo-git
//	$ git ls-files --cached --others --exclude-standard --directory
//	.repo-git/
//	tracked.go
//
// The truncation is applied AFTER the newline trim, which is the order git's own
// buffer produces: `gitdir: x\n\0` keeps the newline in the name there and here
// alike, because the trim looks at the last byte of the file and finds the NUL.
//
// The empty target — `gitdir: ` and nothing else, or a NUL straight after the
// prefix — is reported as absent. Git resolves it to the directory holding the
// pointer only to reject it in is_git_directory() (`printf 'gitdir: \0x\n' >
// .git` gives `fatal: not a git repository: (null)`, exit 128); treating it as a
// hit would exclude that whole directory on the strength of a file git does not
// accept.
func parseGitDirPointer(content []byte) (string, bool) {
	text, ok := gitPointerPath(content, true)
	if !ok {
		return "", false
	}
	return parseGitDirPointerText(text)
}

// parseGitDirPointerText applies git's prefix test to a pointer file that has
// already been through the shared byte rule, and is what both readers of a
// `.git` gitfile — this file's excluder and ignore.go's info/exclude resolver —
// call on the bytes the shared pointer window reader hands back.
//
// Applying the byte rule BEFORE cutting the prefix is git's own order — it
// strips and NUL-terminates the buffer it read, and only then looks at `buf[0]`
// and hands `buf + 8` on — and the two orders cannot disagree in any case, since
// a prefix at byte 0 survives every operation on the buffer's tail.
func parseGitDirPointerText(text string) (string, bool) {
	target, ok := strings.CutPrefix(text, gitDirPointerPrefix)
	if !ok || target == "" {
		return "", false
	}
	return target, true
}

// readGitDirPointer reads `path` as a `.git` gitfile and reports the target git
// would resolve, through the one reader and the one byte rule.
//
// The stat comes first and is checked against the file's REAL size, exactly as
// git's read_gitfile_gently() checks it, and before the strict reader consumes
// the file: git dies "Too large to be a .git file" above maxGitFileBytes
// regardless of where — or whether — a NUL appears, so a multi-megabyte file
// with a NUL on line one is refused by git exactly as one with no NUL at all
// is. Deciding this by bounding the READ instead accepted every size above the
// window as long as it held a NUL early enough, which made the window git's
// ceiling in name only: the window was the old maxGitPointerBytes (4 KiB), so
// a file at, say, 512 KiB with an early NUL was accepted here though git itself
// would still follow it (512 KiB is under git's 1 MiB ceiling) — that half
// happened to agree with git by luck — but a file at 5 MiB with an early NUL
// was accepted here though git refuses the whole file outright, and a
// legitimate target at 8 KiB with no NUL at all was refused here though git
// reads and accepts it. Passing maxGitFileBytes as both the stat ceiling and
// the read window fixes both directions at once: nothing over git's real
// ceiling is read at all, and nothing under it is refused for want of a NUL
// inside a narrower window.
func readGitDirPointer(path string) (string, bool) {
	info, err := os.Stat(path)
	if err != nil || !info.Mode().IsRegular() || info.Size() > maxGitFileBytes {
		return "", false
	}
	return readGitDirPointerAtSize(path, info.Size())
}

func readGitDirPointerAtSize(path string, observedSize int64) (string, bool) {
	if observedSize < 0 || observedSize > maxGitFileBytes {
		return "", false
	}
	file, err := openBoundedRegularFile(path)
	if err != nil {
		return "", false
	}
	defer func() { _ = file.Close() }()
	return readGitDirPointerFromOpened(file, observedSize)
}

func readGitDirPointerFromOpened(file *os.File, observedSize int64) (string, bool) {
	if observedSize < 0 || observedSize > maxGitFileBytes {
		return "", false
	}
	openedInfo, err := file.Stat()
	if err != nil || openedInfo.Size() != observedSize || openedInfo.Size() > maxGitFileBytes {
		return "", false
	}
	regular, err := openedFileIsRegular(file, openedInfo)
	if err != nil || !regular {
		return "", false
	}
	buffer, whole, ok := readGitPointerWindowFromOpened(file, maxGitFileBytes, openedInfo.Size())
	if !ok || !whole {
		// Git rejects a `.git` FILE on its real size, independent of an early
		// NUL. Requiring EOF within the observed size also refuses a file that
		// grows after this handle's stat instead of parsing a raced prefix.
		return "", false
	}
	text, ok := gitPointerPath(buffer, true)
	if !ok {
		return "", false
	}
	return parseGitDirPointerText(text)
}

// gitDirExcluder answers "is this repo-relative path a git directory, or inside
// one?" for a working-tree listing. Both of its rules are unconditional: no
// gitignore negation can cancel either, because the project's exclude rules are
// attacker-controlled input in the repository being scanned.
//
//  1. hasGitDirComponent — a `.git` component at any depth.
//  2. A `gitdir:` pointer's target, when it resolves to a path inside the
//     repository AND that target carries a git directory's structure. `git
//     init|clone --separate-git-dir=.repo-git` moves the whole git directory —
//     config with its credentialed remote URL, hooks, logs — under an ordinary
//     name that rule 1 cannot see. The structure test is not optional: git
//     itself resolves a `.git` file and then asks is_git_directory() of the
//     target, so `gitdir: ../src` naming an ordinary package is `fatal: not a
//     git repository` to git (2.54.0) and naming it must not delete `src` from
//     the index. Targets are learned by observing directories, so every caller
//     must observe before it trusts a verdict; the walk additionally re-filters
//     at the end, since a pointer can name a directory the walk already passed.
type gitDirExcluder struct {
	repo    string
	targets map[string]struct{}
	// nestedWorktrees records validated pointer owners separately from their
	// metadata targets: only the fallback's untracked-directory decision may
	// prune their source, never the unconditional metadata exclusion rule.
	nestedWorktrees map[string]struct{}
	// gitDirRoot records the special target whose git directory and worktree
	// share the repository root. Variable Git-owned names are then recognized
	// directly by excluded, avoiding an unbounded root ReadDir merely to find a
	// sharedindex.<hash> entry.
	gitDirRoot          bool
	rootEntryIdentities map[string]os.FileInfo
	rootEntryMatchCache map[string]bool
	rootEntryMatchBytes int
	rootIdentityProbes  int
	// foldedTargets holds the same targets lowercased, and is populated only
	// where the filesystem itself folds case. A pointer's spelling and the
	// listing's spelling are two independent strings for one directory there —
	// git writes `gitdir:` with the spelling it was given, while the listing
	// carries the spelling the caller walked with — so an exact match is not
	// enough. It stays empty on a case-sensitive filesystem, where two
	// spellings really are two directories and folding would exclude an
	// innocent one.
	foldedTargets map[string]struct{}
	// normalizedTargets and foldedNormalizedTargets close the corresponding
	// Unicode-normalization alias on filesystems such as the default APFS. They
	// are populated only after an alternate normalization was verified to name
	// the same file, so a case-sensitive or normalization-sensitive filesystem
	// never loses a genuinely distinct source directory.
	normalizedTargets       map[string]struct{}
	foldedNormalizedTargets map[string]struct{}
	// canonicalObservedDirs maps a Windows listing spelling to the physical
	// repo-relative directory name obtained from an already-rooted open. NTFS's
	// case relation is volume-specific and cannot safely be replaced by Go's
	// generic Unicode fold; caching each already-bounded observed directory lets
	// excluded compare Git/index spellings to exact physical targets instead.
	canonicalObservedDirs           map[string]string
	canonicalObservedDirectoryBytes int
	// unlistedRoots names the directories the listing says nothing under, from
	// git's own `--directory` listing, and gitAnsweredRoots records that git
	// answered at all (an empty answer is a real answer). Without them the sweep
	// has to rediscover those directories by reading the whole tree; see
	// observeUnlistedDirs.
	unlistedRoots    []string
	gitAnsweredRoots bool
	// sweepCtx is the query's context. Every other part of this listing is
	// bounded by content git names; the sweep alone is bounded by content git
	// OMITS, so it is the one part that has to be able to stop when the caller
	// has stopped waiting.
	sweepCtx context.Context
	// Pruned trees can reopen for nested graph policies. Keep the
	// observation result for each admitted directory so that descending
	// through it never charges the same tree to the sweep ledger twice.
	prunedPolicies map[string]bool
	// sweepBudget is how many directories this query's sweep may take on and
	// sweepDirectories is what it has spent. One ledger for the whole query —
	// every root, every pruned subtree, both listing paths. See
	// admitSweepDirectory. directoriesRead is the reads that ledger paid for,
	// kept separate because it is what the disclosure quotes.
	sweepBudget      int
	sweepDirectories int
	directoriesRead  int
	// sweepTraversalSteps bounds the component-by-component rooted walk.
	// Restarting from the root for every queued directory otherwise turns a
	// bounded directory count into quadratic path work on a sufficiently deep
	// tree.
	sweepTraversalSteps int
	// directoryEntriesRead is a second ledger under the same configured bound.
	// Counting only directories still let one flat directory force ReadDir to
	// allocate and inspect an arbitrary number of non-directory entries.
	directoryEntriesRead int
	// pointerBytesReserved bounds aggregate `.git` gitfile reads. A single
	// gitfile may legitimately be 1 MiB, but multiplying that allowance by the
	// directory sweep's 20,000 entries would permit tens of GiB of read and
	// allocation churn. Reads reserve their observed size plus one race-detection
	// byte before opening the file; exhaustion is disclosed and fails closed.
	pointerBytesReserved      int64
	pointerReadBudgetExceeded bool
	// sweepStop records why the sweep stopped short, so what the listing means
	// is disclosed rather than quietly changed.
	sweepStop sweepStopReason
	// hiddenEvidence counts the reads rule 2 depends on that failed for a reason
	// other than the thing not being there — an unreadable directory the sweep
	// had to skip, an unreadable `.git` file. Each one may have hidden a
	// `gitdir:` pointer, and a pointer's target is somewhere ELSE in the tree,
	// where git lists it as ordinary content. promoteUnverifiedGitDirs is what
	// this count pays for.
	hiddenEvidence int
	// observedDirs is every directory observe() was given, in observation order
	// and without the repository root. It is the candidate set
	// promoteUnverifiedGitDirs re-examines, and it is collected rather than
	// recomputed because whether the sweep was complete is only known once the
	// sweep has finished. Recording the name costs one slice append per
	// directory; the structure test itself is paid only when evidence was
	// actually hidden.
	observedDirs              []string
	listedDirectoriesObserved int
	listedDirectoryBytes      int
	listedObservationExceeded bool
	// promotedUnverified makes promoteUnverifiedGitDirs idempotent, since the
	// filesystem fallback and the git listing each call it at their own end.
	promotedUnverified bool
	// unreadableWalkDirs samples the paths walkWorktreeFiles could not read
	// (permission denied, removed mid-walk, etc.), capped at
	// maxUnreadableWalkDirSample so a pathological tree cannot make this
	// unbounded. hiddenEvidence already counts every one of them for
	// promoteUnverifiedGitDirs' fail-closed exclusion; this is what lets
	// unreadableWalkWarning tell a caller WHICH paths were skipped instead of
	// only that some directory, somewhere, was.
	unreadableWalkDirs []string
	// skippedMountDirs samples the mount points walkWorktreeFiles pruned unread,
	// capped at maxUnreadableWalkDirSample like unreadableWalkDirs.
	// hiddenEvidence counts every one of them too, for the same reason: a mount
	// point the walk did not read may hold a `.git` pointer.
	skippedMountDirs []string
	// skippedMounts are the mount points the worktree preflight skipped. The
	// pointer sweep over a pruned tree observes each child directory before it
	// opens it, so it checks this set first rather than read a `.git` inside one.
	skippedMounts map[string]struct{}
	// inSkippedMount is skippedMountMatcher over the same mount points, for the
	// probes that name a path rather than list one; nil when none was skipped.
	inSkippedMount func(string) bool
	// sweepUnreadableDirs samples the repo-relative directories descendObserving
	// could not ReadDir (permission denied, etc.), capped at
	// maxUnreadableWalkDirSample like unreadableWalkDirs. hiddenEvidence already
	// counts every one of them for promoteUnverifiedGitDirs' fail-closed
	// exclusion of unrelated structure-only trees; sweepStop stays
	// sweepRanToCompletion for these (the sweep skips the one directory and
	// keeps going, it does not stop), so sweepWarnings alone never surfaces
	// them. This is what lets sweepUnreadableDirWarning disclose which
	// directories were skipped instead of leaving the wider exclusion silent.
	sweepUnreadableDirs []string
	// unreadablePointers samples `.git` files or links whose evidence could not
	// be inspected. hiddenEvidence already drives the fail-closed exclusion;
	// this list makes that wider omission visible to callers and cache identity.
	unreadablePointers []string
	// unreadableIgnorePolicyDirs samples the readable directories whose OWN
	// .gitignore could not be read within its per-file bounds, capped like
	// unreadableWalkDirs. The directory itself is readable, so
	// unreadableWalkWarning's wording would be untrue; these get their own
	// disclosure.
	unreadableIgnorePolicyDirs []string
}

// maxUnreadableWalkDirSample bounds unreadableWalkDirs and sweepUnreadableDirs.
const maxUnreadableWalkDirSample = 8

const (
	maxListedDirectoryObservations = 200_000
	maxListedDirectoryBytes        = 64 << 20
)

var errGitDirListedObservationBound = errors.New("Git worktree path observation exceeded a resource bound")

const maxGitRootIdentityProbes = 200_000

var errGitDirSweepHalted = errors.New("git directory sweep halted")

// noteUnreadableWalkDir records one directory walkWorktreeFiles could not
// read, for unreadableWalkWarning. Source under it is silently excluded from
// the listing rather than aborting the whole walk (see the comment at the
// fallback traversal's open/read branch), so unlike an aborted walk this has
// to say so itself.
func (g *gitDirExcluder) noteUnreadableWalkDir(rel string) {
	retainSmallestPathSample(&g.unreadableWalkDirs, rel)
}

// noteSkippedMountDir records one mount point the filesystem fallback pruned
// unread because the worktree preflight found it in the mount table, for
// skippedMountWarning.
func (g *gitDirExcluder) noteSkippedMountDir(rel string) {
	retainSmallestPathSample(&g.skippedMountDirs, rel)
}

// skippedMountWarning discloses the mount points the walk did not enter. The
// rest of the worktree is listed; refusing the whole listing, which is what
// this replaced, made every working-tree query fail in any checkout with a
// mount inside it, such as a sandbox's read-only bind mount.
func (g *gitDirExcluder) skippedMountWarning() []ProviderWarning {
	if len(g.skippedMountDirs) == 0 {
		return nil
	}
	return []ProviderWarning{{
		Code:     "W_WALK_MOUNT_SKIPPED",
		Severity: "warning",
		EffectOnCompleteness: "one or more directories in the working tree are mount points, which the " +
			"provider does not traverse, so any source under them is absent from this listing",
		Detail: fmt.Sprintf("mount points skipped: %s", termsafe.Line(strings.Join(g.skippedMountDirs, ", "))),
	}}
}

// noteUnreadableIgnorePolicyDir records one readable directory whose own
// .gitignore could not be read within its per-file bounds, for
// unreadableIgnorePolicyWarning. The subtree is excluded rather than admitted,
// so the omission is a completeness fact the caller has to be told about.
func (g *gitDirExcluder) noteUnreadableIgnorePolicyDir(rel string) {
	retainSmallestPathSample(&g.unreadableIgnorePolicyDirs, rel)
}

// unreadableIgnorePolicyWarning discloses the subtrees excluded because their
// own .gitignore was unreadable. Reporting nothing would leave the corpus
// quietly smaller than the caller believes; failing the whole listing, which is
// what this replaced, made one such file an outage for the entire repository.
func (g *gitDirExcluder) unreadableIgnorePolicyWarning() []ProviderWarning {
	if len(g.unreadableIgnorePolicyDirs) == 0 {
		return nil
	}
	return []ProviderWarning{{
		Code:     "W_WALK_UNREADABLE_IGNORE_POLICY",
		Severity: "warning",
		EffectOnCompleteness: "one or more directories have a .gitignore that could not be read within its " +
			"size and rule-length bounds, so their rules are unknown and everything under them is excluded " +
			"from this listing rather than indexed against unknown policy",
		Detail: fmt.Sprintf("unreadable ignore policy: %s",
			termsafe.Line(strings.Join(g.unreadableIgnorePolicyDirs, ", "))),
	}}
}

// unreadableWalkWarning reports the shortfall noteUnreadableWalkDir recorded:
// every directory walkWorktreeFiles could not read is missing from the
// listing with no error returned to the caller (a deliberate trade against
// the alternative, a single unreadable subdirectory turning the whole search
// into a repository-wide outage), so the gap has to be disclosed some other
// way. hiddenEvidence's fail-closed exclusion in promoteUnverifiedGitDirs
// covers the security property this can hide a `.git` pointer; this covers
// the completeness property that ordinary source under the same path is now
// silently absent, exactly as the same failure was on main before that trade
// was made, which returned an error a caller could act on instead of a quiet
// success with a smaller corpus.
func (g *gitDirExcluder) unreadableWalkWarning() []ProviderWarning {
	if len(g.unreadableWalkDirs) == 0 {
		return nil
	}
	return []ProviderWarning{{
		Code:     "W_WALK_UNREADABLE_DIRECTORY",
		Severity: "warning",
		EffectOnCompleteness: "one or more directories in the working tree could not be read, so any source " +
			"under them is absent from this listing without being reported as an error",
		Detail: fmt.Sprintf("unreadable: %s", termsafe.Line(strings.Join(g.unreadableWalkDirs, ", "))),
	}}
}

// noteSweepUnreadableDir records one directory descendObserving could not
// ReadDir, for sweepUnreadableDirWarning. Unlike admitSweepDirectory's budget
// and cancel cases, this does not set sweepStop: the sweep skips the one
// directory and keeps going rather than stopping outright, so sweepWarnings'
// switch on sweepStop never sees it.
func (g *gitDirExcluder) noteSweepUnreadableDir(rel string) {
	label := rel
	if label == "" {
		label = "."
	}
	retainSmallestPathSample(&g.sweepUnreadableDirs, label)
}

func (g *gitDirExcluder) noteUnreadablePointer(dir string) {
	label := ".git"
	if dir != "" {
		label = path.Join(filepath.ToSlash(dir), ".git")
	}
	retainSmallestPathSample(&g.unreadablePointers, label)
}

func retainSmallestPathSample(sample *[]string, value string) {
	values := *sample
	index := sort.SearchStrings(values, value)
	if index < len(values) && values[index] == value {
		return
	}
	if len(values) < maxUnreadableWalkDirSample {
		values = append(values, "")
		copy(values[index+1:], values[index:])
		values[index] = value
		*sample = values
		return
	}
	if index >= len(values) {
		return
	}
	copy(values[index+1:], values[index:len(values)-1])
	values[index] = value
}

// sweepUnreadableDirWarning reports the shortfall noteSweepUnreadableDir
// recorded: each directory the `.git`-pointer sweep could not read may have
// hidden a `gitdir:` pointer, and hiddenEvidence already makes
// promoteUnverifiedGitDirs react by excluding every structurally-git-shaped
// directory it could not rule out as a result — including unrelated,
// structure-only source trees that merely happen to contain `objects/` and
// `refs/` entries of their own. sweepWarnings alone never discloses this case
// (sweepStop stays sweepRanToCompletion), so this is the only place the wider
// exclusion is explained.
func (g *gitDirExcluder) sweepUnreadableDirWarning() []ProviderWarning {
	if len(g.sweepUnreadableDirs) == 0 {
		return nil
	}
	return []ProviderWarning{{
		Code:     "W_GITDIR_SWEEP_UNREADABLE_DIRECTORY",
		Severity: "warning",
		EffectOnCompleteness: "one or more directories could not be read while scanning for `.git` pointers, so a directory that structurally " +
			"resembles a git directory may be excluded from the listing even though no pointer was found naming it",
		Detail: fmt.Sprintf("unreadable: %s", termsafe.Line(strings.Join(g.sweepUnreadableDirs, ", "))),
	}}
}

// sweepStopReason names why the `.git`-pointer sweep stopped before it had read
// every directory it was given. Both values mean the same thing to correctness —
// evidence was not gathered — and differ only in what the caller is told.
type sweepStopReason uint8

const (
	sweepRanToCompletion sweepStopReason = iota
	sweepStoppedOnBudget
	sweepStoppedOnCancel
)

// defaultSweepDirectoryBudget bounds both directories admitted and directory
// entries inspected by one query's `.git`-pointer sweep.
//
// Why a bound is not optional. The sweep descends every root git collapsed,
// including the IGNORED ones, because `.gitignore` is committed content in the
// repository being scanned and pruning by it let that repository choose which
// pointers this rule may read. But those roots are exactly the trees whose size
// is unbounded by anything the tool controls: `node_modules`, a pnpm store, a
// build cache. Measured on this branch before the bound, with 2 indexed files
// and 110,120 directories under an ignored `node_modules/`, one working-tree
// listing took 2.31-2.39 s against 9-11 ms on main — ~21 us per directory,
// linear, and paid again on EVERY query. A tree ten times that size is an
// ordinary monorepo and a twenty-second listing.
//
// Why this number. The largest real checkout available to measure here is
// 10,893 directories in total (a pnpm monorepo, `node_modules` included), and
// the other five range from 269 to 9,259. 20,000 is a little under twice the
// largest of them, so no repository of that shape spends the ledger, and it caps
// the sweep at ~0.42 s on the timings above instead of at nothing at all. It
// also caps the sweep's additions to `observedDirs`; ancestors supplied by
// Git's main listing have their own count and byte bounds below.
//
// ENTIRE_GRAPH_SWEEP_DIR_BUDGET overrides it for a caller who knows their own
// tree; 0 or a negative value means unbounded, which is what this branch did
// before and is offered only because the fail-closed behaviour below makes an
// unbounded sweep a performance choice rather than a security one.
const defaultSweepDirectoryBudget = 20000

// maxGitPointerAggregateBytes is the per-listing aggregate allowance for `.git`
// gitfiles encountered by the excluder. Real pointers are ordinarily tens or
// hundreds of bytes; 64 MiB leaves ample room for large nested-worktree sets
// while putting a hard ceiling under adversarial near-1-MiB pointer files.
const maxGitPointerAggregateBytes int64 = 64 << 20

// sweepDirBudgetEnv overrides defaultSweepDirectoryBudget.
const sweepDirBudgetEnv = "ENTIRE_GRAPH_SWEEP_DIR_BUDGET"

// sweepCancelCheckInterval is how many directories the sweep reads between
// checks of the caller's context. The budget is the deterministic bound and this
// is only the responsiveness one, so it is read rarely enough to cost nothing
// and often enough to notice a cancelled query inside ~10 ms at the measured
// ~21 us per directory.
const sweepCancelCheckInterval = 512

// One directory admission buys this many rooted path-component checks on
// platforms that need them. The multiplier clears ordinary repository depth
// while keeping the default 20,000-directory sweep below 320,000 component
// walks.
const sweepTraversalStepMultiplier = 16

// resolveSweepDirectoryBudget reads the override, falling back to the default
// for anything unparseable so a typo cannot silently unbound the sweep.
func resolveSweepDirectoryBudget() int {
	raw, ok := os.LookupEnv(sweepDirBudgetEnv)
	if !ok {
		return defaultSweepDirectoryBudget
	}
	value, err := strconv.Atoi(strings.TrimSpace(raw))
	if err != nil {
		return defaultSweepDirectoryBudget
	}
	if value <= 0 {
		return 0
	}
	return value
}

// newGitDirExcluder builds the excluder for one listing of repo, having already
// observed the repository root — the `--separate-git-dir` case that needs no
// listing to find.
func newGitDirExcluder(ctx context.Context, repo string) *gitDirExcluder {
	return newGitDirExcluderSkippingMounts(ctx, repo, nil)
}

// newGitDirExcluderSkippingMounts is newGitDirExcluder for a walk that prunes
// mounts, the mount points the worktree preflight skipped. They are in place
// before the root is observed, because that first observation can already take
// the root for a git directory and probe its git-owned names.
func newGitDirExcluderSkippingMounts(ctx context.Context, repo string, mounts []string) *gitDirExcluder {
	excluder := &gitDirExcluder{
		repo:                    repo,
		targets:                 map[string]struct{}{},
		foldedTargets:           map[string]struct{}{},
		normalizedTargets:       map[string]struct{}{},
		foldedNormalizedTargets: map[string]struct{}{},
		canonicalObservedDirs:   map[string]string{},
		rootEntryIdentities:     map[string]os.FileInfo{},
		rootEntryMatchCache:     map[string]bool{},
		sweepCtx:                ctx,
		sweepBudget:             resolveSweepDirectoryBudget(),
		skippedMounts:           make(map[string]struct{}, len(mounts)),
	}
	for _, mount := range mounts {
		excluder.skippedMounts[mount] = struct{}{}
	}
	if len(mounts) > 0 {
		excluder.inSkippedMount = skippedMountMatcher(mounts)
	}
	excluder.observe("")
	return excluder
}

// admitSweepDirectory draws one directory from the query's ledger and reports
// whether the sweep may take it on. When the ledger is empty it stops the sweep
// and records hidden evidence, which is the whole design.
//
// One unit is one DIRECTORY the sweep brings in, not one ReadDir, because the
// syscalls are not where the count would suggest. A directory costs one ReadDir
// to enumerate and one observe() — two pointer reads and the structural stats —
// per subdirectory it turns up, so charging the read alone undercounts by the
// tree's fan-out: on the 110,120-directory synthetic below, a 20,000-READ budget
// let the sweep observe 110,101 directories and cost 0.86 s. Charged at
// admission, the same budget bounds both halves: at most `budget` directories
// are observed and at most `budget` are read.
//
// The tension it resolves. descendObserving prunes on NOTHING, for a reason that
// is still true: every prune tried here — a vendored NAME, the project's own
// ignore rules, "this path is already excluded" — is something the scanned
// repository can arrange, and each one therefore bought a hiding place for a
// `.git` pointer whose target sits elsewhere in the tree and is indexed in full.
// The cheapest of them, "already excluded", costs an attacker three empty
// directories. But an unpruned sweep is unbounded, and its size is set by the
// content git omits, which no one controls.
//
// So the bound is not a prune. A prune says "there is nothing to find in here"
// and is wrong; a spent ledger says "I did not look, and I am not pretending I
// did". Exhaustion sets hiddenEvidence, and hiddenEvidence is what
// promoteUnverifiedGitDirs acts on: every observed directory carrying a git
// directory's structure becomes a target, pointer or no pointer. The pointer
// rule accepts a target on exactly that test, so the set of directories an
// UNREAD pointer could have excluded is a subset of the set promotion excludes.
// Running the ledger out therefore hides nothing — it costs the attacker
// sweepBudget real directories on disk and buys a strictly WIDER exclusion than
// letting the pointer be read would have.
//
// The ledger is one ledger. It is a field of the excluder, and the excluder is
// built once per listing, so the roots of observeUnlistedDirs and every
// observePrunedSubtree call on the filesystem fallback all spend from it. A
// repository cannot win a fresh allowance by splitting one huge ignored tree
// into a hundred ignored trees.
//
// The context check is the responsiveness half and not the correctness half:
// cancelling a query stops the sweep the same fail-closed way, and the listing
// it belongs to is about to be abandoned anyway.
func (g *gitDirExcluder) admitSweepDirectory() bool {
	if g.sweepStop != sweepRanToCompletion {
		return false
	}
	if g.sweepBudget > 0 && g.sweepDirectories >= g.sweepBudget {
		g.sweepStop = sweepStoppedOnBudget
		g.hiddenEvidence++
		return false
	}
	if g.sweepDirectories%sweepCancelCheckInterval == 0 && g.sweepHalted() {
		return false
	}
	g.sweepDirectories++
	return true
}

// admitSweepEntry bounds the other dimension of a directory traversal: entries
// inspected while looking for subdirectories. Without it, a flat ignored
// directory containing millions of files spent one directory from the ledger
// and still forced an unbounded ReadDir allocation and scan.
func (g *gitDirExcluder) admitSweepEntry() bool {
	if g.sweepStop != sweepRanToCompletion {
		return false
	}
	if g.sweepBudget > 0 && g.directoryEntriesRead >= g.sweepBudget {
		g.sweepStop = sweepStoppedOnBudget
		g.hiddenEvidence++
		return false
	}
	if g.directoryEntriesRead%sweepCancelCheckInterval == 0 && g.sweepHalted() {
		return false
	}
	g.directoryEntriesRead++
	return true
}

func (g *gitDirExcluder) admitSweepTraversalStep() bool {
	if g.sweepStop != sweepRanToCompletion {
		return false
	}
	// Division avoids overflow when a caller supplies a near-MaxInt override.
	if g.sweepBudget > 0 && g.sweepTraversalSteps/sweepTraversalStepMultiplier >= g.sweepBudget {
		g.sweepStop = sweepStoppedOnBudget
		g.hiddenEvidence++
		return false
	}
	if g.sweepTraversalSteps%sweepCancelCheckInterval == 0 && g.sweepHalted() {
		return false
	}
	g.sweepTraversalSteps++
	return true
}

func (g *gitDirExcluder) admitPointerRead(size int64) bool {
	if size < 0 {
		return false
	}
	// One extra byte detects a file that grew after the no-follow stat. Clamp
	// defensively even though callers reject gitfiles over maxGitFileBytes.
	reserved := min(size, int64(maxGitFileBytes)) + 1
	if reserved > maxGitPointerAggregateBytes-g.pointerBytesReserved {
		if !g.pointerReadBudgetExceeded {
			g.hiddenEvidence++
		}
		g.pointerReadBudgetExceeded = true
		return false
	}
	g.pointerBytesReserved += reserved
	return true
}

// sweepHalted reports whether the caller has stopped waiting, and stops the
// sweep the same fail-closed way the ledger does if so. It is asked on the read
// side as well as at admission because the queue admitted before a cancellation
// can still be up to a whole budget long.
func (g *gitDirExcluder) sweepHalted() bool {
	if g.sweepStop != sweepRanToCompletion {
		return true
	}
	if g.sweepCtx == nil || g.sweepCtx.Err() == nil {
		return false
	}
	g.sweepStop = sweepStoppedOnCancel
	g.hiddenEvidence++
	return true
}

// sweepWarnings reports what the caller is owed when the sweep stopped short:
// the directory count is a LOWER bound on the tree, and the exclusions that
// follow are wider than a complete sweep would have produced. Nothing is
// reported for a sweep that finished, which is every repository of ordinary
// size.
func (g *gitDirExcluder) sweepWarnings() []ProviderWarning {
	var warnings []ProviderWarning
	switch g.sweepStop {
	case sweepStoppedOnBudget:
		warnings = append(warnings, ProviderWarning{
			Code:                 "W_GITDIR_SWEEP_BUDGET",
			Severity:             "warning",
			EffectOnCompleteness: "the scan for `.git` pointers stopped early, so directories that carry a git directory's structure were excluded from the listing without a pointer naming them; source under them is absent",
			Detail: fmt.Sprintf(
				"the `.git` pointer sweep spent its whole budget of %d directory admissions or entries, or the corresponding bounded path-traversal allowance, and stopped; the tree under the ignored and collapsed roots is at least that large (%s overrides the budget, 0 removes it)",
				g.sweepBudget, sweepDirBudgetEnv,
			),
		})
	case sweepStoppedOnCancel:
		warnings = append(warnings, ProviderWarning{
			Code:                 "W_GITDIR_SWEEP_CANCELLED",
			Severity:             "warning",
			EffectOnCompleteness: "the scan for `.git` pointers was cancelled, so directories that carry a git directory's structure were excluded from the listing without a pointer naming them; source under them is absent",
			Detail: fmt.Sprintf(
				"the `.git` pointer sweep was cancelled after %d directories",
				g.directoriesRead,
			),
		})
	}
	if g.pointerReadBudgetExceeded {
		warnings = append(warnings, ProviderWarning{
			Code:                 "W_GITDIR_POINTER_READ_BUDGET",
			Severity:             "warning",
			EffectOnCompleteness: "the aggregate `.git` pointer read allowance was exhausted, so directories that carry a git directory's structure were excluded without a pointer naming them; source under them is absent",
			Detail: fmt.Sprintf(
				"the `.git` pointer scan reserved its whole %d-byte aggregate allowance and stopped reading additional pointer files",
				maxGitPointerAggregateBytes,
			),
		})
	}
	if len(g.unreadablePointers) > 0 {
		warnings = append(warnings, ProviderWarning{
			Code:                 "W_GITDIR_POINTER_UNREADABLE",
			Severity:             "warning",
			EffectOnCompleteness: "one or more `.git` pointer files or links could not be inspected, so directories that structurally resemble git directories may be excluded without a readable pointer naming them",
			Detail:               fmt.Sprintf("unreadable: %s", termsafe.Line(strings.Join(g.unreadablePointers, ", "))),
		})
	}
	return warnings
}

// observe decides whether one repo-relative directory ("" for the repository
// root) reveals a git directory, by either half of rule 2, and records what it
// finds.
//
// The `.git` pointer it holds names one. So does its own structure: a directory
// carrying HEAD, objects/ and refs/ IS a git directory whatever it is called,
// and that half is what closes the cases where no pointer is reachable — a
// pointer inside a tree the vendored heuristic skips unread, a pointer git never
// lists, a bare clone vendored under a `*.git` name that no pointer names at all.
// The two halves are complementary, not redundant: a planted git directory with
// no HEAD is caught only by the pointer, and a git directory whose pointer is
// out of reach is caught only by the structure.
//
// The repository root is exempt from the structure half. Pointing the tool at a
// bare repository or at a git directory is a deliberate act by the caller, not a
// leak, and must keep listing what it lists today.
func (g *gitDirExcluder) observe(dir string) {
	switch target, ok, hidden := gitDirPointerTargetWithBudget(g.repo, dir, g.admitPointerRead); {
	case hidden:
		g.hiddenEvidence++
		if !g.pointerReadBudgetExceeded {
			g.noteUnreadablePointer(dir)
		}
	case ok && hasGitDirStructureWithBudget(filepath.Join(g.repo, filepath.FromSlash(target)), g.admitPointerRead) != gitDirStructureAbsent:
		g.addTarget(target)
		g.noteNestedWorkingTree(dir)
	}
	switch target, ok, hidden := gitDirLinkTarget(g.repo, dir); {
	case hidden:
		g.hiddenEvidence++
		g.noteUnreadablePointer(dir)
	case ok && hasGitDirStructureWithBudget(filepath.Join(g.repo, filepath.FromSlash(target)), g.admitPointerRead) != gitDirStructureAbsent:
		g.addTarget(target)
		g.noteNestedWorkingTree(dir)
	}
	if dir == "" {
		return
	}
	// Recorded for promoteUnverifiedGitDirs, which needs the candidates a
	// pointer COULD have named and cannot know until the sweep is over whether
	// it will have to look at them. The repository root is left out for the same
	// reason the structure half below skips it.
	g.observedDirs = append(g.observedDirs, dir)
	if looksLikeGitDirWithBudget(filepath.Join(g.repo, filepath.FromSlash(dir)), g.admitPointerRead) {
		g.addTarget(filepath.ToSlash(dir))
	}
	if foldedGitDirName(g.repo, dir) {
		g.addTarget(filepath.ToSlash(dir))
	}
}

func (g *gitDirExcluder) noteNestedWorkingTree(dir string) {
	if dir == "" {
		return
	}
	if g.nestedWorktrees == nil {
		g.nestedWorktrees = map[string]struct{}{}
	}
	g.nestedWorktrees[dir] = struct{}{}
}

// nestedWorkingTree is asked only after observe. Gitfiles and directory links
// reuse its confined, same-volume target validation. An ordinary .git directory
// must pass the standalone structure test; a name or bogus gitfile is not enough
// to hide the source beside it. Do not resolve a fresh redirect here.
func (g *gitDirExcluder) nestedWorkingTree(dir string) bool {
	if _, ok := g.nestedWorktrees[dir]; ok {
		return true
	}
	marker := filepath.Join(g.repo, filepath.FromSlash(dir), ".git")
	info, err := lstatSameVolumePath(g.repo, marker)
	return err == nil && info.IsDir() && !pathMayRedirect(info) && looksLikeGitDirWithBudget(marker, g.admitPointerRead)
}

// foldedGitDirName reports whether dir's last component is a differently-cased
// spelling of `.git` that the filesystem folds onto the real thing. On macOS
// (APFS/HFS+) and Windows a directory physically named `.GIT` IS the
// repository's git directory — reading `.GIT/config` reads `.git/config` — but
// the component test in excluded() compares exactly, and an incomplete or
// corrupt one carries no HEAD for the structural test to find, so it passed
// both. Asking foldsCase, rather than runtime.GOOS, keeps a genuinely distinct
// `.GIT` on a case-sensitive filesystem indexable: there it is not an alias of
// anything, and excluding it would drop first-party content.
func foldedGitDirName(repo, dir string) bool {
	name := path.Base(filepath.ToSlash(dir))
	if name == ".git" || !strings.EqualFold(name, ".git") {
		return false
	}
	return foldsCase(repo, filepath.ToSlash(dir))
}

// addTarget records one repo-relative git directory under every spelling the
// filesystem accepts for it, so the verdict does not depend on which of the two
// producers — the pointer's text or the listing — supplied the path.
//
// A SYMLINK is the second such spelling, and the one the listing never uses. Git
// resolves a `gitdir:` target with real_pathdup() — read_gitfile_gently() ends
// there — so `gitdir: admin-link` with `admin-link -> .real-git` names
// `.real-git`, and that is the directory whose config holds the credential and
// the one the listing walks: neither `git ls-files --others` nor the filesystem
// walk descends a symlink, so nothing is ever listed under `admin-link/`.
// Recording the link's own spelling alone left `.real-git/config` indexable, and
// the structural rule could not rescue it — the pointer rule exists precisely
// for a target whose HEAD is missing or corrupt, which is the state that makes
// git refuse the worktree and the filesystem fallback run.
//
// Verified on git 2.54.0: after `git init --separate-git-dir=.real-git .`,
// `ln -s .real-git admin-link` and `printf 'gitdir: admin-link\n' > .git`,
// `git rev-parse --git-dir` answers `<worktree>/.real-git`, and
// `git ls-files --others --directory` lists `.real-git/` as ordinary untracked
// content.
//
// Both spellings are kept rather than one: the link's own path is what the
// pointer named and what a differently-shaped listing could still carry, and a
// target that resolves OUTSIDE the repository adds nothing to exclude.
func (g *gitDirExcluder) addTarget(target string) {
	g.recordTarget(target)
	if resolved, ok := symlinkResolvedRel(g.repo, target); ok && resolved != target {
		g.recordTarget(resolved)
	}
}

// gitDirRootTarget is the repo-relative spelling of the repository root, which
// containedRel reports for a pointer that names the root itself.
const gitDirRootTarget = "."

// recordTarget stores one spelling of a git directory, plus its folded form
// where the filesystem itself folds case.
//
// The repository ROOT is the one target that cannot be stored as a prefix: every
// path in the listing is under it, so recording it would exclude the whole
// snapshot — the source the caller asked for included — which is the
// over-suppression this rule has already had to be narrowed back from twice.
// recordGitDirRootEntries takes that case instead, and this is the single place
// every spelling passes through, so neither producer — a pointer's text, its
// symlink-resolved form, a `.git` link — can put "." into targets by another
// route.
func (g *gitDirExcluder) recordTarget(target string) {
	if target == gitDirRootTarget {
		g.recordGitDirRootEntries()
		return
	}
	g.targets[target] = struct{}{}
	// Windows paths returned by openSameVolumePath already carry the physical
	// spelling obtained from the opened handle. Do not add Go's generic Unicode
	// fold key there: NTFS's volume-specific upcase table is not the same
	// equivalence relation (for example, it aliases Greek capital sigma with
	// small sigma but keeps final sigma distinct). Collapsing all three through
	// cases.Fold would let one real git directory suppress a distinct ordinary
	// source tree. Exact physical spellings are both sufficient and narrower on
	// Windows; the probes below remain necessary on filesystems such as APFS,
	// where the opened path does not provide that canonical spelling.
	if runtime.GOOS == "windows" {
		return
	}
	caseFolded := foldsCase(g.repo, target)
	normalizationFolded := foldsNormalization(g.repo, target)
	if caseFolded {
		g.foldedTargets[unicodeCaseFoldKey(target)] = struct{}{}
	}
	if normalizationFolded {
		g.normalizedTargets[norm.NFD.String(target)] = struct{}{}
	}
	if caseFolded && normalizationFolded {
		g.foldedNormalizedTargets[unicodeFoldedNFDKey(target)] = struct{}{}
	}
}

// gitDirRootEntryNames are the top-level names that belong to a git directory
// rather than to a worktree. They come from git's own two lists — path.c's
// `common_list[]`, which is what git shares between worktrees through
// `commondir`, and the per-git-directory files setup.c and the sequencer write
// beside it — and, for everything below the first group, from asking the real
// git binary what it leaves behind:
// TestGitDirRootEntryNamesCoversEveryNameGitWrites drives git through the
// operations that park state in a git directory and fails naming any top-level
// entry this list does not cover. `objects`, `refs` and `HEAD` are
// is_git_directory()'s own three.
//
// That oracle is the lock, and it exists because reading git's source once is
// exactly what let `reftable` through: a repository initialized with
// `--ref-format=reftable` keeps its whole ref store — and its reflogs, which the
// loose layout keeps in `logs/` and this list therefore already excluded — under
// `reftable/`, and a list written against the loose layout had never heard of
// the name. Verified on git 2.54.0: `git init --ref-format=reftable` writes
// `reftable/tables.list` and the `*.ref` tables, and with `gitdir: .` at the
// root `git ls-files --others --directory` lists `reftable/` as ordinary
// untracked content.
//
// This list is consulted in exactly one situation: a `.git` pointer names the
// repository ROOT and that root carries objects/ and refs/, so the git directory
// and the worktree are one directory and there is no prefix that separates them.
// Excluding by name is the narrow half of that — `config` and `logs/` hold the
// credential, `src/app.go` is still the caller's source and stays indexed —
// where excluding the root itself would return nothing at all.
//
// An ordinary repository never reaches it: a project whose root holds a `config`
// file keeps it, because nothing there says the root is a git directory.
var gitDirRootEntryNames = []string{
	// is_git_directory() and the per-worktree files.
	"HEAD", "index", "ORIG_HEAD", "FETCH_HEAD", "MERGE_HEAD", "CHERRY_PICK_HEAD",
	"REVERT_HEAD", "BISECT_LOG", "COMMIT_EDITMSG", "MERGE_MSG", "SQUASH_MSG",
	"sequencer", "rebase-merge", "rebase-apply", "commondir", "gitdir",
	// path.c common_list[].
	"branches", "common", "config", "gc.pid", "hooks", "info", "logs",
	"lost-found", "modules", "objects", "packed-refs", "refs", "remotes",
	"rr-cache", "shallow", "svn", "worktrees",
	// The description git init writes, and the config include git 2.46+ writes.
	"description", "config.worktree",
	// The reftable ref store, which replaces loose refs, `packed-refs` AND the
	// `logs/` reflogs for a repository initialized with `--ref-format=reftable`.
	"reftable",
	// In-progress operation state the oracle above observed git 2.54.0 write:
	// a conflicted merge (`AUTO_MERGE`, `MERGE_MODE`), rerere's record of it
	// (`MERGE_RR`), an autostashed merge (`MERGE_AUTOSTASH`), a stopped rebase
	// (`REBASE_HEAD`), a bisect with and without a checkout (`BISECT_START`,
	// `BISECT_TERMS`, `BISECT_NAMES`, `BISECT_EXPECTED_REV`,
	// `BISECT_ANCESTORS_OK`, `BISECT_HEAD`), a conflicted notes merge
	// (`NOTES_MERGE_REF`, `NOTES_MERGE_WORKTREE`, `NOTES_MERGE_PARTIAL`), and the
	// two buffers git hands an editor (`TAG_EDITMSG`, `EDIT_DESCRIPTION`).
	"AUTO_MERGE", "MERGE_MODE", "MERGE_RR", "MERGE_AUTOSTASH", "REBASE_HEAD",
	"BISECT_START", "BISECT_TERMS", "BISECT_NAMES", "BISECT_EXPECTED_REV",
	"BISECT_ANCESTORS_OK", "BISECT_HEAD",
	"NOTES_MERGE_REF", "NOTES_MERGE_WORKTREE", "NOTES_MERGE_PARTIAL",
	"TAG_EDITMSG", "EDIT_DESCRIPTION",
	// lockfile.c's transient `.lock` siblings of the files above. The oracle
	// above cannot plant these itself — git removes each one when the
	// operation that held it finishes cleanly — but a crashed or killed git
	// process leaves one behind exactly where these names say, still holding
	// the credentialed content of the file it was about to replace.
	// config.worktree.lock is the same lock discipline applied to
	// config.worktree above: `git config --worktree` (or any write to a
	// per-worktree config git 2.46+ splits out) creates this sibling while
	// rewriting it, and a crash or kill mid-write leaves it holding the
	// complete rewritten worktree config, credentials included, exactly like
	// config.lock does for the main config.
	"config.lock", "config.worktree.lock", "index.lock", "HEAD.lock", "packed-refs.lock", "shallow.lock",
}

// gitDirRootEntryPrefixes are the git-owned top-level names whose full
// spelling is not fixed, so no exact string in gitDirRootEntryNames can name
// them. `git update-index --split-index` writes `sharedindex.<hash>` beside
// `index`, with a fresh content-addressed hash each time the shared index
// changes; matching by name alone would need to enumerate every hash git
// could ever write. Verified on git 2.54.0: `git update-index --split-index`
// at a repository root that doubles as its own git directory leaves
// `sharedindex.<40-or-64-hex-chars>` there, and `git ls-files --others
// --directory` does not list it (it is git index state, not worktree
// content) while a name-only exact-match excluder does not recognize it
// either and leaves it in the source listing. See isGitSharedIndexName below
// for how the variable part is actually validated.

// gitSharedIndexNameSuffixLens are the hash-hex-digit lengths git's own
// object-id formats produce: 40 for SHA-1, 64 for the newer SHA-256 repository
// format. A bare `strings.HasPrefix(name, "sharedindex.")` check accepted ANY
// name starting that way, so a legitimate tracked source file that happens to
// share the prefix -- `sharedindex.go`, `sharedindex.test.ts` -- was silently
// treated as git-owned and excluded whenever a pointer made the repository
// root double as its own git directory. Requiring the suffix to be exactly
// one of these lengths of lowercase hex digits, matching what
// `update-index --split-index` actually writes, is what tells the two apart.
var gitSharedIndexNameSuffixLens = map[int]bool{40: true, 64: true}

// isGitSharedIndexName reports whether name is a `sharedindex.<hash>` file as
// written by `git update-index --split-index`, not merely something that
// starts with that prefix.
func isGitSharedIndexName(name string) bool {
	const prefix = "sharedindex."
	if !strings.HasPrefix(name, prefix) {
		return false
	}
	suffix := name[len(prefix):]
	if !gitSharedIndexNameSuffixLens[len(suffix)] {
		return false
	}
	for _, r := range suffix {
		isHex := (r >= '0' && r <= '9') || (r >= 'a' && r <= 'f')
		if !isHex {
			return false
		}
	}
	return true
}

// canonicalGitSharedIndexName derives Git's lowercase sharedindex.<hash>
// spelling with Unicode simple folding. The fold is only a candidate: the
// Windows caller must still prove the listed and canonical names are the same
// file, because NTFS's per-volume case table is not identical to Go's Unicode
// relation and a case-sensitive directory may contain both.
func canonicalGitSharedIndexName(name string) (string, bool) {
	folded := unicodeCaseFoldKey(name)
	return folded, isGitSharedIndexName(folded)
}

func (g *gitDirExcluder) isGitSharedIndexEntry(name string) bool {
	if isGitSharedIndexName(name) {
		return true
	}
	if runtime.GOOS != "windows" {
		return false
	}
	canonical, ok := canonicalGitSharedIndexName(name)
	if !ok {
		return false
	}
	if !g.admitRootIdentityProbes(2) {
		return true
	}
	canonicalInfo, err := g.lstatRootEntry(canonical)
	if err != nil {
		return false
	}
	listedInfo, err := g.lstatRootEntry(name)
	return err == nil && os.SameFile(canonicalInfo, listedInfo)
}

// recordGitDirRootEntries excludes the git directory's own top-level entries
// when the repository root IS the git directory a pointer named.
//
// Only entries that exist are recorded, so the excluder carries nothing for a
// repository this never fires on, and `excluded()` keeps comparing whole
// components against a map as it did.
func (g *gitDirExcluder) recordGitDirRootEntries() {
	g.gitDirRoot = true
	for _, name := range gitDirRootEntryNames {
		// A mount point the preflight skipped is never looked up: an Lstat of
		// one can activate an NFS, FUSE or autofs filesystem (see
		// errPathCrossesKnownMount). The walk prunes it unread anyway; its name
		// is still excluded, so the verdict does not rest on that.
		if g.inSkippedMount != nil && g.inSkippedMount(name) {
			g.targets[name] = struct{}{}
			continue
		}
		entry := filepath.Join(g.repo, name)
		info, err := os.Lstat(entry)
		if err != nil {
			continue
		}
		if runtime.GOOS == "windows" {
			g.rootEntryIdentities[name] = info
		}
		g.recordTarget(name)
	}
}

func (g *gitDirExcluder) isGitDirRootEntry(name string) bool {
	if runtime.GOOS != "windows" {
		return false
	}
	if match, ok := g.rootEntryMatchCache[name]; ok {
		return match
	}
	if !g.admitRootIdentityProbes(1) {
		return true
	}
	listedInfo, err := g.lstatRootEntry(name)
	match := false
	if err == nil {
		for _, canonical := range gitDirRootEntryNames {
			if info, ok := g.rootEntryIdentities[canonical]; ok && os.SameFile(info, listedInfo) {
				match = true
				break
			}
		}
	}
	if len(g.rootEntryMatchCache) >= maxListedDirectoryObservations ||
		len(name)+1 > maxListedDirectoryBytes-g.rootEntryMatchBytes {
		g.listedObservationExceeded = true
		return true
	}
	g.rootEntryMatchCache[name] = match
	g.rootEntryMatchBytes += len(name) + 1
	return match
}

func (g *gitDirExcluder) admitRootIdentityProbes(count int) bool {
	if g.listedObservationExceeded || count > maxGitRootIdentityProbes-g.rootIdentityProbes {
		g.listedObservationExceeded = true
		return false
	}
	g.rootIdentityProbes += count
	return true
}

// lstatRootEntry is one exact, no-follow probe beneath the caller-selected
// repository root. The candidate is always a single listed root component, so
// an attacker cannot insert an ancestor redirect here; using one OS lstat also
// avoids multiplying the repository's absolute depth by every listed file.
func (g *gitDirExcluder) lstatRootEntry(name string) (os.FileInfo, error) {
	native := filepath.FromSlash(name)
	if native == "" || filepath.Base(native) != native {
		return nil, fs.ErrInvalid
	}
	return os.Lstat(filepath.Join(g.repo, native))
}

// symlinkResolvedRel reports <repo>/<target> with every symlink resolved, as a
// repo-relative slash path, when the result is still inside the repository.
//
// The repository root is resolved too, and not only as a fallback: a checkout
// reached through a symlinked path (macOS `/tmp` -> `/private/tmp`, a symlinked
// worktree) makes the resolved target and the caller's root spell one directory
// two ways, and comparing them unresolved reports "outside" for a directory that
// is plainly inside. Resolution before the containment test is also the order
// that matters — filepath.Abs and filepath.Join clean `..` LEXICALLY, before any
// link resolves, so a link pointing out of the tree can survive a purely
// lexical containment check.
func symlinkResolvedRel(repo, target string) (string, bool) {
	targetPath := filepath.Join(repo, filepath.FromSlash(target))
	targetFile, resolvedTarget, err := openSameVolumePath(repo, targetPath)
	if err != nil {
		return "", false
	}
	_ = targetFile.Close()
	if rel, inside := containedRel(repo, resolvedTarget); inside {
		return rel, true
	}
	repoFile, resolvedRepo, err := openSameVolumePath(repo, repo)
	if err != nil {
		return "", false
	}
	_ = repoFile.Close()
	return containedRel(resolvedRepo, resolvedTarget)
}

// foldsCase reports whether the filesystem holding <repo>/<target> resolves that
// same directory under a differently-cased spelling of the WHOLE repo-relative
// path. macOS (APFS/HFS+ by default) and Windows fold case; ext4, XFS and btrfs
// do not. Three properties matter here:
//
//   - It asks the filesystem instead of guessing from runtime.GOOS, because one
//     machine can mount both kinds.
//   - It compares identity (os.SameFile), not mere existence, so a genuinely
//     distinct sibling of another case is never mistaken for the same directory
//     and no innocent path is excluded on a case-sensitive filesystem.
//   - It re-spells every component, not just the last one, because the case a
//     pointer differs in is usually an ANCESTOR (`STATE/.dep-git`), and a leaf
//     that carries no letters at all (`state/42`) has no other spelling to
//     compare.
//
// A path with no letters anywhere has exactly one spelling, so there is nothing
// to fold and false is the right answer.
func foldsCase(repo, target string) bool {
	info, err := lstatSameVolumePath(repo, filepath.Join(repo, filepath.FromSlash(target)))
	if err != nil {
		return false
	}
	for _, spelling := range [2]string{unicodeCaseFoldKey(target), strings.ToUpper(target)} {
		if spelling == target {
			continue
		}
		other, otherErr := lstatSameVolumePath(repo, filepath.Join(repo, filepath.FromSlash(spelling)))
		if otherErr != nil {
			continue
		}
		if os.SameFile(info, other) {
			return true
		}
	}
	return false
}

func unicodeCaseFoldKey(value string) string {
	return cases.Fold().String(value)
}

func unicodeFoldedNFDKey(value string) string {
	return norm.NFD.String(unicodeCaseFoldKey(value))
}

// foldsNormalization reports whether the filesystem resolves canonically
// equivalent Unicode spellings of <repo>/<target> to the same entry. Default
// APFS does, so a pointer may carry a decomposed spelling while Git's listing
// carries the composed spelling (or vice versa). Exact and case-only maps miss
// that alias even though opening either path reads the same credentialed git
// directory. The identity check keeps distinct names distinct on filesystems
// that do not normalize names.
func foldsNormalization(repo, target string) bool {
	info, err := lstatSameVolumePath(repo, filepath.Join(repo, filepath.FromSlash(target)))
	if err != nil {
		return false
	}
	for _, spelling := range [2]string{norm.NFC.String(target), norm.NFD.String(target)} {
		if spelling == target {
			continue
		}
		other, otherErr := lstatSameVolumePath(repo, filepath.Join(repo, filepath.FromSlash(spelling)))
		if otherErr == nil && os.SameFile(info, other) {
			return true
		}
	}
	return false
}

// looksLikeGitDir reports whether a directory is a git directory by its own
// contents, applying the same three tests git's own is_git_directory() applies:
// a VALID HEAD, an objects/ directory and a refs/ directory. HEAD is tested
// first, so the ordinary answer costs one lstat — only a directory that actually
// holds a HEAD is ever read — and a path that is not a directory at all fails it
// immediately.
//
// A `commondir` git refuses to read is refused here too, which is where this
// rule and the pointer rule below part company: git dies on such a directory, so
// nothing licenses excluding it, and treating it as though no `commondir` were
// there dropped an ordinary tree that merely carried the three names.
func looksLikeGitDir(dir string) bool {
	return looksLikeGitDirWithBudget(dir, nil)
}

func looksLikeGitDirWithBudget(dir string, admitRead func(int64) bool) bool {
	if !validGitHEAD(filepath.Join(dir, "HEAD")) {
		return false
	}
	// A `commondir` git refuses to read makes git refuse the whole git
	// directory, so it is not a git directory here either. Falling back to dir
	// instead called an ordinary fixture tree carrying HEAD, objects/ and refs/
	// a git directory and dropped it from every snapshot.
	common, state := gitCommonDirStateWithBudget(dir, admitRead)
	return state == gitCommonDirResolved && hasObjectsAndRefs(common)
}

// hasGitDirStructure is is_git_directory() with the HEAD test removed: the
// objects/ and refs/ directories, resolved through `commondir` exactly as git
// resolves them.
//
// It is what the POINTER rule asks of a target, and the split is the whole
// reason the two rules are not one function. On its own the structure is not
// enough to call a directory a git directory — `testdata/parser/{objects,refs}`
// is ordinary program text — which is why the standalone rule keeps git's HEAD
// test. A `gitdir:` pointer naming the directory is the second, independent
// piece of evidence, and it is what lets the HEAD test be dropped here: the
// pointer rule exists precisely to carry a git directory whose HEAD is missing
// or corrupt, which is the state that makes git refuse the worktree and the
// filesystem fallback run in the first place.
//
// The same reasoning decides the `commondir` git will not read, and it decides
// it the other way round from looksLikeGitDir: there the refusal means git says
// "not a git directory" and there is nothing to hide, here the pointer already
// says otherwise and the refusal is just more of the damage this rule exists to
// survive.
func hasGitDirStructure(dir string) bool {
	return hasGitDirStructureWithBudget(dir, nil) == gitDirStructurePresent
}

type gitDirStructureState uint8

const (
	gitDirStructureAbsent gitDirStructureState = iota
	gitDirStructurePresent
	gitDirStructureUnknown
)

func hasGitDirStructureWithBudget(dir string, admitRead func(int64) bool) gitDirStructureState {
	common, state := gitCommonDirStateWithBudget(dir, admitRead)
	if state == gitCommonDirBudgetUnknown {
		return gitDirStructureUnknown
	}
	if state != gitCommonDirResolved {
		// A `commondir` git will not read is the same class of damage as the
		// missing HEAD this rule already carries: git refuses the repository,
		// which is what makes the fallback run, while the config keeps the
		// credential. The pointer is the evidence, so look in the directory
		// itself rather than declaring it ordinary content.
		common = dir
	}
	if hasObjectsAndRefs(common) {
		return gitDirStructurePresent
	}
	return gitDirStructureAbsent
}

// sameVolume reports whether a and b name the same Windows volume. Windows
// drive letters and UNC share roots are case-INSENSITIVE ("C:" and "c:" are
// one volume; "\\HOST\Share" and "\\host\share" are one share), but
// filepath.VolumeName preserves whatever spelling the string carries. A raw
// `!=` comparison rejected a target spelled with different case than the
// path being compared against — a false "different volume", which for a
// git-directory pointer meant the false positive went the SAFE direction
// (refuse a real git directory) except at the ONE call site
// (hasGitDirStructure's HEAD-less recovery path) where an over-eager refusal
// left a target with real objects/refs and an invalid HEAD unrecovered, so
// its git-owned entries stayed indexable instead of excluded. VolumeName is
// "" for every relative and POSIX-absolute path, and EqualFold("", "") is
// true, so this is a no-op off Windows and for two relative paths.
func sameVolume(a, b string) bool {
	return strings.EqualFold(filepath.VolumeName(a), filepath.VolumeName(b))
}

// maxSymlinkChainHops bounds how many symlink levels safeStatThroughSymlinks
// follows itself. Linux's own kernel limit is 40; this is that same
// conservative ceiling, used here only to guarantee termination rather than
// to match any particular OS's exact behavior for a pathological chain.
const maxSymlinkChainHops = 40

// safeStatThroughSymlinks resolves path exactly like os.Stat would — following
// every symlink hop to its terminal target — but walks the chain manually, ONE
// HOP AT A TIME, checking EVERY intermediate hop's volume before ever asking
// the kernel to resolve it further.
//
// Checking only the FIRST hop's target and then handing the ORIGINAL path to
// os.Stat/filepath.EvalSymlinks is not enough: a same-volume local symlink or
// junction can itself point at a second symlink that names a UNC share, and
// the kernel's own symlink-following inside that one Stat/EvalSymlinks call
// resolves EVERY hop to satisfy its own answer — including the second one —
// before this function's caller ever sees that an intermediate hop existed.
// That is exactly how the single-hop guards on `.git`, `commondir`, and
// `objects`/`refs` could still be walked into dialing SMB with ambient
// credentials: not through the entry itself, but through a same-volume local
// redirect placed one hop before the network share.
//
// errSymlinkChainOffVolume is safeStatThroughSymlinks' sentinel for "a hop in
// the chain names a different volume than base (or the chain is implausibly
// deep)" — a definitive answer, not an inability to look, so callers must NOT
// treat it the way they treat fs.ErrPermission (an unresolved unknown that
// promoteUnverifiedGitDirs' fail-closed path exists for).
var errSymlinkChainOffVolume = errors.New("symlink chain resolves off the expected volume")

var errPathRedirectUnreadable = errors.New("path redirect could not be inspected")

// errPathCrossesKnownMount distinguishes a mount-table rejection from the
// descriptor-level device check that backs it up. The mount check must happen
// first: asking Lstat about an NFS/SMB/autofs mount point can activate that
// filesystem before its different device identity is available to reject.
var errPathCrossesKnownMount = fmt.Errorf("%w: path crosses a known mount point", errSymlinkChainOffVolume)

// errWorktreeMountPoint narrows errPathCrossesKnownMount to the one shape the
// worktree preflight may skip instead of failing closed: the directory being
// opened is itself a mount-table entry, and no directory on the way to it from
// the held root is. Nothing at or below that mount point has been looked up.
// It still matches errSymlinkChainOffVolume and errPathCrossesKnownMount, so
// every other sweep keeps treating it exactly as it did before.
var errWorktreeMountPoint = fmt.Errorf("%w: directory is itself a mount point", errPathCrossesKnownMount)

// base is the volume every hop must match; a hop landing on a different
// volume aborts immediately, with no further Stat or Readlink issued on it or
// anything beyond it. The error is the raw OS error from whichever hop failed
// (ErrNotExist for a dangling link, ErrPermission for one this process could
// not traverse), or errSymlinkChainOffVolume when every hop was reachable but
// one left the volume — callers that distinguish "absent" from "hidden" need
// that difference preserved rather than collapsed to a single bool.
func safeStatThroughSymlinks(base, path string) (os.FileInfo, error) {
	file, _, err := openSameVolumePath(base, path)
	if err != nil {
		return nil, err
	}
	defer file.Close()
	return file.Stat()
}

// sameVolumePathResolver resolves paths beneath one held filesystem root. A
// metadata validation checks several fixed paths and may recursively inspect
// thousands of alternates, so it creates one resolver and reuses both the
// traversal anchor and os.Root instead of rediscovering the same volume for
// every path.
type sameVolumePathResolver struct {
	baseAbs      string
	baseResolved string
	anchor       pathTraversalAnchor
	root         *os.Root
	mounts       pathMountGuard
	// commandDir is the directory string the provider's Git commands run in:
	// the absolute, unresolved --repo path. It equals baseAbs except when
	// repository discovery swaps in a resolver rooted at the physical path; the
	// lazy-fetch version probe must still run at the logical path (and PWD) the
	// commands use, because a version-manager shim selects Git by that path.
	commandDir string
}

func newSameVolumePathResolver(base string) (*sameVolumePathResolver, error) {
	baseAbs, err := filepath.Abs(base)
	if err != nil {
		return nil, err
	}
	anchor, resolvedBase, err := newPathTraversalAnchor(baseAbs, baseAbs)
	if err != nil {
		return nil, err
	}
	root, err := os.OpenRoot(anchor.root)
	if err != nil {
		return nil, err
	}
	mounts, err := newPathMountGuard(anchor.root, resolvedBase)
	if err != nil {
		_ = root.Close()
		return nil, err
	}
	return &sameVolumePathResolver{baseAbs: baseAbs, baseResolved: resolvedBase, anchor: anchor, root: root, mounts: mounts, commandDir: baseAbs}, nil
}

func (r *sameVolumePathResolver) Close() error {
	return r.root.Close()
}

// open resolves path one component at a time beneath the resolver's os.Root.
// Inspecting only the final path with Lstat is insufficient: the kernel follows
// an ancestor junction before reporting that final component, which let an
// in-repository path redirect to UNC and dial SMB before the caller could
// inspect it. Rooted Lstat/Readlink keeps every probe on the original volume;
// the final Open returns a held handle so callers need not reopen a checked
// pathname.
func (r *sameVolumePathResolver) open(path string) (*os.File, string, error) {
	return r.openWithLeafPolicy(path, false)
}

// When requireRegularLeaf is set, reject a link or special file at the final
// component before following the link or opening the file.
func (r *sameVolumePathResolver) openWithLeafPolicy(path string, requireRegularLeaf bool) (*os.File, string, error) {
	return r.openChecked(path, requireRegularLeaf, false)
}

func (r *sameVolumePathResolver) openChecked(path string, requireRegularLeaf, regularTarget bool) (*os.File, string, error) {
	if !filepath.IsAbs(path) {
		path = trimTrailingPathSeparators(r.baseAbs) + string(filepath.Separator) + path
	}

	components, ok := r.anchor.components(path)
	if !ok {
		return nil, "", errSymlinkChainOffVolume
	}
	resolved := make([]string, 0, len(components))
	hops := 0
	for len(components) > 0 {
		component := components[0]
		components = components[1:]
		switch component {
		case "", ".":
			continue
		case "..":
			if len(resolved) == 0 {
				return nil, "", errSymlinkChainOffVolume
			}
			resolved = resolved[:len(resolved)-1]
			continue
		}

		candidateParts := append(append([]string(nil), resolved...), component)
		candidate := filepath.Join(candidateParts...)
		if err := r.mounts.beforeLookup(candidate); err != nil {
			return nil, "", err
		}
		info, statErr := r.root.Lstat(candidate)
		if statErr != nil {
			return nil, "", statErr
		}
		if !r.anchor.allows(info) {
			return nil, "", errSymlinkChainOffVolume
		}
		if requireRegularLeaf && len(components) == 0 && !info.Mode().IsRegular() {
			return nil, "", os.ErrInvalid
		}
		if !pathMayRedirect(info) {
			if regularTarget && len(components) == 0 && !info.Mode().IsRegular() {
				return nil, "", errNotRegular
			}
			resolved = append(resolved, component)
			continue
		}
		hops++
		if hops > maxSymlinkChainHops {
			return nil, "", errSymlinkChainOffVolume
		}
		target, readErr := r.root.Readlink(candidate)
		if readErr != nil {
			return nil, "", fmt.Errorf("%w: %v", errPathRedirectUnreadable, readErr)
		}
		target = filepath.FromSlash(target)
		if absoluteTarget, absolute := linkAbsolutePath(r.baseAbs, target); absolute {
			targetComponents, inside := r.anchor.components(absoluteTarget)
			if !inside {
				return nil, "", errSymlinkChainOffVolume
			}
			resolved = resolved[:0]
			components = append(targetComponents, components...)
			continue
		}
		components = append(splitNativePathComponents(target), components...)
	}

	rel := "."
	if len(resolved) > 0 {
		rel = filepath.Join(resolved...)
	}
	if err := r.mounts.beforeLookup(rel); err != nil {
		return nil, "", err
	}
	file, err := openRootBoundedRegularFile(r.root, rel)
	if err != nil {
		return nil, "", err
	}
	openedInfo, err := file.Stat()
	if err != nil {
		_ = file.Close()
		return nil, "", err
	}
	if !r.anchor.allows(openedInfo) {
		_ = file.Close()
		return nil, "", errSymlinkChainOffVolume
	}
	resolvedPath, err := canonicalOpenedPath(file, filepath.Join(r.anchor.root, rel), r.anchor)
	if err != nil {
		_ = file.Close()
		return nil, "", err
	}
	return file, resolvedPath, nil
}

// beforeLookup applies the mount-table guard to one absolute or base-relative
// path before a caller performs its own descriptor-relative metadata lookup.
func (r *sameVolumePathResolver) beforeLookup(path string) error {
	if !filepath.IsAbs(path) {
		path = trimTrailingPathSeparators(r.baseAbs) + string(filepath.Separator) + path
	}
	components, ok := r.anchor.components(path)
	if !ok {
		return errSymlinkChainOffVolume
	}
	rel := "."
	if len(components) > 0 {
		rel = filepath.Join(components...)
	}
	return r.mounts.beforeLookup(rel)
}

// openSameVolumePath preserves the one-shot helper used outside metadata
// validation. Multi-path validation uses sameVolumePathResolver directly.
func openSameVolumePath(base, path string) (*os.File, string, error) {
	resolver, err := newSameVolumePathResolver(base)
	if err != nil {
		return nil, "", err
	}
	defer resolver.Close()
	return resolver.open(path)
}

// GitCeilingPathResolution tells repository discovery whether a ceiling path
// was resolved, failed the way Git's realpath would fail, was deliberately
// refused before a potentially off-volume lookup, or lacks a platform guard.
type GitCeilingPathResolution uint8

const (
	GitCeilingPathUnresolvable GitCeilingPathResolution = iota
	GitCeilingPathResolved
	GitCeilingPathUnsafe
	GitCeilingPathUnsupported
)

// GitCeilingPathResolver keeps one guarded filesystem root open throughout
// implicit repository discovery. Reusing it matters beyond efficiency: a
// caller-controlled path must not be canonicalized safely and then reopened by
// name with os.Stat/Lstat after a redirect has been swapped into place.
type GitCeilingPathResolver struct {
	resolver *sameVolumePathResolver
}

// GitAbsolutePath applies Git's platform-specific absolute-path grammar and
// returns the native absolute spelling it denotes. On Windows this includes
// rooted paths on the current drive and drive-prefixed paths without a slash,
// both of which filepath.IsAbs rejects even though Git accepts them.
func GitAbsolutePath(base, value string) (string, bool) {
	return gitAbsolutePath(base, value)
}

// GitAbsolutePathNeedsFailClosed reports a Git absolute spelling that the
// platform accepts but Go cannot safely normalize for guarded traversal.
func GitAbsolutePathNeedsFailClosed(value string) bool {
	return gitAbsolutePathNeedsFailClosed(value)
}

// NewGitCeilingPathResolver anchors a guarded discovery walk at base.
func NewGitCeilingPathResolver(base string) (*GitCeilingPathResolver, GitCeilingPathResolution) {
	resolver, err := newSameVolumePathResolver(base)
	if err != nil {
		if errors.Is(err, errPathMountGuardUnsupported) {
			return nil, GitCeilingPathUnsupported
		}
		return nil, GitCeilingPathUnsafe
	}
	return &GitCeilingPathResolver{resolver: resolver}, GitCeilingPathResolved
}

// Close releases the resolver's held filesystem root.
func (r *GitCeilingPathResolver) Close() error {
	return r.resolver.Close()
}

// Canonicalize returns path's physical spelling without leaving the filesystem
// that contains the resolver's base. Git normally canonicalizes
// GIT_CEILING_DIRECTORIES entries before repository discovery, but its generic
// pathname resolution can probe a caller-supplied network path. The guarded
// component walk preserves local symlink semantics while rejecting mount,
// volume, and UNC redirects before following them.
func (r *GitCeilingPathResolver) Canonicalize(path string) (string, GitCeilingPathResolution) {
	opened, resolved, err := r.resolver.open(path)
	if err != nil {
		return "", gitCeilingPathResolution(err)
	}
	_ = opened.Close()
	return filepath.Clean(resolved), GitCeilingPathResolved
}

// HasGitEntry opens dir through the guarded resolver, then enumerates that held
// directory handle for a .git entry. It deliberately does not close the
// checked parent and re-walk its
// pathname for Lstat: that gap would let a raced ancestor redirect the second
// walk into a nested network mount. Enumeration is bounded so a hostile
// directory cannot consume unbounded memory or time.
func (r *GitCeilingPathResolver) HasGitEntry(dir string) (bool, GitCeilingPathResolution) {
	entriesSeen, bytesSeen := 0, 0
	return r.hasGitEntryWithBudget(dir, &entriesSeen, &bytesSeen)
}

// hasGitEntryWithBudget shares one bounded directory-observation ledger across
// callers that inspect more than one directory during a single discovery walk.
func (r *GitCeilingPathResolver) hasGitEntryWithBudget(dir string, entriesSeen, bytesSeen *int) (bool, GitCeilingPathResolution) {
	opened, resolved, err := r.resolver.open(dir)
	if err != nil {
		return false, gitCeilingPathResolution(err)
	}
	defer opened.Close()
	expected := filepath.Clean(dir)
	equal := resolved == expected
	if runtime.GOOS == "windows" {
		equal = strings.EqualFold(resolved, expected)
	}
	if !equal {
		// The candidate changed identity after the physical discovery path
		// was chosen, so its relationship to the ceilings is now unknown.
		return false, GitCeilingPathUnsafe
	}

	const batchSize = 128
	for {
		names, readErr := opened.Readdirnames(batchSize)
		for _, name := range names {
			entryBytes := len(name) + 1
			if *entriesSeen >= maxListedDirectoryObservations || entryBytes > maxListedDirectoryBytes-*bytesSeen {
				return false, GitCeilingPathUnsafe
			}
			(*entriesSeen)++
			*bytesSeen += entryBytes
			if name == ".git" {
				return true, GitCeilingPathResolved
			}
			if strings.EqualFold(name, ".git") {
				// This is an alias on common Windows and macOS filesystems but a
				// different entry on a case-sensitive volume. Without a
				// descriptor-relative case-sensitivity query, refuse discovery:
				// accepting it could select a false child and let downstream Git
				// climb into the real parent after the ceiling is discarded.
				return false, GitCeilingPathUnsafe
			}
		}
		if errors.Is(readErr, io.EOF) {
			return false, GitCeilingPathResolved
		}
		if readErr != nil {
			return false, GitCeilingPathUnresolvable
		}
	}
}

func gitCeilingPathResolution(err error) GitCeilingPathResolution {
	if errors.Is(err, errSymlinkChainOffVolume) || errors.Is(err, errPathRedirectUnreadable) {
		return GitCeilingPathUnsafe
	}
	return GitCeilingPathUnresolvable
}

func splitNativePathComponents(value string) []string {
	return strings.FieldsFunc(filepath.ToSlash(value), func(r rune) bool { return r == '/' })
}

func trimTrailingPathSeparators(value string) string {
	for len(value) > 0 && os.IsPathSeparator(value[len(value)-1]) {
		value = value[:len(value)-1]
	}
	return value
}

// WorktreePathExists reports whether path, absolute or relative to repo, names an existing entry.
// It resolves path one component at a time on repo's own volume, so an ancestor that is a link
// or junction to a network share or another filesystem is rejected before the kernel follows it;
// os.Lstat on the whole path would follow every ancestor.
func WorktreePathExists(repo, path string) bool {
	_, err := lstatSameVolumePath(repo, path)
	return err == nil
}

func lstatSameVolumePath(base, path string) (os.FileInfo, error) {
	resolver, err := newSameVolumePathResolver(base)
	if err != nil {
		return nil, err
	}
	defer resolver.Close()
	return resolver.lstat(path)
}

func (r *sameVolumePathResolver) lstat(path string) (os.FileInfo, error) {
	parent, resolvedParent, err := r.open(filepath.Dir(path))
	if err != nil {
		return nil, err
	}
	_ = parent.Close()
	parentParts, ok := r.anchor.components(resolvedParent)
	if !ok {
		return nil, errSymlinkChainOffVolume
	}
	relParts := append(parentParts, filepath.Base(path))
	rel := filepath.Join(relParts...)
	if rel == "" {
		rel = "."
	}
	if err := r.mounts.beforeLookup(rel); err != nil {
		return nil, err
	}
	info, err := r.root.Lstat(rel)
	if err != nil {
		return nil, err
	}
	if !r.anchor.allows(info) {
		return nil, errSymlinkChainOffVolume
	}
	return info, nil
}

func readlinkSameVolumePath(base, path string) (string, error) {
	resolver, err := newSameVolumePathResolver(base)
	if err != nil {
		return "", err
	}
	defer resolver.Close()
	return resolver.readlink(path)
}

func (r *sameVolumePathResolver) readlink(path string) (string, error) {
	parent, resolvedParent, err := r.open(filepath.Dir(path))
	if err != nil {
		return "", err
	}
	_ = parent.Close()
	parentParts, ok := r.anchor.components(resolvedParent)
	if !ok {
		return "", errSymlinkChainOffVolume
	}
	relParts := append(parentParts, filepath.Base(path))
	rel := filepath.Join(relParts...)
	if rel == "" {
		rel = "."
	}
	if err := r.mounts.beforeLookup(rel); err != nil {
		return "", err
	}
	info, err := r.root.Lstat(rel)
	if err != nil {
		return "", err
	}
	if !r.anchor.allows(info) {
		return "", errSymlinkChainOffVolume
	}
	target, err := r.root.Readlink(rel)
	if err != nil {
		return "", fmt.Errorf("%w: %v", errPathRedirectUnreadable, err)
	}
	return target, nil
}

// hasObjectsAndRefs is the objects/ and refs/ half of is_git_directory(), asked
// of the directory git resolves them through.
//
// os.Stat, not os.Lstat, on the final read: git accepts a repository whose
// object store or refs tree is a symlink elsewhere, and Lstat would see the
// symlink rather than the directory and call a real git directory ordinary
// content. safeStatThroughSymlinks resolves the whole chain hop by hop instead
// of a bare os.Stat, so a target on a different volume (a UNC share on
// Windows) is rejected at whichever hop first reaches it, BEFORE the kernel
// ever follows that hop. Without this, a committed `objects -> \\host\share\x`
// — or an ordinary same-volume `objects -> local-link` where `local-link`
// itself points at a UNC share — inside an otherwise-ordinary directory would
// make this structural probe, which runs over every directory the sweep
// observes and not just ones a `.git` pointer already named, open an SMB
// connection to a server the scanned repository's own committed content
// names, with ambient credentials.
func hasObjectsAndRefs(common string) bool {
	for _, name := range []string{"objects", "refs"} {
		entry := filepath.Join(common, name)
		info, err := safeStatThroughSymlinks(common, entry)
		if err != nil || !info.IsDir() {
			return false
		}
	}
	return true
}

// gitJoinRelative joins a RELATIVE path git read out of a `.git` pointer or a
// `commondir` file onto the directory that held that file, the way git joins it.
//
// Git concatenates and lets the OS resolve: read_gitfile_gently() appends the
// `gitdir:` target onto the `.git` file's own directory prefix, and
// get_common_dir_noenv() appends the `commondir` target onto the git directory,
// and each hands the result straight to the kernel, which walks the components
// IN ORDER. `filepath.Join` cleans `..` LEXICALLY, before any link is consulted,
// so a `..` that FOLLOWS a symlink component names a different directory in the
// two schemes: git steps out of the link's TARGET, filepath.Join steps out of
// the link's own parent.
//
// Verified on git 2.54.0, with `nested/link -> sub/child`:
//
//	$ printf 'gitdir: link/../.real-git\n' > nested/.git
//	$ cd nested && git rev-parse --absolute-git-dir
//	<repo>/nested/sub/.real-git
//
// and the same shape for `commondir`, with `adm/link -> sub/child`:
//
//	$ printf 'link/../.common\n' > adm/commondir
//	$ git --git-dir=adm rev-parse --git-common-dir
//	<tmp>/adm/sub/.common
//
// Both lexical answers — `nested/.real-git`, `adm/.common` — name nothing on
// disk. On the pointer that meant NO target was recorded (observe() asks for git
// structure at the name, and the lexical name has none) and the HEAD-less git
// directory git really names was indexed with its credentialed config; on
// `commondir` it meant a linked worktree's administrative directory was called
// ordinary content.
//
// Keep the path uncleaned here. The rooted resolver that consumes this result
// walks its components in order, including `..` after a symlink, while refusing
// any off-volume hop before following it. If resolution later fails, git would
// call the target "not a git repository" too.
func gitJoinRelative(base, target string) string {
	return trimTrailingPathSeparators(base) + string(filepath.Separator) + target
}

// gitCommonDir reports the directory git resolves `objects` and `refs` THROUGH
// when deciding whether dir is a git directory — git's own get_common_dir(),
// which looksLikeGitDir must apply or it disagrees with git in both directions.
//
// Without it a linked worktree's administrative git directory — HEAD and
// `commondir` present, no local objects/ or refs/, which git accepts — is
// classified as ordinary content and its files stay indexable; and a source
// fixture carrying HEAD plus its own objects/ and refs/ alongside a stale
// `commondir`, which git REJECTS, is excluded from every worktree snapshot.
//
// ABSENT commondir: dir itself, as git does. PRESENT but unreadable — a
// zero-byte file, a directory, a dangling symlink — git dies rather than
// resolving anything, so the answer is neither a path nor dir but "git refuses
// this", and the caller decides what that is worth. Verified on git 2.54.0, all
// three refused:
//
//	fatal: failed to read adm/commondir: No such file or directory
//	fatal: failed to read admd/commondir: Is a directory
//
// Present, readable, and EMPTY AFTER THE BYTE RULE is a fourth case, and it is
// not the third: git's read only fails on a file it got nothing out of, so a
// `commondir` holding a bare newline — or a NUL as its first byte — is read
// successfully and leaves the common directory at dir. Verified on git 2.54.0,
// with `objects/` and `refs/` beside it:
//
//	$ printf '\n' > admG/commondir
//	$ git --git-dir=admG rev-parse --git-common-dir
//	<tmp>/admG                       <- dir itself, and the directory is ACCEPTED
//	$ printf '\0junkjunk\n' > admE/commondir
//	$ git --git-dir=admE rev-parse --git-dir
//	admE
//
// Folding that onto "git refuses" left a real git directory unexcluded, which is
// the same leak the NUL rule closes and reachable by the same one byte.
//
// Presence is lstat, because git's file_exists() is an lstat: os.Stat reports a
// dangling symlink as ENOENT, indistinguishable from absent, and that collapsed
// git's refusal into "resolve inside dir".
//
// Reading follows symlinks: git reads `commondir` through the ordinary stdio path,
// which follows a symlink, so a symlinked `commondir` names a common directory
// to git and the git directory holding it is a git directory. Refusing it —
// lstat plus a regular-file requirement — called a real linked worktree's
// administrative directory ordinary content and left its config and hooks
// indexable. Verified on git 2.54.0: with `adm/commondir` a symlink to a regular
// file, `git --git-dir=adm rev-parse --git-dir` succeeds and
// `--git-common-dir` resolves through the link.
func gitCommonDir(dir string) (string, bool) {
	return gitCommonDirWithBudget(dir, nil)
}

func gitCommonDirWithBudget(dir string, admitRead func(int64) bool) (string, bool) {
	common, state := gitCommonDirStateWithBudget(dir, admitRead)
	return common, state == gitCommonDirResolved
}

type gitCommonDirState uint8

const (
	gitCommonDirRefused gitCommonDirState = iota
	gitCommonDirResolved
	gitCommonDirBudgetUnknown
)

func gitCommonDirStateWithBudget(dir string, admitRead func(int64) bool) (string, gitCommonDirState) {
	resolver, err := newSameVolumePathResolver(dir)
	if err != nil {
		return "", gitCommonDirRefused
	}
	defer resolver.Close()
	return gitCommonDirStateWithResolver(resolver, dir, admitRead)
}

func gitCommonDirStateWithResolver(resolver *sameVolumePathResolver, dir string, admitRead func(int64) bool) (string, gitCommonDirState) {
	dirHandle, resolvedDir, err := resolver.open(dir)
	if err != nil {
		return "", gitCommonDirRefused
	}
	_ = dirHandle.Close()
	pointer := filepath.Join(resolvedDir, "commondir")
	// Presence is lstat, exactly as git's file_exists() decides it. os.Stat
	// cannot tell an absent `commondir` from a present but DANGLING symlink —
	// both are ENOENT — and git treats those two oppositely: absent means
	// "resolve inside dir", present-but-unreadable means it refuses the
	// directory outright.
	if _, err := resolver.lstat(pointer); err != nil {
		return resolvedDir, gitCommonDirResolved
	}
	// A zero-byte file is the read git gets nothing out of and dies on; every
	// other readable content is a successful read whatever it holds.
	//
	// safeStatThroughSymlinks, not a bare os.Stat: `commondir` itself can be a
	// symlink (see the "Reading follows symlinks" paragraph above), and a
	// bare os.Stat resolves every hop of a symlink CHAIN in one syscall — so a
	// same-volume local `commondir` symlink to a SECOND symlink naming a UNC
	// share would dial SMB before this function ever saw the intermediate
	// hop. Resolving hop by hop and checking each one's volume against dir
	// closes that the same way hasObjectsAndRefs and gitDirPointerTarget do
	// for objects/refs and .git.
	opened, _, err := resolver.open(pointer)
	if err != nil {
		return "", gitCommonDirRefused
	}
	defer opened.Close()
	info, err := opened.Stat()
	if err != nil {
		return "", gitCommonDirRefused
	}
	regular, err := openedFileIsRegular(opened, info)
	if err != nil || !regular || info.Size() == 0 {
		return "", gitCommonDirRefused
	}
	if admitRead != nil && !admitRead(info.Size()) {
		return "", gitCommonDirBudgetUnknown
	}
	// One byte rule for both pointer files, and one reader: git strips the
	// trailing newlines and then stops the path at the first NUL here exactly as
	// it does in a `.git` gitfile, and it caps neither file at 4 KiB. Reading
	// these bytes with a rule of its own was the whole defect — `commondir`
	// holding `../common\0junk` kept the NUL, so objects/ and refs/ were looked
	// for at a path nothing on disk is called, and BOTH rules then called a
	// linked worktree's administrative git directory ordinary content.
	target, ok := readGitPointerFromOpened(opened, maxGitPointerBytes, info.Size())
	if !ok {
		return "", gitCommonDirRefused
	}
	if target == "" {
		// Read, and empty: git leaves the common directory at dir.
		return resolvedDir, gitCommonDirResolved
	}
	target = filepath.FromSlash(target)
	if !gitTargetPathValid(target) {
		return "", gitCommonDirRefused
	}
	if absoluteTarget, absolute := gitAbsolutePath(resolvedDir, target); absolute {
		target = absoluteTarget
	} else {
		// Git resolves a relative commondir against the git directory itself,
		// by concatenation — see gitJoinRelative.
		target = gitJoinRelative(resolvedDir, target)
	}
	// A different volume than dir's own is rejected BEFORE the caller ever
	// stats it: unlike gitDirPointerTarget, this result feeds straight into
	// hasObjectsAndRefs's os.Stat with no containment check downstream, so
	// the guard has to live here. On Windows, filepath.VolumeName reports a
	// UNC share (`\\host\share`) as its own volume, and a `commondir` naming
	// one would otherwise make looksLikeGitDir/hasGitDirStructure open an
	// SMB connection to a server the scanned repository's own committed
	// content names — with ambient credentials. sameVolume compares
	// case-insensitively: VolumeName preserves spelling, but Windows volumes
	// are not case-sensitive ("C:" and "c:" are the same drive), and this is
	// a no-op off Windows.
	if !sameVolume(target, resolvedDir) {
		return "", gitCommonDirRefused
	}
	targetHandle, resolvedTarget, err := resolver.open(target)
	if err != nil {
		return "", gitCommonDirRefused
	}
	_ = targetHandle.Close()
	return resolvedTarget, gitCommonDirResolved
}

// maxGitHEADBytes bounds the read of a HEAD file, and is git's own buffer size
// in validate_headref().
const maxGitHEADBytes = 256

// validGitHEAD reports whether head is a HEAD file git would accept, which is
// what separates a git directory from a source tree that merely carries the
// three names. It is git's validate_headref(), rule for rule: a symlink whose
// target begins `refs/`, a `ref:` line whose whitespace-skipped remainder begins
// `refs/`, or a leading object id — and nothing else.
//
// Deliberately NOT check_refname_format: git does not validate the refname here,
// so `ref: refs/heads/my branch` names a directory git treats as a repository,
// and rejecting it would leave that repository's config to be indexed. In the
// other direction git requires the `refs/` prefix, so a one-level `ref: SOMEREF`
// is not a git directory to git and must not be one here.
//
// Without the content test, `testdata/parser/{HEAD,objects/,refs/}` — ordinary
// program text — is classified as a git directory and silently dropped from
// every worktree snapshot.
func validGitHEAD(head string) bool {
	base := filepath.Dir(head)
	resolver, err := newSameVolumePathResolver(base)
	if err != nil {
		return false
	}
	defer resolver.Close()
	return validGitHEADWithResolver(resolver, head)
}

func validGitHEADWithResolver(resolver *sameVolumePathResolver, head string) bool {
	info, err := resolver.lstat(head)
	if err != nil {
		return false
	}
	if info.Mode()&os.ModeSymlink != 0 {
		// Git's own rule for a symlinked HEAD, which it accepts even dangling.
		// Tested against the RAW link text, not a slash-normalized copy: git's
		// validate_headref reads the bytes readlink() returns and does a literal
		// byte prefix test, with no separator translation. On Windows a symlink
		// whose target is spelled with backslashes (`refs\heads\main`) fails that
		// literal test in real git — it is not a git HEAD to git — but
		// filepath.ToSlash would turn it into `refs/heads/main` here and accept
		// it anyway, misclassifying an ordinary source fixture as a git
		// directory and dropping it from the corpus.
		target, readErr := resolver.readlink(head)
		return readErr == nil && strings.HasPrefix(target, "refs/")
	}
	if !info.Mode().IsRegular() {
		return false
	}
	file, _, err := resolver.open(head)
	if err != nil {
		return false
	}
	defer func() { _ = file.Close() }()
	openedInfo, err := file.Stat()
	if err != nil {
		return false
	}
	regular, err := openedFileIsRegular(file, openedInfo)
	if err != nil || !regular {
		return false
	}
	buffer := make([]byte, maxGitHEADBytes)
	read, err := io.ReadFull(file, buffer)
	if err != nil && !errors.Is(err, io.EOF) && !errors.Is(err, io.ErrUnexpectedEOF) {
		return false
	}
	content := string(buffer[:read])
	if refname, isSymbolic := strings.CutPrefix(content, "ref:"); isSymbolic {
		// Git skips whitespace after the prefix, then asks only for the prefix.
		return strings.HasPrefix(strings.TrimLeft(refname, " \t\n\v\f\r"), "refs/")
	}
	return startsWithObjectID(content)
}

// startsWithObjectID reports whether content opens with an object id, which is
// what a detached HEAD holds. Git reads it with get_oid_hex, which consumes the
// hash's hex length and ignores whatever follows, so a SHA-256 id and a trailing
// newline are both accepted by the shorter SHA-1 length.
func startsWithObjectID(content string) bool {
	const sha1HexLen = 40
	if len(content) < sha1HexLen {
		return false
	}
	for _, char := range []byte(content[:sha1HexLen]) {
		isHex := (char >= '0' && char <= '9') || (char >= 'a' && char <= 'f') || (char >= 'A' && char <= 'F')
		if !isHex {
			return false
		}
	}
	return true
}

// observeListedPaths observes every listed path AND every ancestor directory of
// one.
//
// The listed path itself is not an optimisation, it is the point: git emits a
// tracked nested repository as a single gitlink entry with no trailing slash
// (`vendor/dep`, mode 160000), so that directory is never an ancestor of
// anything in the listing. Starting at the ancestor would walk straight past the
// one directory holding the `.git` pointer, leaving its target — which git DOES
// list, in full, when the target sits elsewhere in the worktree — indexed.
//
// Git's own listing likewise never enumerates a valid nested checkout in place;
// it reports the directory as one entry and stops. It does enumerate a broken or
// planted one, and that is the shape an attacker supplies.
//
// listedDirs is the subset of listed that are directories on disk — in a file
// listing, the gitlink entries and nothing else — so the caller's own lstat of
// each path answers this, and no path is stat'd twice.
//
// Each directory is visited once, the same traversal trackedDirSet already
// performs over the same listing.
func (g *gitDirExcluder) observeListedPaths(listed, listedDirs []string) {
	seen := make(map[string]struct{}, len(listed))
	observeChain := func(start string) bool {
		for dir := start; dir != "." && dir != "/"; dir = path.Dir(dir) {
			if _, done := seen[dir]; done {
				return true
			}
			if g.listedDirectoriesObserved >= maxListedDirectoryObservations ||
				len(dir)+1 > maxListedDirectoryBytes-g.listedDirectoryBytes {
				g.listedObservationExceeded = true
				return false
			}
			seen[dir] = struct{}{}
			g.listedDirectoriesObserved++
			g.listedDirectoryBytes += len(dir) + 1
			if runtime.GOOS == "windows" {
				physical, ok := symlinkResolvedRel(g.repo, dir)
				if ok && physical != dir {
					if len(physical)+1 > maxListedDirectoryBytes-g.canonicalObservedDirectoryBytes {
						g.listedObservationExceeded = true
						return false
					}
					g.canonicalObservedDirs[dir] = physical
					g.canonicalObservedDirectoryBytes += len(physical) + 1
				}
			}
			g.observe(dir)
		}
		return true
	}
	for _, entry := range listedDirs {
		if !observeChain(filepath.ToSlash(entry)) {
			return
		}
	}
	for _, entry := range listed {
		if !observeChain(path.Dir(filepath.ToSlash(entry))) {
			return
		}
	}
	g.observeUnlistedDirs(seen)
	g.promoteUnverifiedGitDirs()
}

func (g *gitDirExcluder) listedObservationError() error {
	if g.listedObservationExceeded {
		return errGitDirListedObservationBound
	}
	return nil
}

// observeUnlistedDirs observes the directories git's listing does not mention at
// all, which the chains above cannot reach.
//
// Git suppresses every `.git` entry, so a directory whose entire content IS a
// `.git` pointer file contributes no listed path and is not the ancestor of one:
// `nested/.git` -> `gitdir: ../.dep-git` is invisible to the listing, while the
// target it names is listed in full. Rule 2 already excludes that target once
// the pointer is seen — the pointer was simply never reachable, and a target
// without the structural HEAD/objects/refs signature had nothing else to catch
// it.
//
// Git names those directories itself, and is asked rather than re-derived.
// `git ls-files --cached --others --exclude-standard --directory` reports a
// directory with no listed content as one entry — `nested/` for a directory
// holding only a `.git` pointer — so the entries ending in `/` are the roots
// this sweep needs. Verified on git 2.54.0 in a repository with tracked content,
// an ignored `build/` tree and two pointer-only directories: the listing reports
// `nested/` and `nested2/` and says nothing about `build/`.
//
// A root is swept whether or not the ordinary listing already mentioned content
// under it. `--directory` collapses an UNTRACKED directory to one entry no
// matter what it holds, so `pkg/` holding `source.go` beside `nested/.git` is
// reported as `pkg/` alone while the ordinary listing reports `pkg/source.go`:
// the collapsed root is in `seen`, and the pointer-only directory inside it is
// in neither listing. Skipping a seen root — or a seen directory during the
// descent — therefore skipped the only path to it, at any depth, since git
// collapses at the top-most untracked directory (`pkg/` for `pkg/a/nested/`).
//
// Deriving them instead — queueing every ancestor of every listed path and
// reading each one — made the successful git-listing path perform a second
// traversal of the whole tree, ignored build and cache trees included, since
// nothing pruned by git's exclude rules was pruned here. On a 5,946-directory
// repository whose 501 listed source files sit beside ignored build/ and
// .cache/ trees, one cold `search` went from 0.12 s to 0.43 s, and the gap grew
// with the ignored trees while the indexed source did not change.
//
// The sweep descends from each root, because git collapses a pointer-only
// directory's ancestor (`nested2/` for `nested2/sub/.git`), and the descent is
// pruned exactly one way: an already-excluded path is not descended into.
// Symlinked entries report as symlinks, not directories, so no link is followed
// and no cycle is possible; each directory is read once.
//
// ~~A vendored or installed-dependency tree is skipped, since nothing in it is
// indexed for a pointer there to leak through.~~ Struck: the premise is false.
// A pointer's target is somewhere ELSE, so `vendor/dep/.git` naming
// `../../.dep-git` names a root-level git directory that is not vendored and is
// indexed. See skipSweptDir.
//
// Its cost is therefore the directories under the roots git collapsed — an
// entirely untracked, non-ignored tree, which is the tree whose files this
// listing indexes anyway — plus nothing at all for a repository whose untracked
// content is ignored or absent. Git collapses only a directory that is entirely
// untracked, so a directory holding tracked content is neither a root nor inside
// one, and this sweep never reads it.
//
// ~~What that gives up is narrow and stated: a pointer buried in an IGNORED tree
// is no longer read, so a git directory whose only pointer lives there and whose
// HEAD is damaged — the one shape neither rule 1 nor the structural rule can
// reach — is not excluded by this path. The filesystem fallback, which observes
// every directory it walks, is unaffected.~~ Struck on both counts. The give-up
// was a leak, not a narrowing: `.gitignore` is committed, attacker-controlled
// input in the repository being scanned, so pruning by it let the scanned
// repository choose which pointers this rule may read. And the fallback was NOT
// unaffected — it pruned the same tree the same way, and leaked the same
// `.dep-git/config` under an ignored `build/`. Both now read the directories of
// a tree they prune. See skipSweptDir.
//
// maxStringHeap keeps the lexicographically largest retained key at index zero,
// allowing smallestMapKeys to select a deterministic bounded prefix without
// cloning an unbounded map before the sweep ledger can stop it.
type maxStringHeap []string

func (h maxStringHeap) Len() int           { return len(h) }
func (h maxStringHeap) Less(i, j int) bool { return h[i] > h[j] }
func (h maxStringHeap) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *maxStringHeap) Push(value any)    { *h = append(*h, value.(string)) }
func (h *maxStringHeap) Pop() any {
	old := *h
	last := len(old) - 1
	value := old[last]
	*h = old[:last]
	return value
}

func smallestMapKeys(values map[string]struct{}, limit int) []string {
	if limit < 0 || len(values) <= limit {
		result := make([]string, 0, len(values))
		for value := range values {
			result = append(result, value)
		}
		sort.Strings(result)
		return result
	}
	if limit == 0 {
		return nil
	}
	selected := make(maxStringHeap, 0, limit)
	for value := range values {
		if len(selected) < limit {
			heap.Push(&selected, value)
			continue
		}
		if value < selected[0] {
			selected[0] = value
			heap.Fix(&selected, 0)
		}
	}
	result := []string(selected)
	sort.Strings(result)
	return result
}

func sweepQueueCapacity(seenCount, sweepBudget int) int {
	capacity := seenCount
	if capacity < int(^uint(0)>>1) {
		capacity++
	}
	if sweepBudget > 0 {
		capacity = min(capacity, sweepBudget)
	}
	return capacity
}

// When git could not answer, the old derivation is the fallback.
func (g *gitDirExcluder) observeUnlistedDirs(seen map[string]struct{}) {
	queueCapacity := sweepQueueCapacity(len(seen), g.sweepBudget)
	queue := make([]string, 0, queueCapacity)
	queued := make(map[string]struct{}, queueCapacity)
	// Being already observed and being already swept are two different facts,
	// and conflating them let a whole subtree go unread. `--directory` collapses
	// an untracked directory to ONE entry and says nothing about anything under
	// it, while the ordinary listing names that directory's files — so the
	// collapsed root is always in `seen`, and skipping it there skipped the only
	// path to the pointer-only directories inside it. Verified on git 2.54.0
	// with `pkg/` untracked, holding `source.go` and `nested/.git`:
	//
	//	$ git ls-files --cached --others --exclude-standard
	//	pkg/source.go
	//	tracked.go
	//	$ git ls-files --cached --others --exclude-standard --directory
	//	pkg/
	//	tracked.go
	//
	// `pkg/nested/` is in neither listing. So `seen` now guards observation
	// only, and `queued` guards the descent.
	observeOnce := func(dir string) {
		if _, done := seen[dir]; done {
			return
		}
		seen[dir] = struct{}{}
		g.observe(dir)
	}
	// admit charges one directory to the query's ledger, observes it and queues
	// it for the descent. It reports false when the ledger is spent, which ends
	// the sweep — see admitSweepDirectory for why stopping is safe.
	admit := func(dir string) bool {
		if _, done := queued[dir]; done {
			return true
		}
		if !g.admitSweepDirectory() {
			return false
		}
		observeOnce(dir)
		queued[dir] = struct{}{}
		queue = append(queue, dir)
		return true
	}
	if g.gitAnsweredRoots {
		for _, entry := range g.unlistedRoots {
			// Only a directory git COLLAPSED carries the trailing slash. The
			// same listing reports every tracked and untracked file by name,
			// and a gitlink the same way, so without this test the sweep pays
			// one failed ReadDir per file in the repository — and gains
			// nothing: a listed path is already observed through its own chain,
			// gitlink entries included.
			if !strings.HasSuffix(entry, "/") {
				continue
			}
			dir := strings.TrimSuffix(filepath.ToSlash(entry), "/")
			if dir == "" || dir == "." {
				continue
			}
			if !admit(dir) {
				break
			}
		}
	} else {
		// Keep only the deterministic prefix the ledger can consume, plus the one
		// entry whose failed admission records exhaustion. Cloning and sorting all
		// of seen first let this fallback allocate without regard to the bound it
		// was about to enforce.
		limit := -1
		if g.sweepBudget > 0 {
			limit = max(0, g.sweepBudget-g.sweepDirectories)
		}
		derived := smallestMapKeys(seen, limit)
		if admit("") {
			for _, dir := range derived {
				if !admit(dir) {
					break
				}
			}
		}
	}
	g.descendObserving(queue, queued, observeOnce, nil)
}

// descendObserving reads each queued directory, observes every subdirectory it
// finds and queues that subdirectory in turn. It opens directories only — never
// a file — and follows no symlink, since a symlinked entry reports as a symlink
// rather than a directory, so no cycle is possible and each directory is read
// once.
//
// It prunes on NOTHING, and that is the whole of the rule. Three reasons to
// prune have been tried here and all three were the same mistake: a vendored or
// installed-dependency NAME, the project's own ignore rules, and finally "this
// path is already excluded". Each of them says *do not index this tree*, and
// this sweep indexes nothing — what it reads there is a `.git` pointer, and a
// pointer's target is somewhere ELSE. `vendorgit/dep/.git` ->
// `gitdir: ../../.dep-git` names a directory at the repository root that git
// lists in full and that, HEAD-less, no other rule can classify, so refusing to
// look inside `vendorgit/` published `.dep-git/config` and the credential in it.
//
// The excluded case is the cheapest of the three for a repository to arrange,
// which is why it is the one that had to go last: any directory carrying HEAD,
// objects/ and refs/ is excluded on sight by the structural half of rule 2, and
// a literal `.git` component is excluded by name — so a tree that buys itself an
// exclusion buys a hiding place for the pointer as well. Reproduced with the
// real `search` verb on both listing paths.
//
// Its price is one ReadDir per directory under a tree that is not indexed
// anyway, and no file read at all: nothing inside an excluded tree can become
// indexable by way of this sweep, because the sweep only ever adds targets.
//
// That price is BOUNDED, and the bound is not a fourth prune. Pruning on
// nothing left the sweep's size set by content git omits — an ignored
// `node_modules` or build cache — so it is bounded by a directory ledger
// instead, and running the ledger out fails closed rather than falling silent.
// spendSweepDirectory carries the argument for why that keeps the hiding place
// shut.
func (g *gitDirExcluder) descendObserving(queue []string, queued map[string]struct{}, observeOnce func(string), pruned map[string]bool) (nestedGraphPolicy bool) {
	repoAbs, err := filepath.Abs(g.repo)
	if err != nil {
		g.hiddenEvidence++
		g.noteSweepUnreadableDir("")
		return
	}
	anchor, resolvedRepo, err := newPathTraversalAnchor(repoAbs, repoAbs)
	if err != nil {
		g.hiddenEvidence++
		g.noteSweepUnreadableDir("")
		return
	}
	repoRoot, err := newSweepDirectoryRoot(resolvedRepo)
	if err != nil {
		g.hiddenEvidence++
		g.noteSweepUnreadableDir("")
		return
	}
	defer repoRoot.Close()

	// Sorted so the observation order, and therefore the pruning, is the same on
	// every run over the same tree.
	sort.Strings(queue)
	for cursor := 0; cursor < len(queue); cursor++ {
		dir := queue[cursor]
		if pruned != nil {
			pruned[dir] = false
		}
		// Every directory in this queue was already charged to the ledger when
		// it was admitted, so the read side owes nothing — it only has to notice
		// a caller who has stopped waiting, since a queue admitted before the
		// cancellation can be a whole budget long.
		if cursor%sweepCancelCheckInterval == 0 && g.sweepHalted() {
			return
		}
		opened, err := repoRoot.Open(anchor, dir, g.admitSweepTraversalStep)
		if err != nil {
			if errors.Is(err, errGitDirSweepHalted) {
				return
			}
			// A directory this sweep may not read can hold a `.git` pointer, and
			// the target that pointer names is somewhere ELSE in the tree, where
			// git lists it as ordinary content. So the failure is recorded rather
			// than passed over; promoteUnverifiedGitDirs is what acts on it, and
			// its comment records why neither of the two obvious remedies works.
			//
			// A directory that is simply GONE hides nothing: there is no pointer
			// in a directory that does not exist, and it is the pointer, not the
			// listing, that this sweep is here for. Only an error that means "it
			// is there and you may not look" narrows what may be claimed.
			if !errors.Is(err, fs.ErrNotExist) {
				g.hiddenEvidence++
				g.noteSweepUnreadableDir(dir)
			}
			continue
		}
		g.directoriesRead++
		for {
			// ReadDir(n), unlike os.ReadDir, retains only one fixed-size batch.
			// Sorting the batch keeps repeated runs stable until the entry ledger
			// is exhausted; after exhaustion hiddenEvidence's promotion determines
			// the result independently of which later entries were not inspected.
			entries, readErr := opened.ReadDir(256)
			// listingOrderKey, not plain Name(): the ledger's position counter is
			// only meaningful against the order capSourceFiles truncates — the flat
			// sorted listing — and those two disagree at every directory/file name
			// collision. `a.go` sorts before `a/hidden.go` in a flat listing ('.' is
			// below '/'), but a Name()-ordered walk descends into `a/` first, which
			// both blamed a rule for a path the file cap had already discarded and
			// silenced a path the rule really did remove. Sorting by the key that
			// carries the separator makes this depth-first walk visit paths in the
			// same order the flat listing holds them.
			sort.Slice(entries, func(i, j int) bool {
				return listingOrderKey(entries[i]) < listingOrderKey(entries[j])
			})
			for _, entry := range entries {
				if !g.admitSweepEntry() {
					_ = opened.Close()
					return
				}
				// The root's own policy was already entered by the caller.
				// Report deeper policies without opening ignored files or
				// performing a second directory sweep.
				if cursor > 0 && entry.Name() == graphIgnoreFileName && entry.Type().IsRegular() {
					nestedGraphPolicy = true
					// Mark each ancestor once, stopping at the sweep root.
					// The current directory enters its own policy before pruning.
					for parent := dir; pruned != nil && parent != queue[0]; {
						slash := strings.LastIndexByte(parent, '/')
						if slash < 0 {
							break
						}
						parent = parent[:slash]
						if pruned[parent] {
							break
						}
						pruned[parent] = true
					}
				}
				if !entry.IsDir() {
					continue
				}
				child := entry.Name()
				if dir != "" {
					child = dir + "/" + entry.Name()
				}
				// observeOnce reads a child's `.git` before the child is opened, so
				// a skipped mount point is dropped here, unread, with the same
				// fail-closed evidence and disclosure the outer walk gives it.
				if _, mounted := g.skippedMounts[child]; mounted {
					g.hiddenEvidence++
					g.noteSkippedMountDir(child)
					continue
				}
				// Deduplicated before it is charged: a directory already queued has
				// already been observed by this sweep, so re-observing it is a
				// no-op that would spend the directory ledger twice.
				if _, done := queued[child]; done {
					continue
				}
				if !g.admitSweepDirectory() {
					_ = opened.Close()
					return
				}
				observeOnce(child)
				queued[child] = struct{}{}
				queue = append(queue, child)
			}
			if readErr == nil {
				continue
			}
			if !errors.Is(readErr, io.EOF) && !errors.Is(readErr, fs.ErrNotExist) {
				g.hiddenEvidence++
				g.noteSweepUnreadableDir(dir)
			}
			break
		}
		_ = opened.Close()
	}
	return nestedGraphPolicy
}

// observePrunedSubtree reads the directories under one tree a CALLER is about to
// stop walking, so a `.git` pointer inside it is still seen. The filesystem
// fallback prunes a vendored or installed-dependency tree for indexing, and a
// pointer there names a git directory that is not vendored and is indexed —
// exactly the leak skipSweptDir describes on the git-listing path. Directories
// only, no files. The walk calls it for a tree the project's own ignore rules
// removed as well: those rules are committed, attacker-controlled content, and
// skipping such a tree unread leaked `.dep-git/config` under an ignored
// `build/`.
//
// root itself is charged to the ledger before descendObserving ever reads it.
// Every other directory the sweep reads is charged by admit() before it is
// queued; seeding descendObserving's queue with root directly bypassed that,
// so an arbitrarily large tree of empty ignored or vendored roots could each
// trigger one uncharged ReadDir while g.sweepDirectories stayed below the
// configured budget and no warning was ever emitted. root's own `.git`
// pointer was already read by the caller's g.observe(rel) on the way in
// (before the prune decision), so admitSweepDirectory failing here only
// stops descending into root's children — it does not lose root's own
// pointer.
func (g *gitDirExcluder) observePrunedSubtree(root string) bool {
	if result, ok := g.prunedPolicies[root]; ok {
		return result
	}
	if g.prunedPolicies == nil {
		g.prunedPolicies = make(map[string]bool)
	}
	if !g.admitSweepDirectory() {
		return false
	}
	seen := map[string]struct{}{}
	observeOnce := func(dir string) {
		if _, done := seen[dir]; done {
			return
		}
		seen[dir] = struct{}{}
		g.observe(dir)
	}
	return g.descendObserving([]string{root}, map[string]struct{}{root: {}}, observeOnce, g.prunedPolicies)
}

// promoteUnverifiedGitDirs closes rule 2 for the pointers this run could not
// read, by dropping the one piece of evidence it could not get and keeping every
// other test exactly as it is.
//
// The hole it closes. A `.git` pointer whose bytes are out of reach — inside a
// mode-000 directory the sweep skipped, or a mode-000 `.git` file — is a pointer
// that was never seen, and the git directory it names sits SOMEWHERE ELSE in the
// tree, where git lists it as ordinary untracked content. The shape that makes
// the pointer necessary is the shape that makes it dangerous: a
// `--separate-git-dir` target with a damaged HEAD is what makes git refuse the
// worktree in the first place, and the standalone structural rule keeps git's
// HEAD test, so nothing else classifies it. Reproduced with `build/` mode 000
// holding `build/dep/.git` -> `gitdir: ../../.dep-git`: `search` returned
// `.dep-git/config` and the remote credential in it.
//
// Why not propagate the error. It makes a repository holding ONE unreadable
// directory wholly unsearchable, and root-owned build output or a
// permission-restricted directory is ordinary in a real checkout. That is not an
// argument, it is measured: on the filesystem fallback the walk DID propagate,
// and `search` over a directory with one mode-000 subdirectory answered
// `permission denied` and nothing else. walkWorktreeFiles no longer does that,
// for this reason.
//
// Why not exclude the unreadable subtree. Nothing in it is indexed either way —
// the leak is the pointer's TARGET, which by construction is elsewhere in the
// tree and perfectly readable. Excluding the subtree excludes the wrong path.
//
// What it does instead. The pointer rule accepts a target on exactly one test:
// hasGitDirStructure — objects/ and refs/ resolved through commondir, git's
// is_git_directory() with the HEAD test dropped. So the set of directories an
// unread pointer could have excluded is a SUBSET of the directories that carry
// that structure. When evidence was hidden, every observed directory carrying it
// becomes a target, pointer or no pointer. Nothing the readable sweep would have
// caught is left behind, because the acceptance test is the same test.
//
// The candidate set is complete for what can leak: a git directory only leaks by
// having its files LISTED, observeListedPaths observes the ancestor chain of
// every listed path, and the filesystem fallback observes every directory it
// walks. So a directory whose content is indexable has been observed.
//
// The cost, and it is paid only here. This runs only when a read failed, and it
// can only over-exclude a directory that holds both an `objects/` and a `refs/`
// DIRECTORY while no pointer names it — `testdata/parser/{objects,refs}`, the
// case that is exactly why the standalone rule keeps git's HEAD test. A
// repository with no unreadable directory is untouched, and one with an
// unreadable directory but no such shape is untouched too: the whole of the rest
// of the tree stays indexed either way. This is a narrowing of ONE subtree, not
// of the search.
//
// The repository root IS a candidate here, even though observe() exempts it
// from the structure half for a DIFFERENT reason: pointing the tool at a bare
// repository or at a git directory directly is the caller's own act, and that
// exemption keeps listing what it lists today for the ordinary case where
// nothing was hidden. This rule reacts to something else — a `.git` pointer
// this run could not read, which by construction could have named ANY
// directory carrying git structure, root included. A READ pointer naming the
// root already narrows to root's own git-owned entries rather than excluding
// the whole tree (recordTarget's `.` case, via recordGitDirRootEntries) — it
// does not hide an intentionally-scanned bare repository either. Skipping
// root here left a hidden pointer landing on it as the one target this rule
// could not close, while every other directory the same pointer could have
// named was covered. hiddenEvidence being zero is what keeps a clean scan of
// a bare repository untouched, exactly as before this rule runs at all.
func (g *gitDirExcluder) promoteUnverifiedGitDirs() {
	if g.promotedUnverified || g.hiddenEvidence == 0 {
		return
	}
	g.promotedUnverified = true
	if hasGitDirStructureWithBudget(g.repo, g.admitPointerRead) != gitDirStructureAbsent {
		g.addTarget(gitDirRootTarget)
	}
	for _, dir := range g.observedDirs {
		if g.excluded(dir) {
			continue
		}
		if hasGitDirStructureWithBudget(filepath.Join(g.repo, filepath.FromSlash(dir)), g.admitPointerRead) != gitDirStructureAbsent {
			g.addTarget(dir)
		}
	}
}

// listedPathKind is what one lstat of a listed path found. The listing needs the
// answer twice — a gitlink entry is a directory that may hold a `.git` pointer,
// and only a regular file is readable source — so it is taken once, up front,
// rather than once per question.
type listedPathKind uint8

const (
	listedPathOther listedPathKind = iota
	listedPathRegular
	listedPathDir
)

// excluded reports the verdict for one repo-relative path, in a single pass over
// its components: a `.git` component anywhere, or any ancestor prefix that an
// observed pointer named.
func (g *gitDirExcluder) excluded(rel string) bool {
	rel = filepath.ToSlash(rel)
	for start := 0; start <= len(rel); {
		end := strings.IndexByte(rel[start:], '/')
		if end < 0 {
			end = len(rel)
		} else {
			end += start
		}
		if rel[start:end] == ".git" {
			return true
		}
		if start == 0 && g.gitDirRoot && runtime.GOOS == "windows" && g.isGitDirRootEntry(rel[:end]) {
			return true
		}
		if start == 0 && end == len(rel) && g.gitDirRoot && g.isGitSharedIndexEntry(rel[:end]) {
			return true
		}
		if _, isTarget := g.targets[rel[:end]]; isTarget {
			return true
		}
		if physical, ok := g.canonicalObservedDirs[rel[:end]]; ok {
			if _, isTarget := g.targets[physical]; isTarget {
				return true
			}
		}
		if len(g.foldedTargets) > 0 {
			if _, isTarget := g.foldedTargets[unicodeCaseFoldKey(rel[:end])]; isTarget {
				return true
			}
		}
		if len(g.normalizedTargets) > 0 {
			if _, isTarget := g.normalizedTargets[norm.NFD.String(rel[:end])]; isTarget {
				return true
			}
		}
		if len(g.foldedNormalizedTargets) > 0 {
			key := unicodeFoldedNFDKey(rel[:end])
			if _, isTarget := g.foldedNormalizedTargets[key]; isTarget {
				return true
			}
		}
		start = end + 1
	}
	return false
}

// gitDirPointerTarget resolves `<repo>/<dir>/.git` when it is a FILE rather than
// a directory, and reports the target as a repo-relative slash path when it
// lands INSIDE the repository root.
//
// The pointer is parsed here rather than asked of `git rev-parse --git-dir`
// deliberately: one of the two listing paths that need this answer is the
// filesystem fallback, which runs precisely because git just failed or is
// unavailable. gitInfoExcludePath parses the same pointer but cannot answer this
// question — it follows the gitdir's `commondir` on to the SHARED git directory
// (for a linked worktree that is the main checkout's `.git`, outside this tree
// entirely) and yields an info/exclude path rather than the directory to skip.
//
// A target outside the repository is reported as absent: it is not part of this
// listing, so there is nothing to exclude. That is the ordinary linked-worktree
// case, whose gitdir lives in the main checkout.
// The third result is `hidden`: a `.git` is there and its bytes are out of
// reach, so this answer is "unknown", not "no pointer". It is the same fact an
// unreadable directory carries — see promoteUnverifiedGitDirs — and it is
// reported separately because ABSENT is a real answer and unreadable is not.
func gitDirPointerTarget(repo, dir string) (string, bool, bool) {
	return gitDirPointerTargetWithBudget(repo, dir, nil)
}

func gitDirPointerTargetWithBudget(
	repo, dir string,
	admitRead func(size int64) bool,
) (string, bool, bool) {
	base := repo
	if dir != "" {
		base = filepath.Join(repo, filepath.FromSlash(dir))
	}
	pointer := filepath.Join(base, ".git")
	// os.Stat, not os.Lstat: git's read_gitfile_gently() stats the path and asks
	// S_ISREG of the RESULT, so a `.git` symlink pointing at a regular gitfile is
	// a gitfile to git. Refusing it left the separate git directory behind such a
	// link outside every rule — gitDirLinkTarget accepts only a link to a
	// DIRECTORY, and the structural rule cannot classify the HEAD-less target
	// that makes the fallback run — and its config was indexed. Verified on git
	// 2.54.0: with the gitfile moved aside and `.git` linked to it,
	// `git rev-parse --git-dir` still answers the separate git directory and
	// `git status` lists that directory as ordinary untracked content.
	//
	// Conflating ABSENT with DANGLING is right here and only here: git stats too,
	// so a dangling `.git` link is `not a git repository` to git and names no
	// directory, which is what "not a pointer" already means. gitCommonDir keeps
	// its lstat, because git's file_exists() there is an lstat and a dangling
	// `commondir` makes git REFUSE the directory rather than ignore the file.
	//
	// This stat decides presence and regularity only. The SIZE test that
	// matters for git-fidelity — refusing a `.git` file only above its real 1
	// MiB ceiling, independent of where a NUL falls — lives in
	// readGitDirPointer, on this same file, because it has to run before any
	// byte of it is read and a second stat here would only race the first.
	//
	// safeStatThroughSymlinks, not a bare os.Stat: `.git` ITSELF can be a
	// symlink (the gitfile-fidelity comment above is about following it, not
	// about skipping the check), and os.Stat resolves a symlink — and every
	// FURTHER symlink hop beneath it — as part of the SAME syscall that
	// reports its result. On Windows, a `.git` symlink to a UNC path
	// (`\\host\share\gitfile`), or an ordinary same-volume `.git` symlink to
	// a SECOND symlink that names one, would dial SMB with ambient
	// credentials as a side effect of that one call, before this function
	// ever got to look at, let alone reject, the offending hop. Resolving hop
	// by hop and checking each one's volume — exactly as hasObjectsAndRefs
	// already does for an `objects`/`refs` entry — means a cross-volume
	// `.git` link, at any depth, is rejected without the kernel ever
	// resolving it, and a same-volume chain still stats through to whatever
	// it ultimately points at, matching git's own S_ISREG-of-the-result
	// fidelity.
	openedPointer, _, err := openSameVolumePath(base, pointer)
	if err != nil {
		// ABSENT and DANGLING both mean "no pointer", as the paragraph above
		// says; so does a chain that resolves off the expected volume, which
		// is a definitive "not this repository's git directory" answer, not
		// an inability to look. Anything else — the directory or the file
		// itself out of reach — means the pointer could not be looked at,
		// which is not the same answer.
		hidden := !errors.Is(err, fs.ErrNotExist) && !errors.Is(err, errSymlinkChainOffVolume)
		return "", false, hidden
	}
	defer openedPointer.Close()
	info, err := openedPointer.Stat()
	if err != nil {
		return "", false, true
	}
	regular, err := openedFileIsRegular(openedPointer, info)
	if err != nil {
		return "", false, true
	}
	if !regular {
		return "", false, false
	}
	if info.Size() > maxGitFileBytes {
		return "", false, false
	}
	if admitRead != nil && !admitRead(info.Size()) {
		return "", false, true
	}
	target, ok := readGitDirPointerFromOpened(openedPointer, info.Size())
	if !ok {
		// A regular `.git` that did not parse is either not a gitfile — a
		// fixture, a stray note, which is a real "no" — or a gitfile whose bytes
		// this process may not read, which is not. One open tells them apart, and
		// it is paid only for a `.git` FILE that failed to parse: a mode-000
		// pointer hid `dep/.git` -> `gitdir: ../.dep-git` exactly the way an
		// unreadable parent directory hides it, and the HEAD-damaged `.dep-git`
		// it named came back as a ranked snippet with its credential.
		return "", false, false
	}
	// Git writes the pointer with `/` separators on every platform, and resolves
	// a relative target against the directory that holds the `.git` file.
	target = filepath.FromSlash(target)
	if !gitTargetPathValid(target) {
		return "", false, false
	}
	if absoluteTarget, absolute := gitAbsolutePath(base, target); absolute {
		target = absoluteTarget
	} else {
		target = gitJoinRelative(base, target)
	}
	// No lexical fast path on a target that EXISTS: a target that LOOKS like
	// it is inside the repository (`<repo>/admin-link`) can still be a
	// symlink or junction to an external or network-backed directory, and
	// containedRel is a string comparison that cannot see that. Accepting it
	// on lexical containment alone made hasGitDirStructure probe
	// commondir/objects/refs through that link before this function's own
	// EvalSymlinks-based check below ever ran.
	//
	// A different volume than the repository's is outside it whatever a
	// symlink further down the path resolves to, and has to be rejected BEFORE
	// EvalSymlinks touches it: on Windows, filepath.VolumeName reports a UNC
	// share (`\\host\share`) as its own volume, and a `.git` file containing
	// `gitdir: \\host\share\repo` would otherwise reach EvalSymlinks on that
	// path directly, making this process open an SMB connection to a
	// server the SCANNED REPOSITORY'S OWN COMMITTED CONTENT names — with
	// ambient credentials, and to a `.git` file whose target already can't be
	// inside this repo. sameVolume compares case-insensitively: VolumeName
	// preserves spelling, but Windows volumes are not case-sensitive ("C:"
	// and "c:" are the same drive — a raw `!=` here rejected a target spelled
	// with different case than repo's own, which for THIS check fails toward
	// the safe side (an over-eager refusal, not an escape) but is still the
	// wrong answer), and this is a no-op off Windows.
	if !sameVolume(target, repo) {
		return "", false, false
	}
	// No lexical fallback after a failed resolution. Even ENOENT is only an
	// observation about that instant: returning the unchecked spelling lets a
	// concurrent writer replace a dangling in-repository link with an
	// off-volume redirect before hasGitDirStructure consumes the result. A
	// missing or unrepresentably long target has no git-directory structure to
	// preserve, so refusing it is both Git-faithful and the safe answer.
	targetFile, resolvedTarget, targetErr := openSameVolumePath(repo, target)
	if targetErr != nil {
		return "", false, false
	}
	_ = targetFile.Close()
	// Git writes the pointer as an absolute path, so a symlinked repository root
	// (macOS /var -> /private/var, a symlinked checkout) makes the pointer and
	// the caller's root spell one directory two ways. Compare their resolved
	// forms before concluding the git directory is outside the repository.
	repoFile, resolvedRepo, repoErr := openSameVolumePath(repo, repo)
	if repoErr != nil {
		return "", false, false
	}
	_ = repoFile.Close()
	if rel, inside := containedRel(resolvedRepo, resolvedTarget); inside {
		return rel, true, false
	}
	return "", false, false
}

// gitDirLinkTarget resolves `<repo>/<dir>/.git` when it is a SYMLINK to a
// DIRECTORY, and reports that directory as a repo-relative slash path when it
// lands inside the repository.
//
// This is the third spelling of "the git directory is not called `.git`", and
// the one neither other rule reaches. It is not a gitfile — there is no
// `gitdir:` line to parse, and gitDirPointerTarget's regular-file test refuses
// it — and the `.git` component match only covers the LINK, which the walk never
// descends. Verified on git 2.54.0: after
// `git init --separate-git-dir=.real-git .` and `ln -s .real-git .git`,
// `git rev-parse --git-dir` answers `.git`, so reading `.git/config` reads
// `.real-git/config`.
//
// The leak is the same shape as the pointer's. With `.real-git/HEAD` moved aside
// git says `fatal: not a git repository` and the filesystem fallback runs; the
// structural rule cannot classify a HEAD-less directory, so `.real-git/config`
// and its remote credential came back as a ranked search snippet.
//
// The caller applies the same structure test the pointer rule applies, for the
// same reason: `.git` linked to an ordinary package is `not a git repository` to
// git, and naming it must not delete that package from the index.
//
// The third result is `hidden`, exactly as in gitDirPointerTarget: the link is
// there and what it points at could not be looked at. A DANGLING link is not
// that — git stats too, so it names nothing and the answer really is "no".
func gitDirLinkTarget(repo, dir string) (string, bool, bool) {
	rel := ".git"
	if dir != "" {
		rel = path.Join(filepath.ToSlash(dir), ".git")
	}
	link := filepath.Join(repo, filepath.FromSlash(rel))
	info, err := lstatSameVolumePath(repo, link)
	if err != nil {
		return "", false, !errors.Is(err, fs.ErrNotExist)
	}
	if !pathMayRedirect(info) {
		return "", false, false
	}
	// safeStatThroughSymlinks, not a bare os.Stat: exactly the same hazard
	// gitDirPointerTarget's own comment describes for a `.git` GITFILE naming
	// a UNC target applies here to a `.git` SYMLINK naming one directly (or a
	// same-volume link to a second link that does). A bare os.Stat resolves
	// every hop of the chain, including an off-volume one, in the same
	// syscall that reports the result — dialing SMB with ambient credentials
	// before this function ever gets to look at, let alone reject, the
	// offending hop. Resolving hop by hop and checking each one's volume
	// against repo closes that the same way hasObjectsAndRefs and
	// gitDirPointerTarget already do.
	resolved, statErr := safeStatThroughSymlinks(repo, link)
	if statErr != nil {
		return "", false, !errors.Is(statErr, fs.ErrNotExist) && !errors.Is(statErr, errSymlinkChainOffVolume)
	}
	if !resolved.IsDir() {
		return "", false, false
	}
	target, ok := symlinkResolvedRel(repo, rel)
	return target, ok, false
}

// containedRel reports target's slash-separated path relative to root, and
// whether it is inside root — the ROOT ITSELF included, reported as
// gitDirRootTarget.
//
// The root is not outside. Folding it in with `..` — "not part of this listing,
// nothing to exclude" — was a leak, because a `.git` pointer CAN name the
// repository root and git follows it. Verified on git 2.54.0, with the git
// directory's own files sitting at the top of the worktree:
//
//	$ printf 'gitdir: .\n' > .git
//	$ git rev-parse --git-dir
//	<repo>
//	$ git ls-files --cached --others --exclude-standard --directory
//	HEAD
//	app.go
//	config           <- the remote URL, credential and all, as ordinary content
//	objects/
//	refs/
//
// `gitdir: ..` from a subdirectory, and an absolute pointer spelling the root,
// are the same shape by another route, as is a `.git` SYMLINK to the root.
// recordTarget decides what to do with it; what it must not do is silently
// resolve to "outside the repository".
func containedRel(root, target string) (string, bool) {
	rel, err := filepath.Rel(root, target)
	if err != nil {
		return "", false
	}
	rel = filepath.ToSlash(rel)
	if rel == ".." || strings.HasPrefix(rel, "../") {
		return "", false
	}
	return rel, true
}

// skipVendoredDir is the single vendored-directory decision for both the
// working-tree walk and the HEAD-tree listing: skip unambiguous vendored names
// always, and ambiguous generated-output names only when the directory is not
// tracked in git (dirTracked). Gitignore negations that re-include a
// descendant (see ReincludesDescendant) keep the tree walked in either case;
// the ignore rules themselves then filter its contents.
//
// This repository's own git directory is the exception, and it is decided BEFORE
// the negation is consulted. `.git` used to be merely one of isVendoredScanDir's
// re-includable names, so a repo-committed root .gitignore holding `!.git/**` —
// or the stealthier `!.git/config` — cancelled the skip. On the filesystem
// fallback listing (git refusing the worktree for dubious ownership on a
// uid-mismatched bind mount, a sandbox with no git binary, a corrupt index) the
// walk then descended `.git`, and the credentials in a `.git/config` remote URL
// came back as a ranked search snippet.
func skipVendoredDir(rel, name string, ignores vendorIgnoreRules, dirTracked func(string) bool) bool {
	if hasGitDirComponent(rel) {
		return true
	}
	return vendoredScanDirName(rel, name, dirTracked) && !ignores.ReincludesDescendant(rel)
}

// vendoredScanDirName is skipVendoredDir's name-and-tracked-ness half, without
// the re-inclusion question. Splitting it lets directory pruning keep asking
// about the subtree while a per-path verdict asks about the path.
func vendoredScanDirName(rel, name string, dirTracked func(string) bool) bool {
	untrackedOnly := isAmbiguousVendoredDirName(name) || isInstalledDependencyDirName(rel, name)
	return isVendoredScanDir(rel, name) || (untrackedOnly && !dirTracked(rel))
}

// readWorktreeIndex gets tracked directories, gitlinks and non-regular
// entries from a single bounded index listing, before any filesystem fallback.
func readWorktreeIndex(ctx context.Context, repo string, info *worktreeListingInfo, overlap func(string) string) (map[string]struct{}, map[string]string, error) {
	dirs := trackedDirectorySet{paths: make(map[string]struct{})}
	var gitlinks []string
	var entryErr error
	nonRegular, err := gitutil.VisitIndexModes(ctx, repo, func(path string, gitlink bool) {
		if entryErr != nil {
			return
		}
		// Check every stage and mode before ignores, caps or the fallback
		// walk can drop a path that belongs to the parent.
		if overlap != nil {
			if name := overlap(path); name != "" {
				entryErr = fmt.Errorf("nested repository %q overlaps a tracked index path", name)
				return
			}
		}
		entryErr = dirs.addFile(path, maxTrackedDirectories, maxTrackedDirectoryBytes)
		if gitlink && info != nil {
			gitlinks = append(gitlinks, path)
		}
	})
	if err != nil || entryErr != nil {
		return nil, nil, errors.Join(err, entryErr)
	}
	if info != nil {
		info.gitlinks = gitlinks
	}
	return dirs.paths, nonRegular, nil
}

const (
	maxTrackedDirectories    = 200_000
	maxTrackedDirectoryBytes = 64 << 20
)

var errTrackedDirectoryBound = errors.New("Git index directory expansion exceeded a resource bound")

type trackedDirectorySet struct {
	paths         map[string]struct{}
	retainedBytes int
}

// Keep only ancestor directories as index records stream past.
func (d *trackedDirectorySet) addFile(file string, maxDirectories, maxBytes int) error {
	for dir := path.Dir(file); dir != "." && dir != "/"; dir = path.Dir(dir) {
		if _, seen := d.paths[dir]; seen {
			break
		}
		if maxDirectories >= 0 && len(d.paths) >= maxDirectories {
			return fmt.Errorf("%w: more than %d directories", errTrackedDirectoryBound, maxDirectories)
		}
		if maxBytes >= 0 && len(dir) > maxBytes-d.retainedBytes {
			return fmt.Errorf("%w: more than %d aggregate path bytes", errTrackedDirectoryBound, maxBytes)
		}
		d.paths[strings.Clone(dir)] = struct{}{}
		d.retainedBytes += len(dir)
	}
	return nil
}

// gitMetadataSafeForSubprocess verifies Git's repository-discovery path and the
// complete structural metadata trees its read-only commands can open before a
// production subprocess is started. Git's transport protocols are disabled
// separately, but .git gitfiles, junctions, commondir, object/ref stores and
// index/config files are filesystem paths; on Windows an attacker-named UNC
// redirect can otherwise dial SMB before Git has parsed an ordinary subcommand
// argument. The rooted resolver rejects every cross-volume or cross-filesystem
// hop before asking the kernel to follow it. Configuration values are not
// filesystem entries themselves and are outside this structural path validator.
func gitMetadataSafeForSubprocess(repo string) bool {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return false
	}
	resolver, err := newSameVolumePathResolver(repoAbs)
	if err != nil {
		return false
	}
	defer resolver.Close()
	commandDir := resolver.commandDir
	resolvedDiscoveryRoot := false
	resolveDiscoveryRoot := func() (*sameVolumePathResolver, string, error) {
		repoHandle, resolvedRepo, resolveErr := resolver.open(repoAbs)
		if resolveErr != nil {
			return nil, "", resolveErr
		}
		_ = repoHandle.Close()
		if _, sameNamespace := resolver.anchor.components(resolvedRepo); sameNamespace {
			return resolver, resolvedRepo, nil
		}
		physicalResolver, physicalErr := newSameVolumePathResolver(resolvedRepo)
		if physicalErr != nil {
			return nil, "", physicalErr
		}
		// Metadata checks move to the physical path; Git commands do not.
		physicalResolver.commandDir = commandDir
		return physicalResolver, resolvedRepo, nil
	}
	for dir := repoAbs; ; {
		dotGit := filepath.Join(dir, ".git")
		opened, resolvedDotGit, openErr := resolver.open(dotGit)
		if openErr == nil {
			if _, sameNamespace := resolver.anchor.components(resolvedDotGit); !sameNamespace {
				discoveryResolver, resolvedRepo, resolveErr := resolveDiscoveryRoot()
				if resolveErr != nil {
					_ = opened.Close()
					return false
				}
				if discoveryResolver != resolver {
					defer discoveryResolver.Close()
					resolver = discoveryResolver
				}
				repoAbs = resolvedRepo
				dir = resolvedRepo
				resolvedDiscoveryRoot = true
			}
			info, statErr := opened.Stat()
			if statErr != nil {
				_ = opened.Close()
				return false
			}
			if info.IsDir() {
				_ = opened.Close()
				return gitMetadataDirectoryPathsSafeWithResolver(resolver, resolvedDotGit)
			}
			regular, regularErr := openedFileIsRegular(opened, info)
			if regularErr != nil {
				_ = opened.Close()
				return false
			}
			if !regular || info.Size() > maxGitFileBytes {
				_ = opened.Close()
				// Git rejects this metadata locally and does not follow a path.
				return true
			}
			target, ok := readGitDirPointerFromOpened(opened, info.Size())
			_ = opened.Close()
			if !ok {
				// An ordinary or malformed .git file is not a path-bearing
				// repository-discovery input.
				return true
			}
			target = filepath.FromSlash(target)
			if !gitTargetPathValid(target) {
				// Git rejects this target locally before treating it as a
				// repository-discovery path.
				return true
			}
			if absoluteTarget, absolute := gitAbsolutePath(dir, target); absolute {
				target = absoluteTarget
			} else {
				target = gitJoinRelative(dir, target)
			}
			targetHandle, resolvedTarget, targetErr := resolver.open(target)
			if targetErr != nil {
				// A missing local target makes Git fail discovery without
				// touching anything else. An off-volume or unreadable target is
				// not safe to hand back to Git.
				return errors.Is(targetErr, fs.ErrNotExist)
			}
			targetInfo, targetStatErr := targetHandle.Stat()
			if targetStatErr != nil {
				_ = targetHandle.Close()
				return false
			}
			if !targetInfo.IsDir() {
				_ = targetHandle.Close()
				return true
			}
			_ = targetHandle.Close()
			return gitMetadataDirectoryPathsSafeWithResolver(resolver, resolvedTarget)
		}
		if !isMissingPathError(openErr) {
			return false
		}
		if !resolvedDiscoveryRoot {
			// Git probes the physical working directory for bare metadata before it
			// walks to the first parent. Resolve a symlinked, junctioned, or SUBST
			// repo before either step so both checks use the same path namespace.
			discoveryResolver, resolvedRepo, resolveErr := resolveDiscoveryRoot()
			if resolveErr != nil {
				return false
			}
			if discoveryResolver != resolver {
				defer discoveryResolver.Close()
				resolver = discoveryResolver
			}
			repoAbs = resolvedRepo
			dir = resolvedRepo
			resolvedDiscoveryRoot = true
		}
		bare, safe := bareGitMetadataDirectorySafeWithResolver(resolver, dir)
		if !safe {
			return false
		}
		if bare {
			return true
		}
		parent := filepath.Dir(dir)
		if parent == dir {
			return true
		}
		dir = parent
	}
}

// bareGitMetadataDirectorySafe recognizes the same HEAD/objects/refs shape Git
// checks while walking ancestors of a cwd inside a bare repository. Path
// resolution happens before Git is started, so redirected metadata is refused
// without asking the kernel to follow it on Git's behalf.
func bareGitMetadataDirectorySafe(repoRoot, dir string) (bare, safe bool) {
	resolver, err := newSameVolumePathResolver(repoRoot)
	if err != nil {
		return false, false
	}
	defer resolver.Close()
	return bareGitMetadataDirectorySafeWithResolver(resolver, dir)
}

func bareGitMetadataDirectorySafeWithResolver(resolver *sameVolumePathResolver, dir string) (bare, safe bool) {
	head := filepath.Join(dir, "HEAD")
	headInfo, err := resolver.lstat(head)
	if err != nil {
		return false, isMissingPathError(err)
	}
	if headInfo.Mode()&os.ModeSymlink == 0 && !headInfo.Mode().IsRegular() && !headInfo.IsDir() {
		// Git may block reading a FIFO/device while probing whether this ancestor
		// is bare. Directories fail locally; symbolic HEADs are validated from
		// their raw link text by validGitHEAD without following the target.
		return false, false
	}
	if !validGitHEADWithResolver(resolver, head) {
		return false, true
	}
	common, commonState := gitCommonDirStateWithResolver(resolver, dir, nil)
	if commonState != gitCommonDirResolved {
		return false, false
	}
	for _, entry := range []string{filepath.Join(common, "objects"), filepath.Join(common, "refs")} {
		opened, _, err := resolver.open(entry)
		if err != nil {
			if isMissingPathError(err) {
				return false, true
			}
			return false, false
		}
		info, statErr := opened.Stat()
		_ = opened.Close()
		if statErr != nil {
			return false, false
		}
		if !info.IsDir() {
			return false, true
		}
	}
	return true, gitMetadataDirectoryPathsSafeWithResolver(resolver, dir)
}

func gitMetadataDirectoryPathsSafe(repoRoot, gitDir string) bool {
	resolver, err := newSameVolumePathResolver(repoRoot)
	if err != nil {
		return false
	}
	defer resolver.Close()
	return gitMetadataDirectoryPathsSafeWithResolver(resolver, gitDir)
}

// gitLocalConfigPreflight retains only the repository-format settings that can
// change which additional config, worktree path, or promisor remote Git opens.
// The ordinary Git config API follows include.path while it is parsing a file,
// before a later command-scope override can replace the value. Promisor remotes
// have the same ordering problem: Git registers a true remote.*.promisor or any
// remote.*.partialCloneFilter monotonically, while extensions.partialClone is
// read directly from the repository-format file. A later -c value cannot undo
// either one. The metadata guard therefore has to decide on those namespaces
// before Git starts: includes are refused unless they are a single plain
// [include] naming a regular file beside the config (read and checked here in
// Git's order), and a partial clone is admitted only when the runtime Git
// honours GIT_NO_LAZY_FETCH.
type gitLocalConfigPreflight struct {
	hasInclude               bool
	hasPartialCloneExtension bool
	hasPromisorRemote        bool
	worktreeConfig           bool
	coreWorktree             string
	hasCoreWorktree          bool
	directCoreWorktree       *string
}

// declaresPartialClone reports whether this config makes Git treat the
// repository as a partial clone, i.e. whether a missing object would be
// lazily fetched from a promisor remote unless GIT_NO_LAZY_FETCH stops it.
func (config gitLocalConfigPreflight) declaresPartialClone() bool {
	return config.hasPartialCloneExtension || config.hasPromisorRemote
}

// gitLocalConfigPreflightFromOpened reads repository config from the handle the
// rooted resolver already opened and classified. Reopening its pathname would
// give a concurrent rename or redirect a second chance to select a different
// file. Reuse the existing one-MiB metadata-file ceiling so a hostile config
// cannot turn this content check into an unbounded allocation; exceeding the
// ceiling fails closed before any bytes are read.
func gitLocalConfigPreflightFromOpened(opened *os.File, info os.FileInfo) (gitLocalConfigPreflight, bool) {
	return gitLocalConfigPreflightFromOpenedWithInclude(opened, info, nil)
}

// gitLocalConfigPreflightFromOpenedWithInclude is gitLocalConfigPreflightFromOpened
// for the repository's own config, which may follow one bare-filename include
// through readInclude.
func gitLocalConfigPreflightFromOpenedWithInclude(opened *os.File, info os.FileInfo, readInclude gitLocalIncludeReader) (gitLocalConfigPreflight, bool) {
	content, ok := readGitLocalConfigFromOpened(opened, info)
	if !ok {
		return gitLocalConfigPreflight{}, false
	}
	return parseGitLocalConfigPreflightWithInclude(content, readInclude)
}

// readGitLocalConfigFromOpened returns the whole content of an opened config
// file under the one-MiB metadata ceiling, or false for anything that is not a
// regular file read in full.
func readGitLocalConfigFromOpened(opened *os.File, info os.FileInfo) ([]byte, bool) {
	if info.Size() < 0 || info.Size() > maxGitFileBytes {
		return nil, false
	}
	regular, err := openedFileIsRegular(opened, info)
	if err != nil || !regular {
		return nil, false
	}
	content, whole, ok := readGitPointerWindowFromOpened(opened, maxGitFileBytes, info.Size())
	if !ok || !whole {
		// A file that grew after the handle's Stat is not the file whose size was
		// admitted above. Refuse instead of parsing a raced prefix.
		return nil, false
	}
	return content, true
}

// gitLocalIncludeReaderBeside reads a bare-filename include from the directory
// of the config at configPath (whose opened handle resolved to resolvedConfig),
// with the same rooted, same-volume, regular-file and size checks as the config
// itself. The resolver follows same-volume symlinks, so the include is also
// refused unless it resolved to exactly that name beside the resolved config:
// the file Git reads must be the file checked here, not whatever a link names.
func gitLocalIncludeReaderBeside(resolver *sameVolumePathResolver, configPath, resolvedConfig string) gitLocalIncludeReader {
	return func(name string) ([]byte, bool) {
		if resolvedConfig == "" || !gitLocalIncludeNameSafe(name) {
			return nil, false
		}
		opened, resolved, err := resolver.openWithLeafPolicy(filepath.Join(filepath.Dir(configPath), name), true)
		if err != nil {
			return nil, false
		}
		defer func() { _ = opened.Close() }()
		if filepath.Dir(resolved) != filepath.Dir(resolvedConfig) || filepath.Base(resolved) != name {
			return nil, false
		}
		info, err := opened.Stat()
		if err != nil {
			return nil, false
		}
		return readGitLocalConfigFromOpened(opened, info)
	}
}

// gitConfigLogicalLines applies the part of Git's config lexer needed before
// section/key parsing: comments outside quotes end a line, and a final
// unescaped backslash joins the next physical line without the newline. It is
// deliberately strict on malformed quotes and a continuation at EOF. Git would
// fail locally on those inputs too, and a fail-closed answer cannot conceal an
// include directive behind syntax this parser did not understand.
func gitConfigLogicalLines(content []byte) ([]string, bool) {
	if bytes.IndexByte(content, 0) >= 0 {
		return nil, false
	}
	lines := make([]string, 0, bytes.Count(content, []byte{'\n'})+1)
	var logical strings.Builder
	inQuote := false
	for offset := 0; offset < len(content); {
		end := bytes.IndexByte(content[offset:], '\n')
		hasNewline := end >= 0
		if hasNewline {
			end += offset
		} else {
			end = len(content)
		}
		physical := content[offset:end]
		if len(physical) > 0 && physical[len(physical)-1] == '\r' {
			physical = physical[:len(physical)-1]
		}

		fragmentEnd := len(physical)
		continued := false
		for index := 0; index < len(physical); index++ {
			switch physical[index] {
			case '\\':
				if index+1 == len(physical) {
					fragmentEnd = index
					continued = true
					index = len(physical)
					continue
				}
				// The escaped byte cannot start/end a quote or start a comment.
				index++
			case '"':
				inQuote = !inQuote
			case '#', ';':
				if !inQuote {
					fragmentEnd = index
					index = len(physical)
				}
			}
		}
		logical.Write(physical[:fragmentEnd])
		if continued {
			if !hasNewline {
				return nil, false
			}
		} else {
			if inQuote {
				return nil, false
			}
			lines = append(lines, logical.String())
			logical.Reset()
		}
		if !hasNewline {
			break
		}
		offset = end + 1
	}
	if logical.Len() != 0 || inQuote {
		return nil, false
	}
	return lines, true
}

// parseGitConfigSection returns the case-folded base section and whether the
// header carries a subsection. It accepts Git's quoted modern form and the old
// dotted form. The latter matters to the guard even when a particular Git
// version would not turn it into the exact include.path key: rejecting the
// complete include namespace avoids making safety depend on parser-version
// quirks in the executable found on PATH.
func parseGitConfigSection(line string) (section string, subsection, header, ok bool) {
	line = strings.TrimLeft(line, " \t\v\f\r")
	if line == "" || line[0] != '[' {
		return "", false, false, true
	}
	header = true
	if len(line) < 3 || !(asciiAlphaNumeric(line[1]) || line[1] == '-' || line[1] == '.') {
		return "", false, true, false
	}
	index := 2
	for index < len(line) && (asciiAlphaNumeric(line[index]) || line[index] == '-') {
		index++
	}
	section = strings.ToLower(line[1:index])
	if index >= len(line) {
		return "", false, true, false
	}

	switch line[index] {
	case ']':
		index++
	case '.':
		subsection = true
		index++
		start := index
		for index < len(line) && line[index] != ']' {
			if line[index] == '\n' || line[index] == '\r' {
				return "", false, true, false
			}
			index++
		}
		if index == start || index >= len(line) {
			return "", false, true, false
		}
		index++
	default:
		if !asciiConfigSpace(line[index]) {
			return "", false, true, false
		}
		for index < len(line) && asciiConfigSpace(line[index]) {
			index++
		}
		if index >= len(line) || line[index] != '"' {
			return "", false, true, false
		}
		subsection = true
		index++
		closed := false
		for index < len(line) {
			switch line[index] {
			case '\\':
				if index+1 >= len(line) {
					return "", false, true, false
				}
				index += 2
				continue
			case '"':
				index++
				closed = true
			}
			if closed {
				break
			}
			index++
		}
		if !closed {
			return "", false, true, false
		}
		for index < len(line) && asciiConfigSpace(line[index]) {
			index++
		}
		if index >= len(line) || line[index] != ']' {
			return "", false, true, false
		}
		index++
	}
	if strings.Trim(line[index:], " \t\v\f\r") != "" {
		return "", false, true, false
	}
	return section, subsection, true, true
}

func asciiAlpha(value byte) bool {
	return value >= 'a' && value <= 'z' || value >= 'A' && value <= 'Z'
}

func asciiAlphaNumeric(value byte) bool {
	return asciiAlpha(value) || value >= '0' && value <= '9'
}

func asciiConfigSpace(value byte) bool {
	switch value {
	case ' ', '\t', '\v', '\f', '\r':
		return true
	default:
		return false
	}
}

func parseGitConfigVariable(line string) (name, rawValue string, hasValue, ok bool) {
	line = strings.TrimLeft(line, " \t\v\f\r")
	if line == "" {
		return "", "", false, true
	}
	if !asciiAlpha(line[0]) {
		return "", "", false, false
	}
	index := 1
	for index < len(line) && (asciiAlphaNumeric(line[index]) || line[index] == '-') {
		index++
	}
	name = strings.ToLower(line[:index])
	for index < len(line) && asciiConfigSpace(line[index]) {
		index++
	}
	if index == len(line) {
		return name, "", false, true
	}
	if line[index] != '=' {
		return "", "", false, false
	}
	return name, line[index+1:], true, true
}

func parseGitConfigValue(raw string) (string, bool) {
	raw = strings.Trim(raw, " \t\v\f\r")
	var value strings.Builder
	inQuote := false
	for index := 0; index < len(raw); index++ {
		switch raw[index] {
		case '"':
			inQuote = !inQuote
		case '\\':
			if index+1 >= len(raw) {
				return "", false
			}
			index++
			switch raw[index] {
			case '\\', '"':
				value.WriteByte(raw[index])
			case 'n':
				value.WriteByte('\n')
			case 't':
				value.WriteByte('\t')
			case 'b':
				value.WriteByte('\b')
			default:
				return "", false
			}
		default:
			value.WriteByte(raw[index])
		}
	}
	if inQuote {
		return "", false
	}
	return value.String(), true
}

func parseGitConfigBool(value string, implicit bool) (bool, bool) {
	if implicit {
		return true, true
	}
	value = strings.TrimSpace(strings.ToLower(value))
	switch value {
	case "", "false", "no", "off":
		return false, true
	case "true", "yes", "on":
		return true, true
	}
	// Git accepts a numeric prefix (including hexadecimal and values with a
	// unit suffix) and interprets zero as false, non-zero as true.
	end := 0
	if end < len(value) && (value[end] == '+' || value[end] == '-') {
		end++
	}
	digits := end
	base := 10
	if end+2 <= len(value) && value[end] == '0' && (value[end+1] == 'x') {
		base = 16
		end += 2
		digits = end
		for end < len(value) && (value[end] >= '0' && value[end] <= '9' || value[end] >= 'a' && value[end] <= 'f') {
			end++
		}
	} else {
		for end < len(value) && value[end] >= '0' && value[end] <= '9' {
			end++
		}
	}
	if end == digits {
		return false, false
	}
	var number int64
	if base == 16 {
		sign := int64(1)
		prefix := 0
		if value[prefix] == '+' || value[prefix] == '-' {
			if value[prefix] == '-' {
				sign = -1
			}
			prefix++
		}
		unsigned, err := strconv.ParseUint(value[prefix+2:end], 16, 64)
		if err != nil || unsigned > uint64(^uint64(0)>>1) {
			return false, false
		}
		number = sign * int64(unsigned)
	} else {
		var err error
		number, err = strconv.ParseInt(value[:end], 10, 64)
		if err != nil {
			return false, false
		}
	}
	return number != 0, true
}

// gitLocalIncludeReader returns the bytes of a bare-filename include that sits
// beside the config being parsed, or false when it cannot be read safely.
type gitLocalIncludeReader func(name string) ([]byte, bool)

func parseGitLocalConfigPreflight(content []byte) (gitLocalConfigPreflight, bool) {
	return parseGitLocalConfigPreflightWithInclude(content, nil)
}

// parseGitLocalConfigPreflightWithInclude parses repository config and, when
// readInclude is set, follows a single plain [include] whose path is a bare
// filename (issue #425). Every other include form still sets hasInclude.
func parseGitLocalConfigPreflightWithInclude(content []byte, readInclude gitLocalIncludeReader) (gitLocalConfigPreflight, bool) {
	var result gitLocalConfigPreflight
	if !result.apply(content, readInclude) {
		return gitLocalConfigPreflight{}, false
	}
	return result, true
}

// gitLocalIncludeNameSafe admits only a bare filename: no directory part, no
// home (~) or %(prefix) expansion, nothing Git would resolve elsewhere.
func gitLocalIncludeNameSafe(name string) bool {
	if name == "" || name == "." || name == ".." {
		return false
	}
	if strings.ContainsAny(name, "/\\:~%\x00") {
		return false
	}
	return filepath.Base(name) == name && !filepath.IsAbs(name)
}

func (result *gitLocalConfigPreflight) apply(content []byte, readInclude gitLocalIncludeReader) bool {
	// Git accepts exactly one UTF-8 byte-order mark at byte zero. Normalize that
	// one prefix before lexing, but leave displaced or repeated marks intact so
	// syntax Git rejects still fails closed here.
	if bytes.HasPrefix(content, []byte{0xef, 0xbb, 0xbf}) {
		content = content[3:]
	}
	lines, ok := gitConfigLogicalLines(content)
	if !ok {
		return false
	}
	section := ""
	topLevel := false
	includeSeen, includeRead := false, false
	for _, line := range lines {
		parsedSection, subsection, header, sectionOK := parseGitConfigSection(line)
		if !sectionOK {
			return false
		}
		if header {
			if parsedSection == "include" && !subsection && readInclude != nil && !includeSeen {
				// A plain [include] is the one include form this preflight can
				// follow; its path is checked and read below, in Git's order.
				includeSeen = true
				section = parsedSection
				topLevel = true
				continue
			}
			if parsedSection == "include" || parsedSection == "includeif" {
				result.hasInclude = true
				return true
			}
			section = parsedSection
			topLevel = !subsection
			continue
		}
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			continue
		}
		if section == "" {
			return false
		}
		name, rawValue, hasValue, variableOK := parseGitConfigVariable(line)
		if !variableOK {
			return false
		}
		if section == "include" {
			// Only reachable with a reader, i.e. for the repository's own config.
			// Anything other than one bare filename keeps today's refusal.
			if name != "path" || !hasValue || includeRead {
				result.hasInclude = true
				return true
			}
			value, valueOK := parseGitConfigValue(rawValue)
			if !valueOK || !gitLocalIncludeNameSafe(value) {
				result.hasInclude = true
				return true
			}
			includeRead = true
			included, readOK := readInclude(value)
			if !readOK {
				result.hasInclude = true
				return true
			}
			// Ordinary config reads expand includes here. Repository setup
			// also reads the main file without includes. Check config.worktree
			// if either view enables it, until a later direct key sets both.
			directWorktreeConfig := result.worktreeConfig
			if !result.apply(included, nil) {
				return false
			}
			result.worktreeConfig = directWorktreeConfig || result.worktreeConfig
			if result.hasInclude {
				return true
			}
			continue
		}
		if section == "remote" && !topLevel {
			switch name {
			case "promisor":
				value, valueOK := parseGitConfigValue(rawValue)
				if !valueOK {
					return false
				}
				enabled, boolOK := parseGitConfigBool(value, !hasValue)
				if !boolOK {
					return false
				}
				// Git's promisor callback adds on true but does not remove on a
				// later false, so preserve any true occurrence rather than applying
				// ordinary last-value-wins semantics.
				if enabled {
					result.hasPromisorRemote = true
				}
			case "partialclonefilter":
				if !hasValue {
					return false
				}
				if _, valueOK := parseGitConfigValue(rawValue); !valueOK {
					return false
				}
				// Merely configuring a filter registers the named remote as a
				// promisor, even without remote.<name>.promisor=true.
				result.hasPromisorRemote = true
			}
			continue
		}
		if !topLevel || name == "" {
			continue
		}
		switch {
		case section == "extensions" && name == "partialclone":
			if !hasValue {
				return false
			}
			if _, valueOK := parseGitConfigValue(rawValue); !valueOK {
				return false
			}
			result.hasPartialCloneExtension = true
		case section == "extensions" && name == "worktreeconfig":
			value, valueOK := parseGitConfigValue(rawValue)
			if !valueOK {
				return false
			}
			enabled, boolOK := parseGitConfigBool(value, !hasValue)
			if !boolOK {
				return false
			}
			result.worktreeConfig = enabled
		case section == "core" && name == "worktree":
			if !hasValue {
				return false
			}
			value, valueOK := parseGitConfigValue(rawValue)
			if !valueOK || strings.IndexByte(value, 0) >= 0 {
				return false
			}
			result.coreWorktree = value
			result.hasCoreWorktree = true
			if readInclude != nil {
				result.directCoreWorktree = &value
			}
		}
	}
	if includeSeen && !includeRead {
		result.hasInclude = true
	}
	return true
}

// Check both the path used by repository setup and the one reported by
// include-aware config reads. A later direct key replaces both values.
func (config gitLocalConfigPreflight) worktreePathsSafe(resolver *sameVolumePathResolver, gitDir string) bool {
	if direct := config.directCoreWorktree; direct != nil && *direct != config.coreWorktree &&
		!gitCoreWorktreePathSafeWithResolver(resolver, gitDir, *direct) {
		return false
	}
	return !config.hasCoreWorktree || gitCoreWorktreePathSafeWithResolver(resolver, gitDir, config.coreWorktree)
}

func gitCoreWorktreePathSafeWithResolver(resolver *sameVolumePathResolver, gitDir, value string) bool {
	target := filepath.FromSlash(value)
	if target == "" {
		target = gitDir
	} else if absoluteTarget, absolute := gitAbsolutePath(gitDir, target); absolute {
		target = absoluteTarget
	} else {
		target = gitJoinRelative(gitDir, target)
	}
	if !gitTargetPathValid(target) {
		return false
	}
	opened, _, err := resolver.open(target)
	if err != nil {
		// A missing same-volume worktree makes Git fail locally at chdir. Mount,
		// volume, redirect and permission failures are not safe to hand to Git.
		return isMissingPathError(err)
	}
	_ = opened.Close()
	return true
}

func gitMetadataDirectoryPathsSafeWithResolver(resolver *sameVolumePathResolver, gitDir string) bool {
	common, commonState := gitCommonDirStateWithResolver(resolver, gitDir, nil)
	if commonState != gitCommonDirResolved {
		return false
	}
	commonConfigPath := filepath.Join(common, "config")
	worktreeConfigPath := filepath.Join(gitDir, "config.worktree")
	var commonConfig, worktreeConfig gitLocalConfigPreflight
	commonConfigValid, worktreeConfigValid := true, true
	objectsPath := filepath.Join(common, "objects")
	reftablePath := filepath.Join(common, "reftable")
	resolvedObjects := ""
	entries := []string{
		filepath.Join(gitDir, "HEAD"),
		filepath.Join(gitDir, "index"),
		worktreeConfigPath,
		objectsPath,
		filepath.Join(common, "refs"),
		filepath.Join(common, "packed-refs"),
		filepath.Join(common, "shallow"),
		reftablePath,
		commonConfigPath,
		filepath.Join(common, "info", "exclude"),
		filepath.Join(common, "info", "grafts"),
	}
	for index := 0; index < len(entries); index++ {
		entry := entries[index]
		opened, resolved, err := resolver.open(entry)
		if err == nil {
			info, statErr := opened.Stat()
			if statErr != nil {
				_ = opened.Close()
				return false
			}
			regular, regularErr := openedFileIsRegular(opened, info)
			if regularErr != nil || (!regular && !info.IsDir()) {
				_ = opened.Close()
				return false
			}
			if entry == objectsPath && info.IsDir() {
				resolvedObjects = resolved
			}
			if regular {
				switch entry {
				case commonConfigPath:
					commonConfig, commonConfigValid = gitLocalConfigPreflightFromOpenedWithInclude(opened, info,
						gitLocalIncludeReaderBeside(resolver, commonConfigPath, resolved))
				case worktreeConfigPath:
					worktreeConfig, worktreeConfigValid = gitLocalConfigPreflightFromOpened(opened, info)
				}
			}
			_ = opened.Close()
			continue
		}
		if !isMissingPathError(err) {
			return false
		}
	}
	if !commonConfigValid || commonConfig.hasInclude {
		return false
	}
	partialClone := commonConfig.declaresPartialClone()
	if !commonConfig.worktreePathsSafe(resolver, gitDir) {
		return false
	}
	if commonConfig.worktreeConfig {
		if !worktreeConfigValid || worktreeConfig.hasInclude {
			return false
		}
		partialClone = partialClone || worktreeConfig.declaresPartialClone()
		if !worktreeConfig.worktreePathsSafe(resolver, gitDir) {
			return false
		}
	}
	objectStores := make([]string, 0)
	if resolvedObjects != "" {
		var safe bool
		objectStores, safe = gitAlternateObjectDirectoriesWithResolver(resolver, resolvedObjects)
		if !safe {
			return false
		}
	}
	// Fixed path checks are not enough for Git's derived metadata reads. HEAD
	// can name a recursive symbolic ref; `log --all` enumerates every loose
	// ref; reflog syntax reads logs/<ref>; split indexes name sharedindex.<oid>;
	// and object ids select loose-object, pack, commit-graph, and MIDX children.
	// Validate the complete administrative trees (plus every recursive
	// alternate object store) so all of those dynamic paths inherit the same
	// mount, volume, redirect, and special-file policy as the fixed entries.
	trees := []string{gitDir, common}
	trees = append(trees, objectStores...)
	if !gitMetadataTreesSafeWithResolver(resolver, trees) {
		return false
	}
	// A partial clone is admitted only when the Git that will run here honours
	// GIT_NO_LAZY_FETCH for every lazy fetch (see gitutil.LazyFetchGuard: Git
	// 2.45.1+, or the 2.39.4-2.44.1 backports). With it, a missing promised
	// object is a local read failure and no fetch process is ever started. Any
	// other Git -- 2.45.0 included -- can still spawn the fetch, which may stat a
	// local or UNC promisor URL before GIT_ALLOW_PROTOCOL denies the transport,
	// so it keeps the refusal. The probe runs in the repository directory, where
	// the provider's own Git commands run, and is asked last so only a
	// repository that passed every filesystem check pays for it.
	return !partialClone || gitLazyFetchGuard(resolver.commandDir).Effective
}

// gitLazyFetchGuard reports whether the Git that runs in dir honours
// GIT_NO_LAZY_FETCH. It is a variable only so tests can stand in another Git;
// production always uses gitutil.LazyFetchGuard, whose per-process cache gives
// the safety decision and its diagnosis the same answer.
var gitLazyFetchGuard = gitutil.LazyFetchGuard

const (
	// A repository with more structural metadata than this is refused before
	// Git starts. The ceilings match the largest raw discovery surfaces in this
	// provider: high enough for large unpacked object stores, but fixed so a
	// hostile administrative tree cannot turn validation into an unbounded walk.
	maxGitMetadataTreeEntries   = 2_000_000
	maxGitMetadataTreePathBytes = 256 << 20
)

type gitMetadataTreeValidation struct {
	resolver        *sameVolumePathResolver
	entries         int
	pathBytes       int
	reftableBytes   int64
	reftableEntries int
	seenDirs        map[string]gitMetadataTreeRole
	seenReftables   map[string]struct{}
	adminRoots      map[string]struct{}
	pendingSockets  map[string]struct{}
}

type gitMetadataEntryKind uint8

const (
	gitMetadataEntrySpecial gitMetadataEntryKind = iota
	gitMetadataEntryRegular
	gitMetadataEntryDirectory
	gitMetadataEntryRedirect
	gitMetadataEntrySocket
)

type gitMetadataDirectoryEntry struct {
	name string
	kind gitMetadataEntryKind
}

type gitMetadataTreeDirectory struct {
	path          string
	reftable      bool
	adminRoot     bool
	commonRoot    bool
	worktreesRoot bool
}

type gitMetadataTreeRole uint8

const (
	gitMetadataTreeScanned gitMetadataTreeRole = 1 << iota
	gitMetadataTreeAdminRoot
	gitMetadataTreeCommonRoot
	gitMetadataTreeWorktreesRoot
)

var errGitMetadataTreeBound = errors.New("Git metadata tree exceeded its structural validation bound")

// gitMetadataTreesSafeWithResolver walks complete Git administrative trees
// through the rooted resolver. Readdirnames enumerates from the already-opened
// directory handle without an implicit Lstat; each name is then inspected by
// the resolver, which runs the mount preflight before its first metadata lookup.
// Special files are rejected without opening, so a writerless FIFO cannot park
// the validator. Directory redirects that remain on the local filesystem are
// followed and scanned, with canonical-path deduplication to bound cycles.
func gitMetadataTreesSafeWithResolver(resolver *sameVolumePathResolver, roots []string) bool {
	validation := gitMetadataTreeValidation{
		resolver:       resolver,
		seenDirs:       make(map[string]gitMetadataTreeRole),
		seenReftables:  make(map[string]struct{}),
		adminRoots:     make(map[string]struct{}),
		pendingSockets: make(map[string]struct{}),
	}
	queue := make([]gitMetadataTreeDirectory, 0, len(roots))
	queuedRoots := make(map[string]int, len(roots))
	for index, root := range roots {
		relative, ok := validation.relativePath(root)
		if !ok {
			return false
		}
		candidate := gitMetadataTreeDirectory{
			path:       relative,
			adminRoot:  index < 2,
			commonRoot: index == 1,
		}
		if existing, duplicate := queuedRoots[relative]; duplicate {
			queue[existing].adminRoot = queue[existing].adminRoot || candidate.adminRoot
			queue[existing].commonRoot = queue[existing].commonRoot || candidate.commonRoot
			continue
		}
		if !validation.admitRetainedPath(relative) {
			return false
		}
		queuedRoots[relative] = len(queue)
		queue = append(queue, candidate)
	}
	for cursor := 0; cursor < len(queue); cursor++ {
		current := queue[cursor]
		opened, resolved, err := resolver.open(filepath.Join(resolver.baseResolved, current.path))
		if err != nil {
			return false
		}
		info, err := opened.Stat()
		if err != nil || !info.IsDir() {
			_ = opened.Close()
			return false
		}
		resolvedKey, ok := validation.relativePath(resolved)
		if !ok {
			_ = opened.Close()
			return false
		}
		if current.adminRoot {
			validation.adminRoots[resolvedKey] = struct{}{}
		}
		if current.reftable {
			if _, checked := validation.seenReftables[resolvedKey]; !checked {
				if !validation.reftableStackSafe(resolved) {
					_ = opened.Close()
					return false
				}
				validation.seenReftables[resolvedKey] = struct{}{}
			}
		}
		role := gitMetadataTreeScanned
		if current.adminRoot {
			role |= gitMetadataTreeAdminRoot
		}
		if current.commonRoot {
			role |= gitMetadataTreeCommonRoot
		}
		if current.worktreesRoot {
			role |= gitMetadataTreeWorktreesRoot
		}
		seenRole := validation.seenDirs[resolvedKey]
		if seenRole&role == role {
			_ = opened.Close()
			continue
		}
		validation.seenDirs[resolvedKey] = seenRole | role

		for {
			entries, readErr := readGitMetadataDirectory(opened, resolved, resolver, 256, validation.admit)
			for _, entry := range entries {
				child := filepath.Join(resolved, entry.name)
				childKey, keyOK := validation.relativePath(child)
				if !keyOK {
					_ = opened.Close()
					return false
				}
				if entry.kind != gitMetadataEntryRedirect {
					switch entry.kind {
					case gitMetadataEntryRegular:
						continue
					case gitMetadataEntrySocket:
						// Git's built-in fsmonitor daemon owns this one socket.
						// Every subprocess explicitly disables core.fsmonitor, so it
						// cannot connect while the metadata preflight permits it.
						if strings.EqualFold(entry.name, "fsmonitor--daemon.ipc") {
							validation.pendingSockets[resolvedKey] = struct{}{}
							continue
						}
						_ = opened.Close()
						return false
					case gitMetadataEntryDirectory:
						reftable := false
						if current.adminRoot {
							var nameSafe bool
							reftable, nameSafe = validation.matchesGitDirectoryName(resolved, child, entry.name, "reftable")
							if !nameSafe {
								_ = opened.Close()
								return false
							}
						}
						worktreesRoot := false
						if current.commonRoot {
							var nameSafe bool
							worktreesRoot, nameSafe = validation.matchesGitDirectoryName(resolved, child, entry.name, "worktrees")
							if !nameSafe {
								_ = opened.Close()
								return false
							}
						}
						queue = append(queue, gitMetadataTreeDirectory{
							path:          childKey,
							reftable:      reftable,
							adminRoot:     current.worktreesRoot,
							worktreesRoot: worktreesRoot,
						})
						continue
					default:
						// Lstat-like inspection cannot block on a FIFO/device;
						// reject it without opening it at all.
						_ = opened.Close()
						return false
					}
				}

				// Redirects need the full rooted walk so every hop is checked and
				// a safe same-volume directory target can itself be scanned.
				childFile, childResolved, openErr := resolver.open(child)
				if openErr != nil {
					// An entry removed between ReadDir and Open is absent when Git
					// starts too. Redirect, permission, mount, and type failures are
					// uncertainty and therefore fail closed.
					if isMissingPathError(openErr) {
						continue
					}
					_ = opened.Close()
					return false
				}
				childInfo, statErr := childFile.Stat()
				if statErr != nil {
					_ = childFile.Close()
					_ = opened.Close()
					return false
				}
				regular, regularErr := openedFileIsRegular(childFile, childInfo)
				_ = childFile.Close()
				if regularErr != nil {
					_ = opened.Close()
					return false
				}
				switch {
				case regular:
					continue
				case childInfo.IsDir():
					childResolvedKey, keyOK := validation.relativePath(childResolved)
					if !keyOK {
						_ = opened.Close()
						return false
					}
					reftable := false
					if current.adminRoot {
						var nameSafe bool
						reftable, nameSafe = validation.matchesGitDirectoryNameWithInfo(resolved, entry.name, "reftable", childInfo)
						if !nameSafe {
							_ = opened.Close()
							return false
						}
					}
					worktreesRoot := false
					if current.commonRoot {
						var nameSafe bool
						worktreesRoot, nameSafe = validation.matchesGitDirectoryNameWithInfo(resolved, entry.name, "worktrees", childInfo)
						if !nameSafe {
							_ = opened.Close()
							return false
						}
					}
					if !validation.admitRetainedPath(childResolvedKey) {
						_ = opened.Close()
						return false
					}
					queue = append(queue, gitMetadataTreeDirectory{
						path:          childResolvedKey,
						reftable:      reftable,
						adminRoot:     current.worktreesRoot,
						worktreesRoot: worktreesRoot,
					})
				default:
					// Git can block on FIFOs/devices, and Windows reparse data
					// must not be treated as an ordinary disk file.
					_ = opened.Close()
					return false
				}
			}
			if readErr == nil {
				continue
			}
			_ = opened.Close()
			if !errors.Is(readErr, io.EOF) && !isMissingPathError(readErr) {
				return false
			}
			break
		}
	}
	for directory := range validation.pendingSockets {
		if _, allowed := validation.adminRoots[directory]; !allowed {
			return false
		}
	}
	return true
}

func (v *gitMetadataTreeValidation) matchesGitDirectoryName(parent, child, listed, expected string) (bool, bool) {
	if listed == expected {
		return true, true
	}
	if !strings.EqualFold(listed, expected) {
		return false, true
	}
	opened, _, err := v.resolver.open(child)
	if err != nil {
		return false, false
	}
	info, statErr := opened.Stat()
	_ = opened.Close()
	if statErr != nil || !info.IsDir() {
		return false, false
	}
	return v.matchesGitDirectoryNameWithInfo(parent, listed, expected, info)
}

func (v *gitMetadataTreeValidation) matchesGitDirectoryNameWithInfo(parent, listed, expected string, childInfo os.FileInfo) (bool, bool) {
	if listed == expected {
		return true, true
	}
	if !strings.EqualFold(listed, expected) {
		return false, true
	}
	opened, _, err := v.resolver.open(filepath.Join(parent, expected))
	if err != nil {
		return false, isMissingPathError(err)
	}
	info, statErr := opened.Stat()
	_ = opened.Close()
	if statErr != nil {
		return false, false
	}
	return info.IsDir() && os.SameFile(info, childInfo), true
}

// reftableStackSafe validates one stack's path-bearing tables.list. Unlike
// loose refnames, Git's reftable parser accepts raw names containing `..` and
// joins them onto the stack directory, so walking the directory tree alone does
// not reveal every file Git can open. The validation budget is aggregate across
// the common stack and all linked-worktree stacks reached by the metadata walk.
func (v *gitMetadataTreeValidation) reftableStackSafe(directory string) bool {
	manifest := filepath.Join(directory, "tables.list")
	opened, _, err := v.resolver.open(manifest)
	if err != nil {
		return isMissingPathError(err)
	}
	defer opened.Close()
	info, err := opened.Stat()
	if err != nil {
		return false
	}
	regular, err := openedFileIsRegular(opened, info)
	if err != nil {
		return false
	}
	if !regular {
		// Git's fopen fails locally on a directory. A FIFO/device can block and
		// must be rejected before Git opens it.
		return info.IsDir()
	}
	if info.Size() < 0 || info.Size() > maxGitReftableListBytes ||
		info.Size() > maxGitReftableAggregateBytes-v.reftableBytes {
		return false
	}
	content, whole, ok := readGitPointerWindowFromOpened(opened, maxGitReftableListBytes, info.Size())
	if !ok || !whole {
		return false
	}
	remainingEntries := maxGitReftableAggregateEntries - v.reftableEntries
	if remainingEntries < 0 {
		return false
	}
	names, ok := parseGitReftableTableNames(content, min(maxGitReftableEntries, remainingEntries))
	if !ok {
		return false
	}
	v.reftableBytes += info.Size()
	v.reftableEntries += len(names)
	for _, name := range names {
		table, _, openErr := v.resolver.open(filepath.Join(directory, filepath.FromSlash(name)))
		if openErr != nil {
			if isMissingPathError(openErr) {
				continue
			}
			return false
		}
		tableInfo, statErr := table.Stat()
		if statErr != nil {
			_ = table.Close()
			return false
		}
		tableRegular, regularErr := openedFileIsRegular(table, tableInfo)
		_ = table.Close()
		if regularErr != nil || (!tableRegular && !tableInfo.IsDir()) {
			return false
		}
	}
	return true
}

func (v *gitMetadataTreeValidation) relativePath(path string) (string, bool) {
	if !filepath.IsAbs(path) {
		path = filepath.Join(v.resolver.baseResolved, path)
	}
	relative, err := filepath.Rel(v.resolver.baseResolved, path)
	if err != nil || filepath.IsAbs(relative) {
		return "", false
	}
	return filepath.Clean(relative), true
}

func (v *gitMetadataTreeValidation) admit(path string) bool {
	if v.entries >= maxGitMetadataTreeEntries {
		return false
	}
	relative, ok := v.relativePath(path)
	if !ok {
		return false
	}
	if !v.admitRetainedPath(relative) {
		return false
	}
	v.entries++
	return true
}

func (v *gitMetadataTreeValidation) admitRetainedPath(relative string) bool {
	pathBytes := len(relative) + 1
	if pathBytes > maxGitMetadataTreePathBytes-v.pathBytes {
		return false
	}
	v.pathBytes += pathBytes
	return true
}

const (
	// Reftable stacks are normally compacted to a handful of files. These
	// ceilings keep hostile manifests bounded while leaving ample headroom for
	// repositories whose compaction has fallen behind.
	maxGitReftableListBytes        = 1 << 20
	maxGitReftableEntries          = 4096
	maxGitReftableAggregateBytes   = 16 << 20
	maxGitReftableAggregateEntries = 65_536
)

func parseGitReftableTableNames(content []byte, maxEntries int) ([]string, bool) {
	if len(content) > maxGitReftableListBytes || bytes.IndexByte(content, 0) >= 0 {
		return nil, false
	}
	names := make([]string, 0)
	for _, line := range bytes.Split(content, []byte{'\n'}) {
		if len(line) == 0 {
			continue
		}
		if len(line) > maxGitPointerBytes || len(names) >= maxEntries {
			return nil, false
		}
		name := string(line)
		native := filepath.FromSlash(name)
		if native == "." || native == ".." || filepath.IsAbs(native) || filepath.VolumeName(native) != "" || filepath.Base(native) != native {
			return nil, false
		}
		names = append(names, name)
	}
	return names, true
}

const (
	maxGitAlternatesAggregateBytes = 1 << 20
	maxGitAlternateEntries         = 4096
	maxGitAlternateDepth           = 5
)

type gitAlternatesValidation struct {
	resolver          *sameVolumePathResolver
	remainingBytes    int64
	remainingPaths    int
	resolvedPathBytes int
	seen              map[string]struct{}
	objectDirs        []string
}

// gitAlternatesPathsSafe validates the path-bearing contents Git reads from
// objects/info/alternates, including the recursive alternates Git follows.
// Transport guards do not cover filesystem UNC paths, so every entry is
// resolved with the same rooted, same-volume walker as fixed metadata paths.
func gitAlternatesPathsSafe(repoRoot, objectsDir string) bool {
	resolver, err := newSameVolumePathResolver(repoRoot)
	if err != nil {
		return false
	}
	defer resolver.Close()
	return gitAlternatesPathsSafeWithResolver(resolver, objectsDir)
}

func gitAlternatesPathsSafeWithResolver(resolver *sameVolumePathResolver, objectsDir string) bool {
	_, safe := gitAlternateObjectDirectoriesWithResolver(resolver, objectsDir)
	return safe
}

// gitAlternateObjectDirectoriesWithResolver returns the object-store roots
// Git can reach through its bounded recursive alternates chain. The caller
// uses those roots for complete structural validation after the path-bearing
// alternates files themselves have been read safely here.
func gitAlternateObjectDirectoriesWithResolver(resolver *sameVolumePathResolver, objectsDir string) ([]string, bool) {
	validation := gitAlternatesValidation{
		resolver:       resolver,
		remainingBytes: maxGitAlternatesAggregateBytes,
		remainingPaths: maxGitAlternateEntries,
		seen:           make(map[string]struct{}),
	}
	if !validation.admitObjectDirectory(objectsDir) {
		return nil, false
	}
	// Git reads the primary object's alternates before entering its recursive
	// depth counter: the first alternate is depth 0 and the sixth is depth 5.
	if !validation.validate(objectsDir, -1) {
		return nil, false
	}
	return validation.objectDirs, true
}

func (v *gitAlternatesValidation) validate(objectsDir string, depth int) bool {
	opened, _, err := v.resolver.open(filepath.Join(objectsDir, "info", "alternates"))
	if err != nil {
		return isMissingPathError(err)
	}
	defer opened.Close()
	info, err := opened.Stat()
	if err != nil {
		return false
	}
	regular, err := openedFileIsRegular(opened, info)
	if err != nil {
		return false
	}
	if !regular {
		// A directory makes Git's fopen fail locally. FIFOs/devices can block or
		// yield attacker-controlled bytes and must be refused before Git opens them.
		return info.IsDir()
	}
	if info.Size() < 0 || info.Size() > v.remainingBytes {
		return false
	}
	content, whole, ok := readGitPointerWindowFromOpened(opened, int(info.Size()), info.Size())
	if !ok || !whole {
		return false
	}
	v.remainingBytes -= info.Size()
	entries, ok := parseGitAlternatePaths(content, v.remainingPaths)
	if !ok {
		return false
	}
	v.remainingPaths -= len(entries)
	for _, entry := range entries {
		target := filepath.FromSlash(entry)
		if absolute, isAbsolute := gitAbsolutePath(objectsDir, target); isAbsolute {
			target = absolute
		} else {
			target = gitJoinRelative(objectsDir, target)
		}
		alternate, resolved, openErr := v.resolver.open(target)
		if openErr != nil {
			if isMissingPathError(openErr) {
				continue
			}
			return false
		}
		alternateInfo, statErr := alternate.Stat()
		_ = alternate.Close()
		if statErr != nil {
			return false
		}
		if !alternateInfo.IsDir() {
			continue
		}
		// Git resolves every path in the terminal store's alternates file, but
		// refuses to add those targets as object stores once the recursion depth
		// is exhausted. Mirror that split: resolution still closes UNC/mount
		// escapes, while retention, sweeping, and recursion stop here.
		if depth >= maxGitAlternateDepth {
			continue
		}
		resolvedKey, ok := v.objectDirectoryKey(resolved)
		if !ok {
			return false
		}
		if _, duplicate := v.seen[resolvedKey]; duplicate {
			continue
		}
		if !v.admitObjectDirectory(resolved) {
			return false
		}
		if !v.validate(resolved, depth+1) {
			return false
		}
	}
	return true
}

func (v *gitAlternatesValidation) admitObjectDirectory(directory string) bool {
	relative, ok := v.objectDirectoryKey(directory)
	if !ok {
		return false
	}
	pathBytes := len(relative) + 1
	if pathBytes > maxGitMetadataTreePathBytes-v.resolvedPathBytes {
		return false
	}
	v.resolvedPathBytes += pathBytes
	v.seen[relative] = struct{}{}
	v.objectDirs = append(v.objectDirs, relative)
	return true
}

func (v *gitAlternatesValidation) objectDirectoryKey(directory string) (string, bool) {
	if !filepath.IsAbs(directory) {
		directory = filepath.Join(v.resolver.baseResolved, directory)
	}
	relative, err := filepath.Rel(v.resolver.baseResolved, directory)
	if err != nil || filepath.IsAbs(relative) {
		return "", false
	}
	return filepath.Clean(relative), true
}

// parseGitAlternatePaths implements Git's newline-separated parse_alternates
// input, including C-style quoted paths. A raw NUL terminates Git's C string;
// a decoded NUL terminates the pathname handed to realpath. Broken quoting
// falls back to a literal entry. Trailing bytes after a successful closing
// quote consume Git's single separator byte before the remainder is parsed as
// another entry.
func parseGitAlternatePaths(content []byte, maxPaths int) ([]string, bool) {
	if nul := bytes.IndexByte(content, 0); nul >= 0 {
		content = content[:nul]
	}
	input := string(content)
	paths := make([]string, 0)
	for len(input) > 0 {
		if input[0] == '#' {
			if newline := strings.IndexByte(input, '\n'); newline >= 0 {
				input = input[newline+1:]
				continue
			}
			break
		}
		entry := ""
		if input[0] == '"' {
			if decoded, end, ok := unquoteGitCStyle(input); ok {
				entry = decoded
				if end < len(input) {
					// Git advances past exactly one separator byte, even when it is
					// not a newline, then parses the remainder as another entry.
					end++
				}
				input = input[end:]
			} else {
				entry, input = cutGitAlternateLine(input)
			}
		} else {
			entry, input = cutGitAlternateLine(input)
		}
		if nul := strings.IndexByte(entry, 0); nul >= 0 {
			entry = entry[:nul]
		}
		if len(entry) > maxGitPointerBytes {
			return nil, false
		}
		if entry != "" {
			if len(paths) >= maxPaths {
				return nil, false
			}
			paths = append(paths, entry)
		}
	}
	return paths, true
}

func cutGitAlternateLine(input string) (line, rest string) {
	if newline := strings.IndexByte(input, '\n'); newline >= 0 {
		return input[:newline], input[newline+1:]
	}
	return input, ""
}

func unquoteGitCStyle(input string) (string, int, bool) {
	result := make([]byte, 0, len(input))
	for index := 1; index < len(input); index++ {
		switch input[index] {
		case '"':
			return string(result), index + 1, true
		case '\\':
			index++
			if index >= len(input) {
				return "", 0, false
			}
			character := input[index]
			switch character {
			case 'a':
				character = '\a'
			case 'b':
				character = '\b'
			case 'f':
				character = '\f'
			case 'n':
				character = '\n'
			case 'r':
				character = '\r'
			case 't':
				character = '\t'
			case 'v':
				character = '\v'
			case '\\', '"':
			case '0', '1', '2', '3':
				if index+2 >= len(input) || input[index+1] < '0' || input[index+1] > '7' || input[index+2] < '0' || input[index+2] > '7' {
					return "", 0, false
				}
				value := int(character-'0')<<6 | int(input[index+1]-'0')<<3 | int(input[index+2]-'0')
				character = byte(value)
				index += 2
			default:
				return "", 0, false
			}
			result = append(result, character)
		default:
			result = append(result, input[index])
		}
	}
	return "", 0, false
}

// EnsureGitMetadataSafeForSubprocess rejects a repository whose discovery or
// structural metadata paths can leave the repository's local filesystem before
// Git has a chance to interpret them. Callers that do any Git work before
// provider construction must invoke this first; provider construction invokes
// it too.
func EnsureGitMetadataSafeForSubprocess(repo string) error {
	if gitMetadataSafeForSubprocess(repo) {
		return nil
	}
	return gitMetadataRefusalError(repo)
}

// RepoRootRedirectsOffVolume reports whether the same-volume resolver behind
// EnsureGitMetadataSafeForSubprocess refuses repo itself because one of its
// components redirects off its volume (on Windows a junction or symlink to a
// UNC share, say). The resolver walks repo one component at a time and refuses
// such a redirect before following it, so a caller can ask this before any
// stat of repo would follow the redirect. A redirect it cannot inspect (on
// Windows, a symlink loop) is refused the same way, failing closed. Every
// other failure, a missing path among them, reports false.
func RepoRootRedirectsOffVolume(repo string) bool {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return false
	}
	resolver, err := newSameVolumePathResolver(repoAbs)
	if err != nil {
		return gitCeilingPathResolution(err) == GitCeilingPathUnsafe
	}
	defer resolver.Close()
	opened, _, err := resolver.open(repoAbs)
	if err != nil {
		return gitCeilingPathResolution(err) == GitCeilingPathUnsafe
	}
	_ = opened.Close()
	return false
}

// gitMetadataRefusalError names the condition that made a repository unsafe.
//
// The refusal itself is a safety decision, but "unsafe or unreadable repository
// metadata" tells the reader nothing about which of a dozen conditions tripped,
// and every one of them has a different answer. Diagnosing one by hand means
// walking the same checks the predicate walks. So re-derive the common causes
// here and say which applied.
//
// This is diagnosis only: it never widens what is accepted. When no specific
// cause is recognised the message degrades to the original wording, so an
// unrecognised condition still refuses.
func gitMetadataRefusalError(repo string) error {
	base := fmt.Errorf("refuse Git subprocesses for unsafe or unreadable repository metadata under %q", repo)
	reason := describeGitMetadataRefusal(repo)
	if reason == "" {
		return base
	}
	return fmt.Errorf("%w: %s", base, reason)
}

// describeGitMetadataRefusal returns a human-readable cause, or "" when none of
// the recognised conditions explains the refusal.
//
// It reads the config the same way the predicate does -- through a resolver,
// never a direct open -- so it applies the same path, mount and special-file
// policy rather than a looser one of its own.
//
// It is nonetheless a second observation, taken after the predicate has already
// refused. Nothing pins the two reads to one inode, so a config replaced in
// between yields a cause that is true of the file now and may not be the cause
// that fired. Pinning them would mean carrying evidence out of the predicate
// itself, which is a safety boundary this diagnosis is not worth restructuring;
// the cost of the race is a misattributed sentence in an error, never a
// different accept/reject decision. Read the cause as "this is what the config
// says", not as a receipt from the refusal.
//
// It is deliberately narrower than the predicate. The predicate also supports
// Git discovery in ancestor directories, bare repositories, and `.git` gitfiles;
// this only speaks when `<repo>/.git` is a directory it can open, which is the
// one case where it knows it is describing the same metadata. Everywhere else it
// returns "" and the caller keeps the original wording, because a confident
// wrong cause is worse than no cause at all.
func describeGitMetadataRefusal(repo string) string {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return ""
	}
	resolver, err := newSameVolumePathResolver(repoAbs)
	if err != nil {
		return ""
	}
	defer resolver.Close()

	gitDir, ok := diagnosableGitDirectory(resolver, repoAbs)
	if !ok {
		return ""
	}
	common, state := gitCommonDirStateWithResolver(resolver, gitDir, nil)
	if state != gitCommonDirResolved {
		return "its Git common directory could not be resolved inside this repository's filesystem"
	}
	configPath := filepath.Join(common, "config")
	opened, resolvedConfig, openErr := resolver.open(configPath)
	if openErr != nil {
		return ""
	}
	defer func() { _ = opened.Close() }()
	info, statErr := opened.Stat()
	if statErr != nil {
		return ""
	}
	// Read the include exactly as the predicate does, so an admitted include
	// never shows up as the cause and a refused one is still named.
	config, configOK := gitLocalConfigPreflightFromOpenedWithInclude(opened, info,
		gitLocalIncludeReaderBeside(resolver, configPath, resolvedConfig))
	if !configOK {
		return "its Git config could not be parsed under Git's own config grammar, so it is refused rather than guessed at"
	}
	// A partial clone is a cause only when the predicate would refuse it, i.e.
	// when the Git that runs here is not proven to honour GIT_NO_LAZY_FETCH.
	// Otherwise the predicate admits it, and blaming it would hide the real
	// cause. Ask once and use that answer for both the decision and the text;
	// gitutil.LazyFetchGuard caches every outcome, so it is also the answer the
	// predicate used.
	guard := gitutil.LazyFetchGuardStatus{}
	if config.declaresPartialClone() {
		guard = gitLazyFetchGuard(repoAbs)
	}
	partialCloneRefused := config.declaresPartialClone() && !guard.Effective
	switch {
	case partialCloneRefused && config.hasPromisorRemote:
		return partialCloneRefusalReason("declares a promisor remote (a partial clone)", guard)
	case partialCloneRefused && config.hasPartialCloneExtension:
		return partialCloneRefusalReason("enables the partial-clone extension", guard)
	case config.hasInclude:
		return "its Git config uses include or includeIf in a form this check cannot follow (only one [include] path naming a regular file beside the config is read), so the effective configuration is not knowable"
	case !config.worktreePathsSafe(resolver, gitDir):
		// The key merely being present is not the refusal; the predicate refuses
		// only when the path it names leaves the repository's filesystem, so ask
		// the same question rather than reporting a valid core.worktree as bad.
		return "its Git config sets core.worktree to a path that leaves this repository's filesystem"
	}
	return ""
}

// partialCloneRefusalReason explains a partial-clone refusal. It states only
// what holds for every caller -- Git subprocesses are refused -- and leaves any
// fallback to the caller, because `index --head` has none while query paths
// fall back to a filesystem walk and report that in their own warning.
//
// It claims only what is known: that lazy fetching cannot be proven disabled
// for this Git. It does not say the Git is old (2.45.0 is newer than the 2.44.1
// backport) or, for an unknown version, anything about the version at all.
func partialCloneRefusalReason(declaration string, guard gitutil.LazyFetchGuardStatus) string {
	gitVersion := "the Git on PATH, whose version could not be determined"
	if guard.Version != "" {
		gitVersion = "the Git on PATH (" + guard.Version + ")"
	}
	return "its Git config " + declaration + ", and lazy fetching cannot be proven disabled for " + gitVersion +
		", so a Git command here could contact the promisor remote to fetch a missing object; " +
		"Git subprocesses are refused for this repository. GIT_NO_LAZY_FETCH stops every lazy fetch in " +
		gitutil.LazyFetchGuardRequirement
}

// diagnosableGitDirectory returns `<repo>/.git` when it is a directory this
// process can open, which is the only shape describeGitMetadataRefusal can
// attribute a cause to with certainty.
func diagnosableGitDirectory(resolver *sameVolumePathResolver, repoAbs string) (string, bool) {
	opened, resolved, err := resolver.open(filepath.Join(repoAbs, ".git"))
	if err != nil {
		return "", false
	}
	info, statErr := opened.Stat()
	_ = opened.Close()
	if statErr != nil || !info.IsDir() {
		return "", false
	}
	return resolved, true
}

type gitMetadataValidationContextKey struct{}

type gitMetadataValidationReceipt struct {
	repo string
	safe bool
}

// WithGitMetadataValidationForSetup validates one repository and returns a
// context that lets immediately adjacent setup helpers reuse that exact result.
// The receipt is repo-bound, operation-scoped, and carried only in memory; it is
// not a process cache and must not be retained beyond the current command setup.
func WithGitMetadataValidationForSetup(ctx context.Context, repo string) (context.Context, error) {
	validated, safe := newGitMetadataValidation(ctx, repo)
	if !safe {
		return validated, gitMetadataRefusalError(repo)
	}
	return validated, nil
}

func newGitMetadataValidation(ctx context.Context, repo string) (context.Context, bool) {
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return ctx, false
	}
	absRepo = filepath.Clean(absRepo)
	safe := gitMetadataSafeForSubprocess(absRepo)
	return context.WithValue(ctx, gitMetadataValidationContextKey{}, gitMetadataValidationReceipt{repo: absRepo, safe: safe}), safe
}

func gitMetadataSafeForSubprocessContext(ctx context.Context, repo string) bool {
	absRepo, err := filepath.Abs(repo)
	if err != nil {
		return false
	}
	absRepo = filepath.Clean(absRepo)
	if receipt, ok := ctx.Value(gitMetadataValidationContextKey{}).(gitMetadataValidationReceipt); ok && receipt.repo == absRepo {
		return receipt.safe
	}
	return gitMetadataSafeForSubprocess(absRepo)
}

// errGitWorktreePreflight marks a worktree shape that must be enumerated by the
// filesystem fallback instead of Git. In particular, `git ls-files --others`
// performs its own recursive directory walk and can inspect a nested `.git`
// marker before the provider's post-listing excluder ever sees that pathname.
// On Windows a repository-controlled gitfile can name a UNC share, and a
// junction or mount can redirect the recursive walk off the selected volume.
var errGitWorktreePreflight = errors.New("Git worktree preflight declined subprocess enumeration")

// errGitWorktreeFallbackUnsafe marks a preflight refusal whose cause (a mount,
// traversable redirect, unavailable safety guard, cancellation, or exhausted
// traversal bound) is unsafe for the ordinary os.Root filesystem fallback too.
// A nested .git marker or unreadable local subtree may use that fallback only
// after every other reachable directory is checked; this class must fail closed
// before either traversal begins.
var errGitWorktreeFallbackUnsafe = errors.New("filesystem worktree fallback cannot safely traverse the refused path")

// Check policy and resolver inputs during the existing held-root traversal.
// Git opens .gitignore itself during --exclude-standard, before any source
// reader can check the listing. A special entry requires the confined walk.
func walkInput(name string) (policy, manifest bool) {
	if strings.EqualFold(name, ".gitignore") || strings.EqualFold(name, graphIgnoreFileName) {
		return true, false
	}
	switch name {
	case "import-map.json", "importmap.json", "settings.gradle", "settings.gradle.kts",
		"build.gradle", "build.gradle.kts", "pubspec.yaml", "project.godot",
		"Directory.Build.props", "Directory.Build.targets", "artisan":
		return false, true
	}
	return false, slices.Contains(manifestImportFiles, name)
}

// gitWorktreePreflightBudget reuses the filesystem fallback's supported-tree
// ceilings. The preflight has to finish the entire traversal before Git starts;
// reaching any ceiling is therefore a decline, never a partial success. The
// aggregate directory-path byte ceiling also bounds the component-by-component
// rooted opens, but keep an explicit step count so that relationship is not an
// implicit invariant of sweepDirectoryRoot.Open.
type gitWorktreePreflightBudget struct {
	inputs *[]ProviderWarning
	worktreeWalkBudget
	traversalSteps int
	// The filesystem fallback can reuse sizes inspected during this
	// bounded traversal, including when a skipped mount requires the
	// stricter reader that can only stat a file after opening it.
	emptyFiles map[string]bool
}

func (b *gitWorktreePreflightBudget) admitTraversalStep(ctx context.Context) bool {
	if ctx != nil && ctx.Err() != nil {
		return false
	}
	if b.traversalSteps >= maxWorktreeWalkDirectoryBytes {
		return false
	}
	b.traversalSteps++
	return true
}

// gitWorktreeSafeBeforeListing performs a complete, bounded directory-only
// traversal through held-root opens. It does not resolve or read `.git`
// markers: the selected root's own marker is the sole exemption, while any
// case spelling at a nested location declines Git enumeration. Symlinks are not
// followed. Windows reparses are declined because Git for Windows can traverse
// directory junctions even though the Go lstat view reports them as redirects.
//
// A directory that is itself a mount point is never opened. It is returned in
// mounts, repo-relative with forward slashes, and declines Git enumeration the
// way a nested marker does: Git's recursive walk would cross into it, and this
// traversal cannot vouch for what it would find there. The filesystem fallback
// may still run, but only by pruning every returned mount point unread.
func gitWorktreeSafeBeforeListing(ctx context.Context, repo string) ([]string, error) {
	return preflightWorktree(ctx, repo, nil)
}

func preflightWorktree(ctx context.Context, repo string, empty map[string]bool) ([]string, error) {
	return preflightWorktreeInputs(ctx, repo, empty, nil)
}

func preflightWorktreeInputs(ctx context.Context, repo string, empty map[string]bool, inputs *[]ProviderWarning) ([]string, error) {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return nil, fmt.Errorf("%w: %w: resolve selected root: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, err)
	}
	anchor, resolvedRepo, err := newPathTraversalAnchor(repoAbs, repoAbs)
	if err != nil {
		return nil, fmt.Errorf("%w: %w: anchor selected root: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, err)
	}
	root, err := newSweepDirectoryRoot(resolvedRepo)
	if err != nil {
		return nil, fmt.Errorf("%w: %w: hold selected root: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, err)
	}
	defer root.Close()

	budget := gitWorktreePreflightBudget{emptyFiles: empty, inputs: inputs}
	if !budget.admitDirectory("") {
		return nil, fmt.Errorf("%w: %w: selected root exceeds the directory ceiling", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe)
	}
	mounts, err := gitWorktreeSafeBeforeListingFromDirectories(ctx, root, anchor, &budget, []string{""})
	if inputs != nil {
		sort.Slice(*inputs, func(i, j int) bool { return (*inputs)[i].FilePath < (*inputs)[j].FilePath })
	}
	return mounts, err
}

// EnsureWorktreeSafeForFilesystemTraversal verifies that a subsequent bounded,
// no-follow filesystem walk cannot enter a known mount or traversable redirect,
// provided that walk prunes every returned mount point before it reads
// anything at or below it. Nested .git markers and unreadable local subtrees
// are safe for such a walk: the preflight checks every other reachable
// directory first, and the caller's walker must preserve its ordinary skip
// behavior for those local paths.
func EnsureWorktreeSafeForFilesystemTraversal(ctx context.Context, repo string) ([]string, error) {
	return worktreeWalkPreflight(ctx, repo, nil)
}

func worktreeWalkPreflight(ctx context.Context, repo string, empty map[string]bool) ([]string, error) {
	mounts, err := preflightWorktree(ctx, repo, empty)
	if errors.Is(err, errGitWorktreeFallbackUnsafe) {
		return nil, err
	}
	return mounts, nil
}

func worktreePreflightCanSkipLocalFailure(err error) bool {
	return errors.Is(err, fs.ErrPermission) || os.IsPermission(err) || errors.Is(err, fs.ErrNotExist)
}

// gitWorktreeSafeBeforeListingFromDirectories is split from the setup above so
// mount-boundary tests can seed a known mounted directory and exercise the
// exact rooted-open path used by production without walking an unrelated host
// filesystem first.
func gitWorktreeSafeBeforeListingFromDirectories(
	ctx context.Context,
	root *sweepDirectoryRoot,
	anchor pathTraversalAnchor,
	budget *gitWorktreePreflightBudget,
	queue []string,
) ([]string, error) {
	var mounts []string
	var fallbackReason error
	for cursor := 0; cursor < len(queue); cursor++ {
		if err := ctx.Err(); err != nil {
			return nil, fmt.Errorf("%w: %w: traversal cancelled: %w", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, err)
		}
		dir := queue[cursor]
		opened, err := root.Open(anchor, dir, func() bool {
			return budget.admitTraversalStep(ctx)
		})
		if err != nil {
			if errors.Is(err, errGitDirSweepHalted) && ctx.Err() != nil {
				return nil, fmt.Errorf("%w: %w: traversal cancelled: %w", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, ctx.Err())
			}
			if dir != "" && errors.Is(err, errWorktreeMountPoint) {
				mounts, fallbackReason = skipWorktreeMountPoint(mounts, fallbackReason, dir)
				continue
			}
			if errors.Is(err, errSymlinkChainOffVolume) ||
				errors.Is(err, errGitDirSweepHalted) ||
				!worktreePreflightCanSkipLocalFailure(err) {
				return nil, fmt.Errorf("%w: %w: open directory %q: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, filepath.ToSlash(dir), err)
			}
			if fallbackReason == nil {
				fallbackReason = fmt.Errorf("%w: open directory %q: %v", errGitWorktreePreflight, filepath.ToSlash(dir), err)
			}
			// The fallback already warns and skips an unreadable local subtree.
			// Keep checking every other reachable directory so that condition
			// cannot mask a later mount or redirect.
			continue
		}
		for {
			entries, readErr := opened.ReadDir(256)
			for _, entry := range entries {
				name := entry.Name()
				child := name
				if dir != "" {
					child = filepath.ToSlash(dir) + "/" + name
				}
				if !budget.admitRawEntry(child) {
					_ = opened.Close()
					return nil, fmt.Errorf(
						"%w: %w: more than %d entries or %d aggregate path bytes",
						errGitWorktreePreflight, errGitWorktreeFallbackUnsafe,
						maxWorktreeWalkRawEntries,
						maxWorktreeWalkRawBytes,
					)
				}
				if strings.EqualFold(name, ".git") {
					if dir == "" {
						// The explicitly selected repository root owns this one
						// marker. Do not stat, read, resolve, or descend into it.
						continue
					}
					if fallbackReason == nil {
						fallbackReason = fmt.Errorf("%w: nested .git marker at %q", errGitWorktreePreflight, child)
					}
					// Keep traversing every other directory. The filesystem fallback
					// is safe only after this pass has proved that a later sibling is
					// not a mount or traversable redirect.
					continue
				}
				entryType := entry.Type()
				if policy, manifest := walkInput(name); policy || manifest {
					special := entryType != 0
					if !special {
						info, err := entry.Info()
						special = err != nil || !info.Mode().IsRegular()
					}
					if special {
						if budget.inputs != nil {
							*budget.inputs = append(*budget.inputs, skippedInput(child, manifest))
						}
						// Git skips a POSIX link at this name. A pipe can block
						// even an ignored-path listing before we see the first path.
						if strings.EqualFold(name, ".gitignore") && entryType&fs.ModeSymlink == 0 && fallbackReason == nil {
							fallbackReason = fmt.Errorf("%w: cannot use Git excludes at %q", errGitWorktreePreflight, child)
						}
					}
				}
				if entryType&fs.ModeSymlink != 0 {
					if runtime.GOOS == "windows" {
						if fallbackReason == nil {
							fallbackReason = fmt.Errorf("%w: symlink reparse point at %q", errGitWorktreePreflight, child)
						}
					}
					// Git treats POSIX symlinks as leaf entries. Matching that
					// no-follow behavior in the filesystem fallback preserves
					// ordinary source symlinks on every platform. Windows junctions
					// are ModeIrregular and fail closed under current semantics; the
					// legacy ModeSymlink view is safely skipped by the same fallback.
					continue
				}
				if runtime.GOOS == "windows" && entryType&fs.ModeIrregular != 0 {
					_ = opened.Close()
					return nil, fmt.Errorf("%w: %w: reparse point at %q", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, child)
				}
				if entryType.IsDir() {
					if !budget.admitDirectory(child) {
						_ = opened.Close()
						return nil, fmt.Errorf(
							"%w: %w: more than %d directories or %d aggregate directory-path bytes",
							errGitWorktreePreflight, errGitWorktreeFallbackUnsafe,
							maxWorktreeWalkDirectories,
							maxWorktreeWalkDirectoryBytes,
						)
					}
					queue = append(queue, child)
					continue
				}
				if entryType != 0 {
					continue
				}
				// A zero type is either a regular file or a filesystem whose
				// directory enumeration could not classify the entry. Only that
				// ambiguity needs an Info call; known directories are enqueued
				// above so sweepDirectoryRoot.Open performs the mount check before
				// any child-path lookup.
				info, infoErr := entry.Info()
				if infoErr != nil {
					if !worktreePreflightCanSkipLocalFailure(infoErr) {
						_ = opened.Close()
						return nil, fmt.Errorf("%w: %w: inspect ambiguous directory entry %q: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, child, infoErr)
					}
					if fallbackReason == nil {
						fallbackReason = fmt.Errorf("%w: inspect ambiguous directory entry %q: %v", errGitWorktreePreflight, child, infoErr)
					}
					continue
				}
				if pathMayRedirect(info) {
					if runtime.GOOS == "windows" {
						_ = opened.Close()
						return nil, fmt.Errorf("%w: %w: reparse point at %q", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, child)
					}
					continue
				}
				if budget.emptyFiles != nil && info.Mode().IsRegular() && info.Size() == 0 {
					budget.emptyFiles[child] = true
				}
				if !info.IsDir() {
					continue
				}
				if !budget.admitDirectory(child) {
					_ = opened.Close()
					return nil, fmt.Errorf(
						"%w: %w: more than %d directories or %d aggregate directory-path bytes",
						errGitWorktreePreflight, errGitWorktreeFallbackUnsafe,
						maxWorktreeWalkDirectories,
						maxWorktreeWalkDirectoryBytes,
					)
				}
				queue = append(queue, child)
			}
			if readErr == nil {
				continue
			}
			if !errors.Is(readErr, io.EOF) {
				if !worktreePreflightCanSkipLocalFailure(readErr) {
					_ = opened.Close()
					return nil, fmt.Errorf("%w: %w: read directory %q: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, filepath.ToSlash(dir), readErr)
				}
				if fallbackReason == nil {
					fallbackReason = fmt.Errorf("%w: read directory %q: %v", errGitWorktreePreflight, filepath.ToSlash(dir), readErr)
				}
			}
			break
		}
		if err := opened.Close(); err != nil {
			return nil, fmt.Errorf("%w: %w: close directory %q: %v", errGitWorktreePreflight, errGitWorktreeFallbackUnsafe, filepath.ToSlash(dir), err)
		}
	}
	sort.Strings(mounts)
	return mounts, fallbackReason
}

// skipWorktreeMountPoint records dir, which the mount table names itself and
// nothing between it and the held root, and which Open looked up nothing
// inside. Git would walk straight into it, so Git enumeration is declined, but
// the mount is a boundary the fallback can prune unread rather than a reason
// to refuse the whole worktree. Every other off-volume refusal still fails
// closed.
func skipWorktreeMountPoint(mounts []string, fallbackReason error, dir string) ([]string, error) {
	rel := filepath.ToSlash(dir)
	if fallbackReason == nil {
		fallbackReason = fmt.Errorf("%w: mount point at %q", errGitWorktreePreflight, rel)
	}
	return append(mounts, rel), fallbackReason
}

func worktreeGitFallbackWarning(cause error) ProviderWarning {
	detail := "Git worktree enumeration was unavailable"
	if cause != nil {
		detail += ": " + cause.Error()
	}
	return ProviderWarning{
		Code:     "W_GIT_WORKTREE_FALLBACK",
		Severity: "warning",
		EffectOnCompleteness: "the filesystem fallback retains ambiguous vendored directories conservatively, but cannot reproduce every Git " +
			"index and exclude decision; excluded files can therefore be present in the snapshot",
		Detail: detail,
	}
}

func walkWorktreeFilesAfterGitFailure(
	ctx context.Context,
	repo string,
	ignores ignoreMatcher,
	dirTracked func(string) bool,
	ledger *repoIgnoreLedger,
	hasGitIndex bool,
	empty map[string]bool,
	cause error,
) ([]string, []ProviderWarning, []string, error) {
	paths, warnings, mounts, err := walkWorktreeFilesWithGitScope(ctx, repo, ignores, dirTracked, ledger, nestedRepoPruning{enabled: hasGitIndex}, empty)
	if err != nil {
		return nil, nil, nil, err
	}
	warnings = append(warnings, worktreeGitFallbackWarning(cause))
	return paths, warnings, mounts, nil
}

func isVendoredScanFile(rel, name string) bool {
	switch name {
	case "package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml",
		"bun.lock", "bun.lockb", "poetry.lock", "Pipfile.lock", "composer.lock",
		"Gemfile.lock", "Cargo.lock":
		return true
	}
	return strings.HasSuffix(rel, ".map")
}

func repositoryHasGitMetadata(repo string) bool {
	_, _, possible := discoverGitCheckout(repo)
	return possible
}

// discoverGitCheckout returns the nearest physical checkout and the selected
// directory relative to it. On uncertain discovery, report possible metadata
// for the fallback walk but never guess a parent for private policy.
func discoverGitCheckout(repo string) (root, prefix string, possible bool) {
	repoAbs, err := filepath.Abs(repo)
	if err != nil {
		return "", "", true
	}
	spellingResolver, resolution := NewGitCeilingPathResolver(repoAbs)
	if resolution != GitCeilingPathResolved {
		return "", "", true
	}
	resolvedRepo, resolution := spellingResolver.Canonicalize(repoAbs)
	if resolution != GitCeilingPathResolved {
		_ = spellingResolver.Close()
		return "", "", true
	}
	resolver := spellingResolver
	if _, sameNamespace := spellingResolver.resolver.anchor.components(resolvedRepo); !sameNamespace {
		// A SUBST path can canonicalize to a different Windows volume spelling.
		// Re-anchor only for that namespace change; ordinary symlinks and junctions
		// keep the first held root so the physical spelling is never reopened after
		// a race window.
		physicalResolver, physicalResolution := NewGitCeilingPathResolver(resolvedRepo)
		if physicalResolution != GitCeilingPathResolved {
			_ = spellingResolver.Close()
			return "", "", true
		}
		if err := spellingResolver.Close(); err != nil {
			_ = physicalResolver.Close()
			return "", "", true
		}
		resolver = physicalResolver
	}
	defer resolver.Close()
	entriesSeen, bytesSeen := 0, 0
	discoveryRoot := filepath.Clean(resolver.resolver.anchor.root)
	for directory := filepath.Clean(resolvedRepo); ; directory = filepath.Dir(directory) {
		hasGitEntry, resolution := resolver.hasGitEntryWithBudget(directory, &entriesSeen, &bytesSeen)
		if resolution != GitCeilingPathResolved {
			// Resolution, permission, and other probe failures are metadata
			// uncertainty, not evidence that this is safely a non-Git directory.
			return "", "", true
		}
		if hasGitEntry {
			rel, err := filepath.Rel(directory, resolvedRepo)
			if err != nil {
				return "", "", true
			}
			if rel == "." {
				rel = ""
			}
			return directory, filepath.ToSlash(rel), true
		}
		atDiscoveryRoot := directory == discoveryRoot
		if runtime.GOOS == "windows" {
			atDiscoveryRoot = strings.EqualFold(directory, discoveryRoot)
		}
		if atDiscoveryRoot {
			// Git's default discovery stops at the filesystem/volume boundary. The
			// subprocess environment removes GIT_DISCOVERY_ACROSS_FILESYSTEM, so a
			// marker above this guarded anchor cannot make the selection a worktree.
			return "", "", false
		}
		parent := filepath.Dir(directory)
		if parent == directory {
			return "", "", false
		}
	}
}

// worktreeSourceFiles lists the working tree's source files.
//
// Git's own view of the working tree — tracked files plus untracked files no
// exclude rule covers — is the listing, because Git applies nested .gitignore
// files, .git/info/exclude, and per-worktree excludes with its index semantics.
// Configuration-derived core.excludesFile is intentionally disabled at the
// subprocess boundary. A reader that parses only the repository-root .gitignore
// misses the safe nested sources, which is how a vendored dependency tree
// excluded by `backend/.gitignore` (a virtual environment, a checked-out package
// cache) ended up listed, parsed, and read into memory while `--head` on the same
// repository listed only the tracked source.
//
// The filesystem walk remains the fallback for a directory Git cannot enumerate
// (not a repository at all, or no usable git binary), and it now applies nested
// .gitignore files itself.
type worktreeFilesLister func(context.Context, string) ([]string, error)

func worktreeSourceFiles(ctx context.Context, repo string, ignores ignoreMatcher, hasIncludeFiles bool, ledger *repoIgnoreLedger) ([]string, []ProviderWarning, error) {
	paths, warnings, _, err := worktreeSourceListing(ctx, repo, &ignores, hasIncludeFiles, ledger, nil)
	return paths, warnings, err
}

type worktreeListingInfo struct {
	workspace workspaceCheckoutPolicies
	empty     map[string]bool
	gitlinks  []string
	skipped   []SkippedPath
}

// worktreeSourceListing is worktreeSourceFiles plus the mount points the listing
// skipped, repo-relative with forward slashes. A source that reads the working
// tree must refuse every path at or below one of them, because the listing's
// guarantee that nothing beneath a mount point is read depends on it.
func worktreeSourceListing(ctx context.Context, repo string, ignores *ignoreMatcher, hasIncludeFiles bool, ledger *repoIgnoreLedger, info *worktreeListingInfo) (paths []string, warnings []ProviderWarning, mounts []string, err error) {
	return worktreeSourceListingWithLister(ctx, repo, ignores, hasIncludeFiles, ledger, info, gitutil.ListWorktreeFiles)
}

func worktreeSourceFilesWithLister(
	ctx context.Context,
	repo string,
	ignores ignoreMatcher,
	hasIncludeFiles bool,
	ledger *repoIgnoreLedger,
	listWorktreeFiles worktreeFilesLister,
) ([]string, []ProviderWarning, error) {
	paths, warnings, _, err := worktreeSourceListingWithLister(ctx, repo, &ignores, hasIncludeFiles, ledger, nil, listWorktreeFiles)
	return paths, warnings, err
}

func worktreeSourceListingWithLister(
	ctx context.Context,
	repo string,
	effective *ignoreMatcher,
	hasIncludeFiles bool,
	ledger *repoIgnoreLedger,
	info *worktreeListingInfo,
	listWorktreeFiles worktreeFilesLister,
) ([]string, []ProviderWarning, []string, error) {
	var empty map[string]bool
	if info != nil {
		empty = info.empty
	}
	ignores := *effective
	var overlap func(string) string
	if view := checkouts(ctx); view != nil && view.repo == repo && len(view.named) != 0 {
		if view.tree == "" {
			// Only the explicitly named child commits supply nested source.
			// Keep ordinary files and apply the same guarded filesystem walk.
			if repositoryHasGitMetadata(repo) {
				return nil, nil, nil, errors.New("repository changed during checkout discovery")
			}
			dirTracked := func(string) bool { return false }
			prune := nestedRepoPruning{enabled: true}
			if info != nil {
				info.workspace = make(workspaceCheckoutPolicies, len(view.roots))
				for _, c := range view.roots {
					info.workspace[c.Path] = nil
				}
				prune.workspace = info.workspace
				prune.report = func(path string) {
					info.skipped = append(info.skipped, SkippedPath{Path: path, Reason: SkipNestedRepository, Detail: "nested repository not selected"})
				}
			}
			return walkWorktreeFilesWithGitScope(ctx, repo, ignores, dirTracked, ledger, prune, empty)
		}
		overlap = view.overlappingName
	}
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		err := gitMetadataRefusalError(repo)
		if overlap != nil {
			return nil, nil, nil, err
		}
		// No Git process is started. The fallback treats every ambiguous vendored
		// directory as potentially tracked so unsafe metadata cannot cause source
		// omissions, and the warning reports the Git-only policy that is unavailable.
		dirTracked := func(string) bool { return true }
		return walkWorktreeFilesAfterGitFailure(ctx, repo, ignores, dirTracked, ledger, false, empty, err)
	}
	trackedDirs, indexNonRegular, trackedErr := readWorktreeIndex(ctx, repo, info, overlap)
	if trackedErr != nil {
		// Without the index we cannot prove a named root is untracked.
		if overlap != nil || errors.Is(trackedErr, gitutil.ErrWorktreeListingTruncated) || errors.Is(trackedErr, errTrackedDirectoryBound) {
			return nil, nil, nil, fmt.Errorf("list Git index paths: %w", trackedErr)
		}
		if repositoryHasGitMetadata(repo) {
			// If Git can still list tracked paths, their modes are required:
			// a materialized symlink must never be admitted as ordinary source.
			if _, pathErr := gitutil.ListIndexFiles(ctx, repo); pathErr == nil {
				return nil, nil, nil, fmt.Errorf("list Git index modes: %w", trackedErr)
			}
			dirTracked := func(string) bool { return true }
			return walkWorktreeFilesAfterGitFailure(ctx, repo, ignores, dirTracked, ledger, false, empty, trackedErr)
		}
		dirTracked := func(string) bool { return false }
		return walkWorktreeFilesWithGitScope(ctx, repo, ignores, dirTracked, ledger, nestedRepoPruning{}, empty)
	}
	dirTracked := func(rel string) bool {
		_, ok := trackedDirs[rel]
		return ok
	}
	// A mount point inside the worktree is always reported with a non-nil
	// decline, so Git never enumerates a tree that contains one; the fallback
	// below repeats the preflight and prunes the mount points it finds.
	var inputs []ProviderWarning
	_, preflightErr := preflightWorktreeInputs(ctx, repo, nil, &inputs)
	if preflightErr == nil {
		for _, w := range ignores.skipped {
			if w.FilePath == ".git/info/exclude" || path.Base(w.FilePath) == ".gitignore" {
				preflightErr = fmt.Errorf("%w: cannot use Git excludes at %q", errGitWorktreePreflight, w.FilePath)
				break
			}
		}
	}
	if err := preflightErr; err != nil {
		if errors.Is(err, errGitWorktreeFallbackUnsafe) {
			return nil, nil, nil, err
		}
		return walkWorktreeFilesAfterGitFailure(ctx, repo, ignores, dirTracked, ledger, true, empty, err)
	}
	listed, err := listWorktreeFiles(ctx, repo)
	if err != nil {
		// The fallback accounts for its own exclusions: this listing mode narrows
		// the corpus the same way, so a disclosure that stopped at the Git-backed
		// path would leave the identical blind spot behind wherever Git cannot
		// enumerate the tree.
		if errors.Is(err, gitutil.ErrWorktreeListingTruncated) {
			return nil, nil, nil, fmt.Errorf("list Git worktree paths: %w", err)
		}
		if repositoryHasGitMetadata(repo) {
			return walkWorktreeFilesAfterGitFailure(ctx, repo, ignores, dirTracked, ledger, true, empty, err)
		}
		return walkWorktreeFilesWithGitScope(ctx, repo, ignores, dirTracked, ledger, nestedRepoPruning{}, empty)
	}
	// Git listed the tree, so it has already applied the checkout's own
	// .git/info/exclude to the only content that list governs — untracked files.
	// Anything those rules could still match here is TRACKED, which Git never
	// hides for them, and dropping it would take source out of the corpus with no
	// disclosure, because the list belongs to the local operator rather than to
	// the repository.
	//
	// That stripped copy is for the FINAL ignore verdict below only. The
	// vendored-directory heuristic answers a different question — is a path
	// Git already decided to list one the operator or project means to keep —
	// and a local `!vendor/mypkg/` in .git/info/exclude is exactly the kind of
	// rule Git itself used to decide to list that path as untracked in the
	// first place. Stripping it before it reaches ReincludesDescendant made
	// vendoredScanPath drop a path Git had just re-included, so vendorRules
	// below is built from the FULL matcher, local excludes included.
	finalIgnores := ignores.withoutLocalExcludes()
	// reopened holds the paths Git ignored and an explicit include file brought
	// back. They alone are judged by the full merged rules, .gitignore included,
	// so an include file that reopens a directory still yields to a .gitignore
	// rule naming one file inside it.
	var reopened map[string]struct{}
	if hasIncludeFiles {
		// An explicit include file's negations are allowed to reach into ignored
		// content; nothing else is, so the ignored listing is only ever requested
		// when such a file was supplied.
		ignored, ignoredErr := gitutil.ListIgnoredWorktreeFiles(ctx, repo)
		if ignoredErr != nil {
			return nil, nil, nil, fmt.Errorf("list ignored Git worktree paths for explicit includes: %w", ignoredErr)
		}
		reopened = make(map[string]struct{})
		for _, rel := range ignored {
			if finalIgnores.Reincluded(filepath.ToSlash(rel), false) {
				listed = append(listed, rel)
				reopened[filepath.ToSlash(rel)] = struct{}{}
			}
		}
	}
	// The vendored-directory heuristic consults the project's own re-inclusion
	// rules wherever they live, not only at the root, so a tree the project
	// deliberately keeps under a vendored-looking name is not dropped.
	// Sorted BEFORE the ignore decision, because the ledger counts each candidate's
	// position in the listing this repository would have had with none of its own
	// ignore rules — and the cap that position is tested against truncates the
	// SORTED listing (capSourceFiles, below, on the sorted `paths`).
	//
	// Arrival order is not sorted order here, twice over. `git ls-files --cached
	// --others` emits the untracked group before the index group (git 2.54.0), so a
	// tracked path that sorts first can arrive last; and an include file's
	// re-included paths are appended after everything git listed. Counting arrival
	// order therefore both suppressed the disclosure of a lexically-early excluded
	// path and disclosed a lexically-late one the cap alone had already discarded.
	sort.Strings(listed)
	// A .gitignore can itself be ignored while Git still applies its rules to
	// sibling paths. Enumerate the bounded ignored-ignore stream as policy
	// evidence instead of assuming every effective rule file appears in listed.
	nestedIgnores, err := gitutil.BoundedWorktreeNestedIgnorePaths(
		ctx, repo, maxNestedIgnoreFiles, includeEveryNestedIgnore,
	)
	if err != nil {
		return nil, nil, nil, fmt.Errorf("list worktree nested ignore files: %w", err)
	}
	vendorRules, err := worktreeVendorIgnoreRules(repo, ignores, nestedIgnores)
	if err != nil {
		return nil, nil, nil, err
	}
	finalIgnores.nested = vendorRules.byDir
	// Every other listed path is one Git itself lists: tracked, or untracked and
	// not ignored. Git has already applied .gitignore and info/exclude to those,
	// and it never hides a tracked file for them, so reapplying those rules could
	// only drop a tracked file the committed-tree listing keeps.
	listedIgnores := finalIgnores.withoutGitAppliedRules()
	// Keep the policy used to filter whole-tree grep hits in sync with the
	// listing. That grep reads the committed tree, whose paths are all tracked.
	// Do not re-read nested files after the initial enumeration.
	effective.rules = listedIgnores.rules
	effective.nested = vendorRules.byDir
	effective.skipped = vendorRules.base.skipped
	// Every `gitdir:` pointer this listing can reach is resolved before any
	// verdict is asked, so the answer cannot depend on listing order.
	// One lstat per listed path. Git lists index entries for files staged as
	// deleted and can list a symlink or a gitlink directory; the snapshot reads
	// only regular files, and the gitlink entries are exactly what the excluder
	// must examine for a `.git` pointer.
	// The index decides what a tracked entry IS, because lstat cannot. With
	// core.symlinks=false Git writes a mode-120000 entry to disk as an ordinary
	// file holding the link target, so lstat calls it regular and the worktree
	// listing would admit a symlink the committed listing excludes by mode --
	// the same divergence, reappearing from the other side. Classification
	// failures must be reported rather than silently admitting index symlinks.
	// The index alone cannot tell a materialized symlink from a replaced one.
	// Both leave mode 120000 in the index with an ordinary file on disk: the
	// first because core.symlinks=false writes the link target as file content,
	// the second because the user deleted the link and wrote a real file there.
	// Only the second holds different bytes than the index entry, and only the
	// second is source a worktree query is supposed to show -- vetoing both made
	// an uncommitted replacement invisible until it was staged, which is the one
	// thing a worktree listing promises not to do.
	indexReplaced, err := gitutil.IndexReplacedNonRegularPaths(ctx, repo, indexNonRegular)
	if err != nil {
		return nil, nil, nil, err
	}
	kinds := make([]listedPathKind, len(listed))
	var listedDirs []string
	for index, entry := range listed {
		info, statErr := os.Lstat(filepath.Join(repo, filepath.FromSlash(entry)))
		_, nonRegularInIndex := indexNonRegular[filepath.ToSlash(entry)]
		_, replacedInWorktree := indexReplaced[filepath.ToSlash(entry)]
		switch {
		case statErr != nil:
		case info.IsDir():
			kinds[index] = listedPathDir
			listedDirs = append(listedDirs, entry)
		case nonRegularInIndex && !replacedInWorktree:
			// Tracked as a symlink or gitlink and untouched since; not source,
			// whatever it looks like on this filesystem.
		case info.Mode()&fs.ModeSymlink == 0 && info.Mode().IsRegular():
			kinds[index] = listedPathRegular
			if empty != nil && info.Size() == 0 {
				empty[filepath.ToSlash(entry)] = true
			}
		}
	}
	gitDirs := newGitDirExcluder(ctx, repo)
	// The directories git lists nothing under come from git itself, so the sweep
	// for a suppressed `.git` pointer does not have to re-read the whole tree.
	// An IGNORED tree is in neither of git's `--exclude-standard` listings, so no
	// chain and no collapsed root reaches a `.git` pointer inside it — and that
	// pointer names a git directory somewhere ELSE, which git does list.
	// `.gitignore` is committed content in the repository being scanned, so
	// leaving those trees unswept let the scanned repository choose which
	// pointers this rule may read. Ask git for them by name.
	gitDirs.unlistedRoots, gitDirs.gitAnsweredRoots = gitSweepRootsFromGit(ctx, repo, gitDirs)
	gitDirs.observeListedPaths(listed, listedDirs)
	if err := gitDirs.listedObservationError(); err != nil {
		return nil, nil, nil, err
	}
	paths := make([]string, 0, len(listed))
	seen := make(map[string]struct{}, len(listed))
	for index, entry := range listed {
		rel := filepath.ToSlash(entry)
		if _, exists := seen[rel]; exists {
			continue
		}
		// Git lists a `--separate-git-dir` target inside the worktree as ordinary
		// untracked content, so its own listing carries the git directory here.
		if gitDirs.excluded(rel) {
			continue
		}
		if vendoredScanPath(rel, vendorRules, dirTracked) {
			continue
		}
		// Explicit ignore/include rules still arbitrate: an include file may have
		// pulled this path back in, and its own rules may then exclude part of
		// what it re-included. That verdict is taken BELOW, after the ledger has
		// counted the candidate: against listedIgnores for a path Git listed, and
		// against finalIgnores only for one an include file reopened. Dropping
		// the path here would hide from the disclosure the very exclusion it
		// exists to report, and would take the verdict from the matcher that
		// still carries the checkout's own .git/info/exclude.
		//
		// Git lists index entries for files staged as deleted and can list a
		// symlink; the snapshot reads neither. Eligibility is decided BEFORE the
		// ledger hears the path, because a disclosure may only name a file the
		// ignore rules are what removed — a path the snapshot would have discarded
		// anyway was never in the corpus to hide, and reporting it as hidden is a
		// claim about the repository that is not true.
		if kinds[index] != listedPathRegular {
			continue
		}
		ledger.noteListingCandidate()
		verdict := listedIgnores
		if _, ok := reopened[rel]; ok {
			verdict = finalIgnores
		}
		if verdict.Ignored(rel, false) {
			// Git's listing already applied the repository's exclude stack to
			// UNTRACKED content (`--exclude-standard`), so a path that reaches
			// this line and is dropped here is one Git would still show — a
			// tracked file, or one an include file reopened. Disclosing those and
			// nothing else is what keeps the report free of the ordinary
			// build-output noise every repository gitignores.
			verdict.noteRepoExclusion(ledger, rel, false)
			continue
		}
		seen[rel] = struct{}{}
		paths = append(paths, rel)
	}
	if err := gitDirs.listedObservationError(); err != nil {
		return nil, nil, nil, err
	}
	sort.Strings(paths)
	warnings := append(gitDirs.sweepWarnings(), gitDirs.sweepUnreadableDirWarning()...)
	// The safety sweep must visit even excluded directories. Only report
	// inputs under directories the listing could actually use.
	if len(inputs) == 0 {
		return paths, warnings, nil, nil
	}
	untracked := nestedIgnoreStack{base: ignores, gitBase: ignores.gitApplied()}
	inputVisible := func(file string) bool {
		dir := path.Dir(file)
		if dir == "." {
			return true
		}
		if gitDirs.excluded(dir) || vendoredScanPath(file, vendorRules, dirTracked) {
			return false
		}
		if dirTracked(dir) {
			return !listedIgnores.Ignored(dir, true)
		}
		// For untracked directories replay the walk's ancestor rules
		// from the files already read for this listing.
		untracked.levels = untracked.levels[:0]
		for i := range dir {
			if dir[i] == '/' {
				untracked.levels = append(untracked.levels, vendorRules.byDir[dir[:i]]...)
			}
		}
		return !untracked.Ignored(dir, true)
	}
	for _, w := range inputs {
		if inputVisible(w.FilePath) {
			warnings = append(warnings, w)
		}
	}
	return paths, warnings, nil, nil
}

func includeEveryNestedIgnore(string) bool { return true }

// eligibleGitWorktreeSourcePath is the provider's final eligibility predicate
// after Git has produced a tracked/unignored (or explicitly re-admitted) path.
// Replay corpus observation calls this same predicate so vendored, explicit
// rule, missing-file and symlink decisions cannot drift between the two paths.
func eligibleGitWorktreeSourcePath(
	repo, rel string,
	ignores ignoreMatcher,
	vendorRules vendorIgnoreRules,
	dirTracked func(string) bool,
) bool {
	if vendoredScanPath(rel, vendorRules, dirTracked) {
		return false
	}
	// Explicit ignore/include rules still arbitrate: an include file may have
	// pulled this path back in, and its own rules may then exclude part of what
	// it re-included.
	if ignores.Ignored(rel, false) {
		return false
	}
	// Git lists index entries for files staged as deleted and can list a
	// symlink; the snapshot reads neither.
	info, err := os.Lstat(filepath.Join(repo, filepath.FromSlash(rel)))
	return err == nil && info.Mode()&fs.ModeSymlink == 0 && info.Mode().IsRegular()
}

// gitSweepRoots combines git's two `--directory` listings into the roots the
// sweep descends from, and reports whether GIT ANSWERED — which is the whole
// question, because "answered" is what makes observeUnlistedDirs trust those
// roots instead of deriving them by walking the tree.
//
// Both listings must have succeeded. Trusting the pair on the strength of the
// first alone was a leak with a bounded, one-sided cost: the non-ignored listing
// is the one that nearly always works, so `gitAnsweredRoots` stayed true while
// the ignored roots were silently missing, the sweep skipped the whole-tree
// fallback it exists for, and a `.git` pointer inside an ignored tree went unread
// — leaving its target, which git lists in full, indexed with its credentialed
// config. The two commands differ by one flag, so anything that can fail the
// second (a spawn refused under fd or memory pressure, a killed child, a git
// that does not know the flag) fails it while the first has already succeeded.
//
// The price of the false answer is the sweep's entire purpose; the price of the
// fallback is one whole-tree traversal on a path that already failed. So an
// error on EITHER listing means git did not answer.
func gitSweepRoots(dirEntries []string, dirErr error, ignoredEntries []string, ignoredErr error) ([]string, bool) {
	if dirErr != nil || ignoredErr != nil {
		return nil, false
	}
	roots := make([]string, 0, len(dirEntries)+len(ignoredEntries))
	roots = append(roots, dirEntries...)
	roots = append(roots, ignoredEntries...)
	return roots, true
}

// gitSweepRootsFromGit is the production, bounded form of gitSweepRoots. The
// slice-based helper remains useful for testing the two-command success rule;
// production streams both listings and stops retaining roots when the sweep's
// entry ledger is spent.
func gitSweepRootsFromGit(ctx context.Context, repo string, gitDirs *gitDirExcluder) ([]string, bool) {
	roots := make([]string, 0)
	seen := make(map[string]struct{})
	visit := func(entry string) bool {
		if _, duplicate := seen[entry]; duplicate {
			return true
		}
		if !gitDirs.admitSweepEntry() {
			return false
		}
		seen[entry] = struct{}{}
		roots = append(roots, entry)
		return true
	}
	if err := gitutil.VisitWorktreeDirectoryEntries(ctx, repo, false, visit); err != nil {
		return nil, false
	}
	if err := gitutil.VisitWorktreeDirectoryEntries(ctx, repo, true, visit); err != nil {
		return nil, false
	}
	sort.Strings(roots)
	return roots, true
}

// listingOrderWalk walks the tree rooted at root exactly as filepath.WalkDir
// does — same callback contract, same SkipDir/SkipAll handling, same second call
// for a directory it cannot read — except for the order in which it visits the
// entries of a directory.
//
// filepath.WalkDir visits them sorted by NAME, which is not the order of the
// flat path listing this walk produces. A directory `a` sorts before the file
// `a.go` by name, yet every path inside it sorts after `a.go`, because '.'
// (0x2E) is below '/' (0x2F). Name order therefore both reaches `a/hidden.go`
// before `a.go` and reaches `a.go` after everything under `a/`.
//
// That matters because the ledger counts each candidate's position as it is
// visited, and the cap those positions are tested against (capSourceFiles)
// truncates the SORTED listing. Counting arrival order blamed a committed rule
// for a path the cap alone had already discarded, and silenced the disclosure of
// one the rule really did remove — the same two failures that arrival order
// caused on the Git-backed listing, which is sorted before it is counted.
//
// Keying a directory as name+"/" and recursing in that order visits every path
// in exactly the order sort.Strings puts them in — it is how Git itself orders
// tree entries — so the position a candidate takes here is the position it holds
// in the listing the cap truncates.
func listingOrderWalk(root string, fn fs.WalkDirFunc) error {
	info, err := os.Lstat(root)
	if err != nil {
		err = fn(root, nil, err)
	} else {
		err = listingOrderWalkDir(root, fs.FileInfoToDirEntry(info), fn)
	}
	if err == filepath.SkipDir || err == filepath.SkipAll {
		return nil
	}
	return err
}

func listingOrderWalkDir(path string, entry fs.DirEntry, fn fs.WalkDirFunc) error {
	if err := fn(path, entry, nil); err != nil || !entry.IsDir() {
		if err == filepath.SkipDir && entry.IsDir() {
			err = nil
		}
		return err
	}
	entries, readErr := os.ReadDir(path)
	if readErr != nil {
		// Second call, to report the ReadDir error, as filepath.WalkDir does.
		if err := fn(path, entry, readErr); err != nil {
			if err == filepath.SkipDir {
				return nil
			}
			return err
		}
	}
	sort.Slice(entries, func(i, j int) bool {
		return listingOrderKey(entries[i]) < listingOrderKey(entries[j])
	})
	for _, child := range entries {
		if err := listingOrderWalkDir(filepath.Join(path, child.Name()), child, fn); err != nil {
			if err == filepath.SkipDir {
				break
			}
			return err
		}
	}
	return nil
}

// listingOrderKey is the sort key that makes a per-directory ordering agree with
// a flat sort of the full relative paths: a directory contributes only paths
// prefixed with its name and a separator, so it must be compared with that
// separator present.
func listingOrderKey(entry fs.DirEntry) string {
	if entry.IsDir() {
		return entry.Name() + "/"
	}
	return entry.Name()
}

// walkWorktreeFiles is the non-git fallback listing. It honours the ignore stack
// per directory (root .gitignore plus every nested one on the path) so a
// directory Git cannot enumerate is still filtered the way the project asked.
//
// It records into ledger what a repository-controlled rule Git does not apply —
// .graphignore — removed. See nestedIgnoreStack.noteRepoExclusion for why that
// narrower test, and not every ignored path, is what this mode can disclose
// honestly.
func walkWorktreeFiles(ctx context.Context, repo string, ignores ignoreMatcher, dirTracked func(string) bool, ledger *repoIgnoreLedger) ([]string, []ProviderWarning, error) {
	paths, warnings, _, err := walkWorktreeFilesWithGitScope(ctx, repo, ignores, dirTracked, ledger, nestedRepoPruning{}, nil)
	return paths, warnings, err
}

type nestedRepoPruning struct {
	workspace workspaceCheckoutPolicies
	enabled   bool
	report    func(string)
}

// Prune nested repositories when the parent index establishes ownership
// or an explicit workspace selection supplies the child trees separately.
// Ordinary non-Git walks still include independent projects.
//
// It also returns the mount points the walk pruned, for the source reader that
// must refuse them too.
func walkWorktreeFilesWithGitScope(ctx context.Context, repo string, ignores ignoreMatcher, dirTracked func(string) bool, ledger *repoIgnoreLedger, prune nestedRepoPruning, empty map[string]bool) ([]string, []ProviderWarning, []string, error) {
	// Every filesystem fallback enters through here, including paths selected
	// before Git's index listing succeeds. Require the same complete held-root
	// safety proof so an earlier Git failure cannot bypass mount detection.
	// The mount points that proof skipped are handed to the walk, which prunes
	// them unread; the walk itself does not detect mounts.
	mounts, err := worktreeWalkPreflight(ctx, repo, empty)
	if err != nil {
		return nil, nil, nil, err
	}
	var paths []string
	warnings, err := visitWalkWorktreeFiles(ctx, repo, ignores, dirTracked, ledger, prune, mounts, func(rel string) bool {
		paths = append(paths, rel)
		return true
	})
	sort.Strings(paths)
	return paths, warnings, mounts, err
}

// visitWalkWorktreeFiles is the non-Git provider walk with a streaming sink.
// Returning false stops successfully, allowing replay observation to retain a
// bounded corpus without changing the provider's eligibility or traversal.
func visitWalkWorktreeFiles(
	ctx context.Context,
	repo string,
	ignores ignoreMatcher,
	dirTracked func(string) bool,
	ledger *repoIgnoreLedger,
	prune nestedRepoPruning,
	mounts []string,
	visit func(string) bool,
) ([]ProviderWarning, error) {
	return visitWalkWorktreeFilesWithRawLimit(ctx, repo, ignores, dirTracked, ledger, prune, mounts, 0, visit)
}

var errWorktreeRawPathLimit = errors.New("filesystem worktree raw path limit exceeded")

const (
	maxWorktreeWalkRawEntries     = 1_000_000
	maxWorktreeWalkRawBytes       = 256 << 20
	maxWorktreeWalkDirectories    = 200_000
	maxWorktreeWalkDirectoryBytes = 64 << 20
)

var (
	errWorktreeWalkEntryBound     = errors.New("filesystem worktree traversal exceeded a raw-entry resource bound")
	errWorktreeWalkDirectoryBound = errors.New("filesystem worktree traversal exceeded a directory resource bound")
)

type worktreeWalkBudget struct {
	rawEntries     int
	rawBytes       int
	directories    int
	directoryBytes int
}

func (b *worktreeWalkBudget) admitRawEntry(rel string) bool {
	if b.rawEntries >= maxWorktreeWalkRawEntries {
		return false
	}
	remaining := maxWorktreeWalkRawBytes - b.rawBytes
	// The delimiter is not present on disk, but charging it makes this the same
	// aggregate accounting used for Git's NUL-delimited worktree listing.
	if remaining <= 0 || len(rel) >= remaining {
		return false
	}
	b.rawEntries++
	b.rawBytes += len(rel) + 1
	return true
}

func (b *worktreeWalkBudget) admitDirectory(rel string) bool {
	if b.directories >= maxWorktreeWalkDirectories {
		return false
	}
	remaining := maxWorktreeWalkDirectoryBytes - b.directoryBytes
	if remaining <= 0 || len(rel) >= remaining {
		return false
	}
	b.directories++
	b.directoryBytes += len(rel) + 1
	return true
}

type worktreeWalkFrame struct {
	rel     string
	entries []fs.DirEntry
	next    int
	ready   bool
}

// visitWalkWorktreeFilesWithRawLimit is visitWalkWorktreeFiles with an
// optional conservative pre-filter ceiling. The replay observer uses it to
// decline persistence as soon as the raw candidate set cannot fit its exact
// corpus bound; the ordinary provider passes zero and retains its existing
// complete late filter for pointers that name an earlier path.
func visitWalkWorktreeFilesWithRawLimit(
	ctx context.Context,
	repo string,
	ignores ignoreMatcher,
	dirTracked func(string) bool,
	ledger *repoIgnoreLedger,
	prune nestedRepoPruning,
	mounts []string,
	rawPathLimit int,
	visit func(string) bool,
) ([]ProviderWarning, error) {
	stack := newNestedIgnoreStack(repo, ignores)
	defer stack.close()
	gitDirs := newGitDirExcluderSkippingMounts(ctx, repo, mounts)
	root, err := os.OpenRoot(repo)
	if err != nil {
		return nil, err
	}
	defer root.Close()
	var budget worktreeWalkBudget
	if !budget.admitDirectory("") {
		return nil, errWorktreeWalkDirectoryBound
	}
	skippedMounts := gitDirs.skippedMounts
	stack.skippedMounts = skippedMounts
	var paths, pruned []string
	frames := []worktreeWalkFrame{{rel: ""}}
	var walkErr error
	for len(frames) > 0 {
		if err := ctx.Err(); err != nil {
			walkErr = err
			break
		}
		frame := &frames[len(frames)-1]
		if !frame.ready {
			rel := frame.rel
			name := path.Base(rel)
			// A mount point the preflight skipped is pruned before anything at or
			// below it is read: not its `.git` pointer, not its .gitignore, not
			// its entries. Like an unreadable directory, it may hide a `gitdir:`
			// pointer naming a directory elsewhere in the tree, so it counts as
			// hidden evidence for promoteUnverifiedGitDirs' fail-closed exclusion,
			// and the omission is disclosed.
			if _, mounted := skippedMounts[rel]; mounted && rel != "" {
				gitDirs.hiddenEvidence++
				gitDirs.noteSkippedMountDir(rel)
				frames = frames[:len(frames)-1]
				continue
			}
			// A directory's own `.git` pointer is read on the way in, before any
			// of its children are visited, so a `--separate-git-dir` target
			// beside it is already known when the walk reaches it.
			gitDirs.observe(rel)
			// The git directory is refused before anything inside it is read,
			// including its own .gitignore. Its DIRECTORIES are still read, for
			// the reason descendObserving states: an exclusion means "do not
			// index this tree", and a `.git` pointer inside one names a git
			// directory somewhere else that git lists in full. Skipping the
			// subtree unread leaked `.dep-git/config` from `vendorgit/dep/.git`
			// on this path exactly as it did on the git-listing path.
			if rel != "" && gitDirs.excluded(rel) {
				gitDirs.observePrunedSubtree(rel)
				frames = frames[:len(frames)-1]
				continue
			}
			// Capture only the parent policy. The selected commit supplies
			// the child's own ignore files, even in a worktree snapshot.
			if _, selected := prune.workspace[rel]; selected {
				prune.workspace[rel] = stack.checkoutPolicy(rel)
				gitDirs.observePrunedSubtree(rel)
				frames = frames[:len(frames)-1]
				continue
			}
			// Enter first: this directory's own .gitignore is part of the evidence
			// for whether the project re-includes something inside it.
			// The corpus walk keeps per-directory policy failures visible through
			// walk warnings; prune accounting instead records an incomplete count.
			if err := stack.enter(rel); err != nil {
				// If the directory itself is unreadable, none of its source can be
				// listed and a nested policy inside it cannot affect a sibling. Keep
				// the repository available, but disclose the omission and make hidden
				// pointer evidence fail closed. An unreadable .gitignore inside a
				// READABLE directory is handled below by excluding its subtree.
				if errors.Is(err, fs.ErrPermission) && !stack.directoryReadable(rel) {
					gitDirs.hiddenEvidence++
					gitDirs.noteUnreadableWalkDir(rel)
					frames = frames[:len(frames)-1]
					continue
				}
				// One directory's own .gitignore that cannot be read within its
				// per-file bounds (over 1 MiB, a rule line over 64 KiB, mode
				// 000, replaced mid-read) used to fail the WHOLE listing, so a
				// single such file made a non-Git repository — or a Git
				// checkout whose `git ls-files` failed — completely
				// unindexable. Its rules are unknown for this subtree only, so
				// exclude that subtree and disclose it: nothing the unknown
				// policy might have excluded can be admitted, which is the
				// property the hard error was protecting, and the rest of the
				// repository stays searchable. The operation-wide rule
				// allowance and the nested-file count are NOT this, and both
				// still abort.
				if errors.Is(err, errNestedIgnorePolicyUnreadable) {
					gitDirs.hiddenEvidence++
					gitDirs.noteUnreadableIgnorePolicyDir(rel)
					gitDirs.observePrunedSubtree(rel)
					frames = frames[:len(frames)-1]
					continue
				}
				walkErr = err
				break
			}
			// The ignore rules are consulted BEFORE the vendored name, but they
			// prune the same way and no longer prune any harder: the project's
			// exclude rules are attacker-controlled input in the repository
			// being scanned, so `build/` in a committed `.gitignore` hid
			// `build/dep/.git` -> `gitdir: ../../.dep-git` and the root-level,
			// HEAD-damaged git directory it names was indexed in full. Read the
			// directories for pointers. A deeper graph policy can reopen
			// specific files, never a Git or caller exclusion.
			ignoredDir := rel != "" && stack.Ignored(rel, true)
			if ignoredDir && !stack.MayIncludeDescendant(rel) {
				nestedPolicy := gitDirs.observePrunedSubtree(rel)
				winner, _ := stack.decidingRule(rel, true)
				if !nestedPolicy || !winner.origin.gitInvisible || winner.origin.callerControlled || stack.ignoredByGit(rel, true) {
					// Disclose before pruning: skipping this directory means no child of
					// it ever reaches the per-file noteRepoExclusion below, so a single
					// `hidden/` line would otherwise remove an entire source tree from
					// the corpus with nothing recorded at all.
					stack.notePrunedRepoExclusion(ledger, rel, dirTracked)
					frames = frames[:len(frames)-1]
					continue
				}
			}
			if rel != "" && skipVendoredDir(rel, name, stack, dirTracked) {
				// Reuse the pointer sweep to discover policies deeper in a
				// vendor tree. Per-file checks below still require an opt-in.
				nested := gitDirs.observePrunedSubtree(rel)
				if !nested || hasGitDirComponent(rel) || stack.ignoredByGit(rel, true) {
					frames = frames[:len(frames)-1]
					continue
				}
			}
			if prune.enabled && rel != "" && dirTracked != nil && !dirTracked(rel) && gitDirs.nestedWorkingTree(rel) {
				if prune.report != nil && !ignoredDir {
					pruned = append(pruned, rel)
				}
				// Preserve outer tracked paths. Even when a nested checkout
				// is excluded, its pointers can name metadata elsewhere.
				gitDirs.observePrunedSubtree(rel)
				frames = frames[:len(frames)-1]
				continue
			}

			openPath := "."
			if rel != "" {
				openPath = filepath.FromSlash(rel)
			}
			opened, openErr := root.Open(openPath)
			if openErr != nil {
				if rel == "" {
					walkErr = openErr
					break
				}
				if !errors.Is(openErr, fs.ErrNotExist) {
					gitDirs.hiddenEvidence++
					gitDirs.noteUnreadableWalkDir(rel)
				}
				frames = frames[:len(frames)-1]
				continue
			}
			var entries []fs.DirEntry
			for {
				batch, readErr := opened.ReadDir(256)
				for _, entry := range batch {
					child := entry.Name()
					if rel != "" {
						child = rel + "/" + child
					}
					if !budget.admitRawEntry(child) {
						walkErr = fmt.Errorf(
							"%w: more than %d entries or %d aggregate path bytes",
							errWorktreeWalkEntryBound,
							maxWorktreeWalkRawEntries,
							maxWorktreeWalkRawBytes,
						)
						break
					}
					entries = append(entries, entry)
				}
				if walkErr != nil {
					break
				}
				if readErr == nil {
					continue
				}
				if !errors.Is(readErr, io.EOF) && !errors.Is(readErr, fs.ErrNotExist) {
					gitDirs.hiddenEvidence++
					warningPath := rel
					if warningPath == "" {
						warningPath = "."
					}
					gitDirs.noteUnreadableWalkDir(warningPath)
				}
				break
			}
			_ = opened.Close()
			if walkErr != nil {
				break
			}
			// listingOrderKey, not plain Name(): the ledger's position counter is
			// only meaningful against the order capSourceFiles truncates — the flat
			// sorted listing — and the two disagree at every directory/file name
			// collision. `a.go` sorts before `a/hidden.go` in a flat listing ('.' is
			// below '/'), but a Name()-ordered walk descends into `a/` first, which
			// both blamed a rule for a path the file cap had already discarded and
			// silenced a path the rule really did remove. Sorting by the key that
			// carries the separator makes this depth-first walk visit paths in the
			// same order the flat listing holds them.
			sort.Slice(entries, func(i, j int) bool {
				return listingOrderKey(entries[i]) < listingOrderKey(entries[j])
			})
			frame.entries = entries
			frame.ready = true
			continue
		}

		if frame.next >= len(frame.entries) {
			frames = frames[:len(frames)-1]
			continue
		}
		entry := frame.entries[frame.next]
		frame.next++
		rel := entry.Name()
		if frame.rel != "" {
			rel = frame.rel + "/" + rel
		}
		// Report special inputs only in directories the walk reached.
		if !entry.Type().IsRegular() {
			if policy, manifest := walkInput(entry.Name()); policy || manifest {
				if (frame.rel == "" || !stack.Ignored(frame.rel, true)) && !gitDirs.excluded(rel) && !vendoredScanPath(rel, stack, dirTracked) {
					stack.warnings = append(stack.warnings, skippedInput(rel, manifest))
				}
				if !entry.IsDir() {
					continue
				}
			}
		}
		// Check the no-follow rule before IsDir. Go's Windows compatibility
		// mode can report a mount-point reparse as ModeSymlink; regardless of
		// any accompanying directory attribute, the fallback must not enter it.
		if entry.Type()&fs.ModeSymlink != 0 {
			continue
		}
		if entry.IsDir() {
			if !budget.admitDirectory(rel) {
				walkErr = fmt.Errorf(
					"%w: more than %d directories or %d aggregate path bytes",
					errWorktreeWalkDirectoryBound,
					maxWorktreeWalkDirectories,
					maxWorktreeWalkDirectoryBytes,
				)
				break
			}
			frames = append(frames, worktreeWalkFrame{rel: rel})
			continue
		}
		// A linked worktree's `.git` is a FILE, so the directory decision above
		// never sees it; the same unconditional rule applies.
		if gitDirs.excluded(rel) {
			continue
		}
		// A negation permits a walk into a vendor directory. Only the
		// descendants named by a negation belong in the file listing.
		if vendoredScanPath(rel, stack, dirTracked) {
			continue
		}
		ledger.noteListingCandidate()
		if stack.Ignored(rel, false) {
			stack.noteRepoExclusion(ledger, rel, false)
			continue
		}
		if rawPathLimit > 0 && len(paths) >= rawPathLimit {
			walkErr = errWorktreeRawPathLimit
			break
		}
		paths = append(paths, rel)
	}
	// A pointer can name a directory the walk had already passed (`.aaa-git`
	// sorts before the `.git` that names it), so the collected paths are filtered
	// once more against every pointer the whole walk found — and against the
	// candidates promoted for the pointers it could NOT read.
	gitDirs.promoteUnverifiedGitDirs()
	// A later gitfile can also identify a pruned directory as metadata.
	// Report only checkout roots visible after the complete pointer sweep.
	for rel := range prune.workspace {
		if gitDirs.excluded(rel) {
			delete(prune.workspace, rel)
		}
	}
	for _, rel := range pruned {
		if !gitDirs.excluded(rel) {
			prune.report(rel)
		}
	}
	kept := paths[:0]
	for _, rel := range paths {
		if gitDirs.excluded(rel) {
			continue
		}
		kept = append(kept, rel)
	}
	paths = kept
	if boundErr := gitDirs.listedObservationError(); boundErr != nil && walkErr == nil {
		walkErr = boundErr
	}
	sort.Strings(paths)
	warnings := append(gitDirs.sweepWarnings(), gitDirs.unreadableWalkWarning()...)
	warnings = append(warnings, gitDirs.skippedMountWarning()...)
	warnings = append(warnings, gitDirs.unreadableIgnorePolicyWarning()...)
	warnings = append(warnings, stack.warnings...)
	warnings = append(warnings, gitDirs.sweepUnreadableDirWarning()...)
	for _, rel := range paths {
		if !visit(rel) {
			return warnings, nil
		}
	}
	return warnings, walkErr
}

func filterVendoredPaths(paths []string, ignores vendorIgnoreRules) []string {
	return filterVendoredPathsVisit(paths, ignores, nil)
}

// filterVendoredPathsVisit is filterVendoredPaths that hands each dropped path
// to dropped when it is not nil.
func filterVendoredPathsVisit(paths []string, ignores vendorIgnoreRules, dropped func(string)) []string {
	filtered := paths[:0]
	for _, rel := range paths {
		if vendoredPath(rel, ignores) {
			if dropped != nil {
				dropped(rel)
			}
			continue
		}
		filtered = append(filtered, rel)
	}
	return filtered
}

func filterIgnoredPaths(paths []string, ignores ignoreMatcher, ledger *repoIgnoreLedger) []string {
	filtered := paths[:0]
	for _, rel := range paths {
		rel = filepath.ToSlash(rel)
		// Kept or excluded, this path is one position of the listing this
		// repository would have had with no ignore rules of its own.
		ledger.noteListingCandidate()
		if ignores.Ignored(rel, false) {
			ignores.noteRepoExclusion(ledger, rel, false)
			continue
		}
		filtered = append(filtered, rel)
	}
	return filtered
}

// headVendorIgnoreRules parses every .gitignore in the committed tree — the root
// one and each per-directory one — at the same exact revision used for listing
// and content reads, so the vendored-directory heuristic can neither observe a
// newer HEAD nor miss a project's re-inclusion rules because they sit beside the
// tree they describe, which is where Git expects them. The tracked listing
// already in hand is reused to find them, so this costs no extra listing.
func headVendorIgnoreRules(
	ctx context.Context,
	repo, committedRevision string,
	paths []string,
	policyBase ignoreMatcher,
) (*nestedIgnoreRules, error) {
	candidates, err := nestedIgnorePathsFromListing(paths)
	if err != nil {
		return nil, err
	}
	return loadHeadNestedIgnoreRules(ctx, repo, committedRevision, candidates, policyBase)
}

// worktreeVendorIgnoreRules is headVendorIgnoreRules for the working tree. Its
// bounded input combines ordinary Git-listed policy files with ignored policy
// pathnames in directories Git still traverses; policies below a wholly ignored
// directory are collapsed with that directory because Git never applies them.
// Every selected file is read from disk and merged over the root rules.
func worktreeVendorIgnoreRules(repo string, base ignoreMatcher, listed []string) (*nestedIgnoreRules, error) {
	candidates, err := nestedIgnorePathsFromListing(listed)
	if err != nil {
		return nil, err
	}
	rules := newNestedIgnoreRules(base)
	if len(candidates) == 0 {
		return rules, nil
	}
	root, err := os.OpenRoot(repo)
	if err != nil {
		return nil, fmt.Errorf("open repository for nested ignore files: %w", err)
	}
	defer root.Close()
	for _, candidate := range candidates {
		content, present, err := readWorktreeNestedIgnore(root, repo, candidate)
		if skippableInput(err) {
			rules.base.skipped = append(rules.base.skipped, skippedInput(candidate, false))
			continue
		}
		if err != nil {
			return nil, err
		}
		if !present {
			continue
		}
		if err := rules.addFile(candidate, content); err != nil {
			return nil, err
		}
	}
	return rules, nil
}

func nestedIgnorePathsFromListing(paths []string) ([]string, error) {
	candidates := make([]string, 0, min(len(paths), maxNestedIgnoreFiles))
	for _, entry := range paths {
		rel := filepath.ToSlash(entry)
		if (path.Base(rel) != ".gitignore" && path.Base(rel) != graphIgnoreFileName) || !strings.Contains(rel, "/") {
			continue
		}
		if len(candidates) >= maxNestedIgnoreFiles {
			return nil, tooManyNestedIgnoreFilesError()
		}
		candidates = append(candidates, rel)
	}
	return candidates, nil
}

// loadHeadNestedIgnoreRules reads every committed ignore input through one
// typed, bounded Git reader pinned to committedRevision. policyBase is not part
// of the vendored matcher semantics, but its external rules draw from the same
// operation allowance; without that charge committed mode had two independent
// ledgers that a repository could fill separately.
func loadHeadNestedIgnoreRules(
	ctx context.Context,
	repo, committedRevision string,
	candidates []string,
	policyBase ignoreMatcher,
) (*nestedIgnoreRules, error) {
	if len(candidates) > maxNestedIgnoreFiles {
		return nil, tooManyNestedIgnoreFilesError()
	}
	prefix, err := gitutil.RepoPrefix(ctx, repo)
	if err != nil {
		return nil, fmt.Errorf("resolve committed ignore-file tree prefix: %w", err)
	}
	// Git listings are relative to the requested repository scope, while the
	// limited reader addresses the repository-root tree. Map that coordinate
	// boundary once; labels remain scope-relative for ignore semantics/errors.
	labels := make([]string, 1, len(candidates)+1)
	labels[0] = ".gitignore"
	labels = append(labels, candidates...)
	requested := make([]string, len(labels))
	for index, label := range labels {
		requested[index] = prefix + label
	}
	reader := gitutil.NewLimitedFileReader(
		ctx,
		repo,
		committedRevision,
		int64(maxNestedIgnoreFileBytes),
	)
	defer reader.Close()
	if err := reader.Prime(requested); err != nil {
		return nil, fmt.Errorf("inspect committed ignore files: %w", err)
	}

	budget := newIgnoreRuleBudget(policyBase)
	rootMatcher := ignoreMatcher{}
	rootContent, present, err := readCommittedIgnoreFile(reader, requested[0], labels[0], false)
	if err != nil {
		return nil, err
	}
	if present {
		rootMatcher, err = loadNestedIgnoreMatcher(rootContent, budget, repoIgnoreOrigin(labels[0]))
		if err != nil {
			return nil, fmt.Errorf("read ignore file %q: %w", ".gitignore", err)
		}
	}
	rules := newNestedIgnoreRulesWithBudget(rootMatcher, budget)
	for index, candidate := range candidates {
		content, present, err := readCommittedIgnoreFile(reader, requested[index+1], candidate, true)
		if err != nil {
			return nil, err
		}
		if !present {
			continue
		}
		if err := rules.addFile(candidate, content); err != nil {
			return nil, err
		}
	}
	return rules, nil
}

func readCommittedIgnoreFile(
	reader *gitutil.LimitedFileReader,
	treePath, label string,
	required bool,
) (string, bool, error) {
	result, err := reader.ReadFile(treePath)
	if err != nil {
		return "", false, fmt.Errorf("read committed ignore file %q: %w", label, err)
	}
	switch result.Status {
	case gitutil.LimitedFileContent:
		return result.Content, true, nil
	case gitutil.LimitedFileMissing:
		if required {
			return "", false, fmt.Errorf("committed ignore file %q is missing", label)
		}
		return "", false, nil
	case gitutil.LimitedFileOversize:
		return "", false, fmt.Errorf(
			"read committed ignore file %q: file is %d bytes and exceeds %d bytes",
			label,
			result.Bytes,
			maxNestedIgnoreFileBytes,
		)
	case gitutil.LimitedFileNonBlob:
		return "", false, fmt.Errorf("committed ignore file %q is not a blob", label)
	case gitutil.LimitedFileUnreadable:
		return "", false, fmt.Errorf(
			"read committed ignore file %q: Git blob object is unavailable or unreadable",
			label,
		)
	case gitutil.LimitedFileUnaddressable:
		return "", false, fmt.Errorf("committed ignore file %q cannot be addressed within Git metadata bounds", label)
	default:
		return "", false, fmt.Errorf("committed ignore file %q has unknown read status %d", label, result.Status)
	}
}

// vendoredPath filters a HEAD-tree path. Every path in the HEAD listing is
// tracked by construction, so ambiguous generated-output directory names
// (build, dist, external, deps) are never vendored here — headTracked reports
// every directory as tracked; only the unambiguous vendored names are skipped.
func vendoredPath(rel string, ignores vendorIgnoreRules) bool {
	headTracked := func(string) bool { return true }
	return vendoredScanPath(rel, ignores, headTracked)
}

// vendoredScanPath applies the vendored-directory and vendored-file heuristics to
// a listed path, consulting dirTracked for the ambiguous generated-output names.
func vendoredScanPath(rel string, ignores vendorIgnoreRules, dirTracked func(string) bool) bool {
	rel = filepath.ToSlash(rel)
	parts := strings.Split(rel, "/")
	if len(parts) == 0 {
		return false
	}
	// This repository's own git directory is decided BEFORE any negation, for
	// the reason skipVendoredDir states: `!.git/config` in a repo-committed
	// .gitignore must not cancel the skip.
	if hasGitDirComponent(rel) {
		return true
	}
	if isVendoredScanFile(rel, parts[len(parts)-1]) {
		return true
	}
	vendored := false
	for i, part := range parts[:len(parts)-1] {
		if vendoredScanDirName(strings.Join(parts[:i+1], "/"), part, dirTracked) {
			vendored = true
			break
		}
	}
	if !vendored {
		return false
	}
	// A negation inside a vendored tree spares the paths it names, not the
	// tree. Asking ReincludesDescendant about the ANCESTOR here made one
	// `!mypkg/` in `vendor/.gitignore` re-admit every tracked file under
	// `vendor/` — and in HEAD mode nothing downstream filters them, because
	// filterIgnoredPaths applies only explicit CLI ignore files, so a
	// force-tracked dependency tree beside the re-included package was parsed
	// in full and could spend the file ceiling on third-party code.
	return !ignores.ReincludesPath(rel)
}

func firstError(errs ...error) error {
	for _, err := range errs {
		if err != nil {
			return err
		}
	}
	return nil
}

// importCapableExtension reports whether a dedicated import scanner exists for
// the extension. It reads the same registry importsFor dispatches through, so
// the two can no longer disagree — previously each was its own switch and the
// comment here asked editors to keep them mirrored by hand. Extensions with no
// entry (.hcl/.tf/.tfvars/.sql/.yaml) are not import-capable.
func importCapableExtension(ext string) bool {
	_, ok := importScanners[importExtension(ext)]
	return ok
}

// isRelativeImportSpec reports whether an import spec is a repo-relative path
// (rather than an external package) for the importing file's language.
func isRelativeImportSpec(importingPath, spec string) bool {
	switch importExtension(importingPath) {
	case ".js", ".jsx", ".ts", ".tsx", ".vue":
		return strings.HasPrefix(spec, "./") || strings.HasPrefix(spec, "../")
	case ".py":
		return strings.HasPrefix(spec, ".")
	default:
		return false
	}
}

// resolveLocalImport maps a relative import spec to a known repo file path. It
// returns the resolved path and true when the import points at a file present
// in the snapshot, so the IMPORTS edge can target a local file record instead
// of an external endpoint. Module-root resolution is handled by
// manifestImportResolver after this relative-import pass.
func resolveLocalImport(importingPath, spec string, knownFiles map[string]bool) (string, bool) {
	return resolveLocalImportWithAliases(importingPath, spec, knownFiles, nil)
}

func resolveLocalImportWithAliases(importingPath, spec string, knownFiles map[string]bool, pythonAliases map[string]string) (string, bool) {
	switch importExtension(importingPath) {
	case ".c", ".h", ".cc", ".cpp", ".cxx", ".hh", ".hpp", ".hxx":
		return resolveCFamilyLocalInclude(importingPath, spec, knownFiles)
	case ".js", ".jsx", ".ts", ".tsx", ".vue":
		for _, candidate := range jsLocalImportCandidates(importingPath, spec) {
			if knownFiles[candidate] {
				return candidate, true
			}
		}
		return "", false
	case ".py":
		if !strings.HasPrefix(spec, ".") {
			return "", false
		}
		level := 0
		for level < len(spec) && spec[level] == '.' {
			level++
		}
		module := spec[level:]
		dir := filepath.Dir(importingPath)
		for i := 1; i < level; i++ {
			dir = filepath.Dir(dir)
		}
		relPath := strings.ReplaceAll(module, ".", "/")
		base := filepath.ToSlash(filepath.Join(dir, relPath))
		for _, candidate := range []string{base + ".py", filepath.ToSlash(filepath.Join(base, "__init__.py"))} {
			if knownFiles[candidate] {
				return candidate, true
			}
		}
		if len(pythonAliases) != 0 {
			if path := pythonAliases[base]; path != "" {
				return path, true
			}
			path, ok := pythonAliases[filepath.ToSlash(filepath.Join(base, "__init__"))]
			return path, ok
		}
		return "", false
	default:
		return "", false
	}
}

func resolveReadableLocalImport(importingPath, spec string, readContent contentReader) (string, bool) {
	switch importExtension(importingPath) {
	case ".js", ".jsx", ".ts", ".tsx", ".vue":
		for _, candidate := range jsLocalImportCandidates(importingPath, spec) {
			if _, ok := readContent(candidate); ok {
				return candidate, true
			}
		}
	}
	return "", false
}

func jsLocalImportCandidates(importingPath, spec string) []string {
	if !strings.HasPrefix(spec, "./") && !strings.HasPrefix(spec, "../") {
		return nil
	}
	base := filepath.ToSlash(filepath.Join(filepath.Dir(importingPath), spec))
	// .vue comes last: Vue CLI and webpack projects list it in
	// resolve.extensions, so `import Base from './Base'` names Base.vue when no
	// script file of that name exists.
	exts := []string{".ts", ".tsx", ".js", ".jsx", ".vue"}
	var candidates []string
	if ext := strings.ToLower(filepath.Ext(base)); ext != "" {
		candidates = append(candidates, base)
		stem := strings.TrimSuffix(base, filepath.Ext(base))
		switch ext {
		case ".js":
			candidates = append(candidates, stem+".ts", stem+".tsx")
		case ".jsx":
			candidates = append(candidates, stem+".tsx")
		}
		// A suffix such as .shared or .d can be part of a module stem.
		// Keep exact matches first and preserve explicit script extensions.
		if jsImporterExtension(ext) || !filepath.IsLocal(base) {
			return candidates
		}
	}
	for _, ext := range exts {
		candidates = append(candidates, base+ext)
	}
	for _, ext := range exts {
		candidates = append(candidates, filepath.ToSlash(filepath.Join(base, "index"+ext)))
	}
	return candidates
}

func resolveCFamilyLocalInclude(importingPath, spec string, knownFiles map[string]bool) (string, bool) {
	spec = strings.TrimSpace(filepath.ToSlash(spec))
	if spec == "" {
		return "", false
	}
	dir := filepath.Dir(importingPath)
	ext := filepath.Ext(spec)
	if ext == "" {
		// Avoid resolving standard headers such as <string>, <map>, or
		// <system_error> by basename coincidence.
		return "", false
	}
	candidates := []string{
		filepath.ToSlash(filepath.Join(dir, spec)),
		spec,
		filepath.ToSlash(filepath.Join("include", spec)),
	}
	if !strings.Contains(spec, "/") {
		candidates = append(candidates,
			filepath.ToSlash(filepath.Join("include", filepath.Base(spec))),
			filepath.ToSlash(filepath.Join("test", filepath.Base(spec))),
		)
	}
	for _, candidate := range candidates {
		if knownFiles[candidate] {
			return candidate, true
		}
	}
	if strings.Contains(spec, "/") {
		var matches []string
		suffix := "/" + spec
		for path := range knownFiles {
			if strings.HasSuffix(path, suffix) {
				matches = append(matches, path)
			}
		}
		if len(matches) == 1 {
			return matches[0], true
		}
	}
	return "", false
}

// goModuleRoot is one go.mod in the repository: the repo-relative directory it
// sits in ("" for the root module) and the module path it declares.
type goModuleRoot struct {
	Dir  string
	Path string
}

// goModuleIndex answers which Go module OWNS a repo-relative directory, and
// whether an import path names a package this repository builds.
//
// A repository is not one module. A nested go.mod (tools/go.mod declaring
// example.com/tool, a local `replace` target, a test module) re-roots every
// directory beneath it: tools/lib is example.com/tool/lib, NOT
// <root-module>/tools/lib. Deciding ownership against the root module alone
// therefore declares those packages external, and every qualified receiver
// pointing into them loses its edge. Roots are held longest-directory-first so
// the innermost enclosing module wins.
type goModuleIndex struct {
	roots []goModuleRoot
}

// newGoModuleIndex sorts the roots innermost-first and drops incomplete entries.
func newGoModuleIndex(roots []goModuleRoot) goModuleIndex {
	kept := make([]goModuleRoot, 0, len(roots))
	for _, root := range roots {
		if root.Path == "" {
			continue
		}
		kept = append(kept, goModuleRoot{Dir: normalizeRepoDir(root.Dir), Path: root.Path})
	}
	sort.SliceStable(kept, func(i, j int) bool {
		if len(kept[i].Dir) != len(kept[j].Dir) {
			return len(kept[i].Dir) > len(kept[j].Dir)
		}
		return kept[i].Dir < kept[j].Dir
	})
	return goModuleIndex{roots: kept}
}

// normalizeRepoDir renders a repo-relative directory as a slash path with no
// leading or trailing separator; the repository root is "".
func normalizeRepoDir(dir string) string {
	dir = strings.Trim(filepath.ToSlash(dir), "/")
	if dir == "." {
		return ""
	}
	return dir
}

// empty reports whether the repository declares no Go module at all.
func (index goModuleIndex) empty() bool { return len(index.roots) == 0 }

// owner returns the innermost module whose directory contains dir.
func (index goModuleIndex) owner(dir string) (goModuleRoot, bool) {
	dir = normalizeRepoDir(dir)
	for _, root := range index.roots {
		if root.Dir == "" || dir == root.Dir || strings.HasPrefix(dir, root.Dir+"/") {
			return root, true
		}
	}
	return goModuleRoot{}, false
}

// importPathFor renders the import path of the package declared in dir, using
// the module that owns it.
func (index goModuleIndex) importPathFor(dir string) (string, bool) {
	root, ok := index.owner(dir)
	if !ok {
		return "", false
	}
	dir = normalizeRepoDir(dir)
	rest := strings.TrimPrefix(strings.TrimPrefix(dir, root.Dir), "/")
	if rest == "" {
		return root.Path, true
	}
	return root.Path + "/" + rest, true
}

// ownsImport reports whether an import path names a package built by ANY module
// in this repository.
func (index goModuleIndex) ownsImport(importPath string) bool {
	importPath = strings.Trim(filepath.ToSlash(strings.TrimSpace(importPath)), "/")
	if importPath == "" {
		return false
	}
	for _, root := range index.roots {
		if importPath == root.Path || strings.HasPrefix(importPath, root.Path+"/") {
			return true
		}
	}
	return false
}

type manifestImportResolver struct {
	goModule            string
	goModules           goModuleIndex
	goPackages          map[string]string
	jsPackageName       string
	jsPackageExports    map[string]string
	jsPackageImports    map[string]string
	jsWorkspacePackages []jsPackageRoot
	jsImportMap         map[string]string
	jsImportMapScopes   []jsImportMapScope
	jsModuleFiles       map[string]string
	jsPaths             []string // sorted, for explicit TypeScript filenames
	tsPathMappings      []tsPathMapping
	tsBaseURLDirs       []string
	tsConfigName        string
	pythonPackages      []string
	pythonSourceRoots   []string
	pythonPackageDirs   []pythonPackageDirMapping
	pythonModules       map[string]string
	pythonAliases       map[string]string // repository-relative stem to original path
	pythonNamespaces    map[string]bool
	jvmTypes            map[string]string
	jvmTypeEvidence     map[string]string
	jvmPackagePrefixes  []string
	csharpNamespaces    map[string]string
	csharpEvidence      map[string]string
	csharpAmbiguous     map[string]bool
	csharpPrefixes      []string
	phpTypes            map[string]string
	phpTypeEvidence     map[string]string
	phpTypeAmbiguous    map[string]bool
	phpPSR4Prefixes     []phpPSR4Prefix
	rustCrateName       string
	rustCrateNames      map[string]bool
	rustSrcRoots        []rustSrcRoot
	rustModules         map[string]string
	rustAliases         map[string]string
}

type rustSrcRoot struct {
	dir   string
	crate string
}

type manifestImportResolution struct {
	Path         string
	Confidence   float64
	Scope        string
	Reason       string
	EvidenceKind string
}

type tsPathMapping struct {
	Pattern string
	Targets []string
}

type jsPackageRoot struct {
	Name    string
	Root    string
	Exports map[string]string
}

type jsImportMapScope struct {
	Prefix  string
	Targets map[string]string
}

type phpPSR4Prefix struct {
	Prefix string
	Dirs   []string
}

type pythonPackageDirMapping struct {
	Package string
	Dir     string
}

// manifestImportFiles are the repo-root manifests whose CONTENT buildManifestImportResolver reads
// to resolve imports. They are listed separately because a caller deciding whether a working-tree
// change can be ignored cannot answer that from the file extension alone: go.mod and setup.cfg
// carry no supported extension, yet editing either changes how every import in the repository
// resolves. Keep this in sync with the readContent calls below — TestManifestImportFilesCoverReads
// fails if they drift.
var manifestImportFiles = []string{
	"go.mod",
	"package.json",
	"tsconfig.json",
	"jsconfig.json",
	"pyproject.toml",
	"setup.cfg",
	"Cargo.toml",
	"composer.json",
	"pom.xml",
}

// visitManifestInputs enumerates the inputs read outside the source inventory
// for import resolution. Both the Rust bridge and worktree verification use
// this list, including negative reads of inferred module manifests and of the
// tsconfig and jsconfig files above each JavaScript source. Verification
// also supplies listed Cargo manifests to check their implicit crate roots.
// The Rust bridge sends those manifests as source files already.
func visitManifestInputs(ctx context.Context, goPaths, rustPaths, cargoPaths, dartPaths, godotPaths, csharpPaths, phpPaths, jsPaths []string, selected map[string]bool, read contentReader, send func(string, string) error) error {
	paths := append([]string{}, manifestImportFiles...)
	paths = append(paths, "import-map.json", "importmap.json", "settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts")
	paths = append(paths, inferGoModulesFromGoPaths(goPaths, read)...)
	paths = append(paths, cargoPaths...)
	paths = append(paths, inferCargoManifestsFromRustPaths(rustPaths, read)...)
	// The nearest pubspec defines a Dart package, and the nearest
	// project.godot the autoloads of a GDScript file, even if excluded from
	// the inventory. MSBuild looks for props and targets up the same tree.
	// Laravel base_path uses the nearest artisan or composer.json.
	// Check negative lookups on worktree reuse too.
	for _, marker := range []struct {
		files []string
		name  string
	}{
		{dartPaths, "pubspec.yaml"},
		{godotPaths, "project.godot"},
		{csharpPaths, "Directory.Build.props"},
		{csharpPaths, "Directory.Build.targets"},
		{phpPaths, "artisan"},
		{phpPaths, "composer.json"},
	} {
		dirs := make(map[string]bool)
		for _, file := range marker.files {
			for dir := path.Dir(file); !dirs[dir]; dir = path.Dir(dir) {
				if err := ctx.Err(); err != nil {
					return err
				}
				dirs[dir] = true
				paths = append(paths, path.Join(dir, marker.name))
			}
		}
	}
	seen := map[string]bool{}
	if err := visitTSConfigInputs(ctx, jsPaths, read, func(path, source string) error {
		seen[path] = true
		if selected[path] {
			return nil
		}
		return send(path, source)
	}); err != nil {
		return err
	}
	for _, path := range paths {
		if err := ctx.Err(); err != nil {
			return err
		}
		if selected[path] || seen[path] {
			continue
		}
		seen[path] = true
		if data, ok := read(path); ok {
			if err := send(path, data); err != nil {
				return err
			}
		}
	}
	return ctx.Err()
}

// isManifestImportFile reports whether a repo-relative path is one of those manifests.
func isManifestImportFile(path string) bool {
	slashed := filepath.ToSlash(path)
	for _, manifest := range manifestImportFiles {
		if slashed == manifest {
			return true
		}
	}
	return false
}

func buildManifestImportResolver(files []FileRecord, readContent contentReader, stop func() bool) manifestImportResolver {
	resolver := manifestImportResolver{goPackages: map[string]string{}, jsPackageExports: map[string]string{}, jsPackageImports: map[string]string{}, jsImportMap: map[string]string{}, jsModuleFiles: map[string]string{}, pythonSourceRoots: []string{"src"}, pythonModules: map[string]string{}, pythonNamespaces: map[string]bool{}, jvmTypes: map[string]string{}, jvmTypeEvidence: map[string]string{}, csharpNamespaces: map[string]string{}, csharpEvidence: map[string]string{}, csharpAmbiguous: map[string]bool{}, phpTypes: map[string]string{}, phpTypeEvidence: map[string]string{}, phpTypeAmbiguous: map[string]bool{}, rustModules: map[string]string{}, rustAliases: map[string]string{}, rustCrateNames: map[string]bool{}}
	if stopped(stop) {
		return resolver
	}
	if content, ok := readContent("go.mod"); ok {
		resolver.goModule = parseGoModulePath(content)
	}
	if content, ok := readContent("package.json"); ok {
		resolver.jsPackageName = parsePackageJSONName(content)
		resolver.jsPackageExports = parsePackageJSONTargets(content, "exports")
		resolver.jsPackageImports = parsePackageJSONTargets(content, "imports")
	}
	for i, file := range files {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		path := filepath.ToSlash(file.Path)
		if path == "package.json" || filepath.Base(path) != "package.json" {
			continue
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		name := parsePackageJSONName(content)
		if name == "" {
			continue
		}
		resolver.jsWorkspacePackages = append(resolver.jsWorkspacePackages, jsPackageRoot{
			Name:    name,
			Root:    filepath.ToSlash(filepath.Dir(path)),
			Exports: parsePackageJSONTargets(content, "exports"),
		})
	}
	sort.Slice(resolver.jsWorkspacePackages, func(i, j int) bool {
		if resolver.jsWorkspacePackages[i].Name == resolver.jsWorkspacePackages[j].Name {
			return resolver.jsWorkspacePackages[i].Root < resolver.jsWorkspacePackages[j].Root
		}
		return resolver.jsWorkspacePackages[i].Name < resolver.jsWorkspacePackages[j].Name
	})
	resolver.tsPathMappings, resolver.tsBaseURLDirs, resolver.tsConfigName = tsConfigImports(readContent)
	for _, importMapPath := range []string{"import-map.json", "importmap.json"} {
		if content, ok := readContent(importMapPath); ok {
			resolver.jsImportMap = parseJSImportMapTargets(content)
			resolver.jsImportMapScopes = parseJSImportMapScopes(content)
			break
		}
	}
	if content, ok := readContent("pyproject.toml"); ok {
		resolver.pythonPackages = append(resolver.pythonPackages, parsePyProjectName(content))
		resolver.pythonSourceRoots = append(resolver.pythonSourceRoots, parsePyProjectPythonSourceRoots(content)...)
		resolver.pythonPackageDirs = append(resolver.pythonPackageDirs, parsePyProjectPythonPackageDirs(content)...)
	}
	if content, ok := readContent("setup.cfg"); ok {
		resolver.pythonPackages = append(resolver.pythonPackages, parseSetupCFGName(content))
		resolver.pythonSourceRoots = append(resolver.pythonSourceRoots, parseSetupCFGPythonSourceRoots(content)...)
		resolver.pythonPackageDirs = append(resolver.pythonPackageDirs, parseSetupCFGPythonPackageDirs(content)...)
	}
	resolver.pythonPackages = normalizePythonPackageNames(resolver.pythonPackages)
	if content, ok := readContent("Cargo.toml"); ok {
		resolver.rustCrateName = normalizeRustCrateName(parseCargoPackageName(content))
	}
	if content, ok := readContent("composer.json"); ok {
		resolver.phpPSR4Prefixes = parseComposerPSR4Prefixes(content)
	}
	if content, ok := readContent("pom.xml"); ok {
		resolver.jvmPackagePrefixes = append(resolver.jvmPackagePrefixes, parsePOMJVMPackagePrefixes(content)...)
	}
	var cargoPaths []string
	var gradleArtifactName string
	for _, path := range []string{"settings.gradle", "settings.gradle.kts"} {
		if content, ok := readContent(path); ok {
			gradleArtifactName = parseGradleRootProjectName(content)
			if gradleArtifactName != "" {
				break
			}
		}
	}
	for _, path := range []string{"build.gradle", "build.gradle.kts"} {
		if content, ok := readContent(path); ok {
			resolver.jvmPackagePrefixes = append(resolver.jvmPackagePrefixes, parseGradleJVMPackagePrefixes(content, gradleArtifactName)...)
		}
	}
	resolver.jvmPackagePrefixes = normalizeJVMPackagePrefixes(resolver.jvmPackagePrefixes)
	for i, file := range files {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		if !strings.EqualFold(filepath.Ext(file.Path), ".csproj") {
			continue
		}
		content, ok := readContent(file.Path)
		if !ok {
			continue
		}
		resolver.csharpPrefixes = append(resolver.csharpPrefixes, parseCSharpProjectNamespacePrefixes(file.Path, content)...)
	}
	resolver.csharpPrefixes = normalizeCSharpNamespaces(resolver.csharpPrefixes)
	var goPaths []string
	var jsPaths []string
	var pyPaths []string
	var jvmPaths []string
	var csharpPaths []string
	var phpPaths []string
	var rustPaths []string
	// Path-only classification: no readContent call anywhere in this loop, so
	// nothing in it was ever gated by the caller's budgeted reader. On a
	// repository-wide file list this pass alone can outlast an already-expired
	// deadline before the very first gated read below ever runs.
	for i, file := range files {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		ext := importExtension(file.Path)
		if ext == ".go" {
			goPaths = append(goPaths, filepath.ToSlash(file.Path))
		}
		if jsImporterExtension(ext) {
			jsPaths = append(jsPaths, filepath.ToSlash(file.Path))
		}
		if ext == ".py" {
			pyPaths = append(pyPaths, filepath.ToSlash(file.Path))
		}
		if jvmLikeExtension(ext) {
			jvmPaths = append(jvmPaths, filepath.ToSlash(file.Path))
		}
		if ext == ".cs" {
			csharpPaths = append(csharpPaths, filepath.ToSlash(file.Path))
		}
		if ext == ".php" {
			phpPaths = append(phpPaths, filepath.ToSlash(file.Path))
		}
		if ext == ".rs" {
			rustPaths = append(rustPaths, filepath.ToSlash(file.Path))
		}
		if filepath.Base(file.Path) == "Cargo.toml" {
			cargoPaths = append(cargoPaths, filepath.ToSlash(file.Path))
		}
	}
	// Every go.mod in the tree, not just the root one: a nested module re-roots
	// the import paths of everything beneath it, and code inside it importing its
	// own sibling packages is importing REPOSITORY source, not a dependency.
	// go.mod carries no supported extension, so it is not among `files`; the
	// manifests are found by walking each Go file's ancestor directories, the
	// same way Rust crates are located from .rs paths.
	moduleRoots := []goModuleRoot{}
	if resolver.goModule != "" {
		moduleRoots = append(moduleRoots, goModuleRoot{Dir: "", Path: resolver.goModule})
	}
	for _, modPath := range inferGoModulesFromGoPaths(goPaths, readContent) {
		dir := normalizeRepoDir(filepath.Dir(modPath))
		if dir == "" {
			continue // the root module is already recorded from readContent("go.mod")
		}
		content, ok := readContent(modPath)
		if !ok {
			continue
		}
		if modulePath := parseGoModulePath(content); modulePath != "" {
			moduleRoots = append(moduleRoots, goModuleRoot{Dir: dir, Path: modulePath})
		}
	}
	resolver.goModules = newGoModuleIndex(moduleRoots)
	cargoPaths = append(cargoPaths, inferCargoManifestsFromRustPaths(rustPaths, readContent)...)
	cargoPaths = uniqueStrings(cargoPaths)
	sort.Slice(goPaths, func(i, j int) bool {
		leftTest := goImportTestFile(goPaths[i])
		rightTest := goImportTestFile(goPaths[j])
		if leftTest != rightTest {
			return !leftTest
		}
		leftNative, rightNative := strings.HasSuffix(goPaths[i], ".go"), strings.HasSuffix(goPaths[j], ".go")
		if leftNative != rightNative {
			return leftNative
		}
		return goPaths[i] < goPaths[j]
	})
	if stopped(stop) {
		return resolver
	}
	if resolver.goModule != "" {
		for i, path := range goPaths {
			if i%stopPollStride == 0 && stopped(stop) {
				return resolver
			}
			dir := filepath.ToSlash(filepath.Dir(path))
			importPath := resolver.goModule
			if dir != "." {
				importPath += "/" + dir
			}
			if _, exists := resolver.goPackages[importPath]; !exists {
				resolver.goPackages[importPath] = path
			}
		}
	}
	sortModulePaths(jsPaths)
	for i, path := range jsPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		key := strings.TrimSuffix(path, filepath.Ext(path))
		if isVuePath(path) {
			// Components are imported with their extension (`@/views/X.vue`),
			// so they keep it as their key: `X.vue` and a sibling `X.ts` must not
			// compete for the extensionless `X`.
			key = path
		}
		if _, exists := resolver.jsModuleFiles[key]; !exists {
			resolver.jsModuleFiles[key] = path
		}
		if strings.HasSuffix(key, "/index") {
			dir := strings.TrimSuffix(key, "/index")
			if dir != "" {
				if _, exists := resolver.jsModuleFiles[dir]; !exists {
					resolver.jsModuleFiles[dir] = path
				}
			}
		}
	}
	// Registration prefers native files. Explicit TypeScript targets use
	// binary search and need lexical order across all suffixes.
	aliases := configuredAliases()
	if len(aliases.targets) > 0 {
		sort.Strings(jsPaths)
	}
	resolver.jsPaths = jsPaths
	sortModulePaths(pyPaths)
	resolver.pythonSourceRoots = normalizePythonSourceRoots(append(resolver.pythonSourceRoots, inferPythonSourceRoots(pyPaths)...))
	pyFileSet := map[string]bool{}
	for _, path := range pyPaths {
		pyFileSet[path] = true
		if aliases.importAlias(path) == ".py" {
			if resolver.pythonAliases == nil {
				resolver.pythonAliases = make(map[string]string)
			}
			stem := strings.TrimSuffix(path, filepath.Ext(path))
			if resolver.pythonAliases[stem] == "" {
				resolver.pythonAliases[stem] = path
			}
		}
	}
	for i, path := range pyPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		for _, key := range pythonModuleKeysForPath(path, resolver.pythonSourceRoots, pyFileSet) {
			if _, exists := resolver.pythonModules[key.Module]; !exists {
				resolver.pythonModules[key.Module] = path
				if key.Namespace {
					resolver.pythonNamespaces[key.Module] = true
				}
			}
		}
		for _, key := range pythonPackageDirModuleKeysForPath(path, resolver.pythonPackageDirs, pyFileSet) {
			if _, exists := resolver.pythonModules[key.Module]; !exists {
				resolver.pythonModules[key.Module] = path
				if key.Namespace {
					resolver.pythonNamespaces[key.Module] = true
				}
			}
		}
	}
	sort.Strings(jvmPaths)
	for i, path := range jvmPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		if qualifiedName := jvmQualifiedTypeName(path, content); qualifiedName != "" {
			resolver.addJVMType(qualifiedName, path, "jvm_package_import")
			for _, prefix := range resolver.jvmPackagePrefixes {
				if qualifiedName == prefix || strings.HasPrefix(qualifiedName, prefix+".") {
					continue
				}
				resolver.addJVMType(prefix+"."+qualifiedName, path, "jvm_manifest_package_import")
			}
		}
	}
	sort.Strings(csharpPaths)
	for i, path := range csharpPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		namespace := csharpNamespaceName(content)
		if namespace == "" {
			continue
		}
		resolver.addCSharpNamespace(namespace, path, "csharp_namespace_import")
		for _, prefix := range resolver.csharpPrefixes {
			if namespace == prefix || strings.HasPrefix(namespace, prefix+".") {
				continue
			}
			resolver.addCSharpNamespace(prefix+"."+namespace, path, "csharp_csproj_namespace_import")
		}
	}
	sort.Strings(phpPaths)
	for i, path := range phpPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		for _, qualifiedName := range phpQualifiedTypeNames(content) {
			resolver.addPHPType(qualifiedName, path, "php_namespace_import")
			for _, prefix := range resolver.phpPSR4Prefixes {
				if !phpPathUnderAnyDir(path, prefix.Dirs) {
					continue
				}
				if phpClassNameHasPrefix(qualifiedName, prefix.Prefix) {
					continue
				}
				resolver.addPHPType(prefix.Prefix+qualifiedName, path, "composer_psr4_import")
			}
		}
	}
	// Build per-crate src roots from every Cargo.toml [package] (Cargo workspaces
	// put crates under <crate>/src/, not ./src/). Longest dir first for nearest-match.
	for i, cp := range cargoPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		content, ok := readContent(cp)
		if !ok {
			continue
		}
		name := normalizeRustCrateName(parseCargoPackageName(content))
		if name == "" {
			continue
		}
		srcDir := cargoRustSourceRootDir(cp, content)
		resolver.rustSrcRoots = append(resolver.rustSrcRoots, rustSrcRoot{dir: srcDir, crate: name})
		resolver.rustCrateNames[name] = true
	}
	sort.Slice(resolver.rustSrcRoots, func(i, j int) bool {
		return len(resolver.rustSrcRoots[i].dir) > len(resolver.rustSrcRoots[j].dir)
	})
	if resolver.rustCrateName != "" {
		resolver.rustCrateNames[resolver.rustCrateName] = true
	}
	for _, sr := range resolver.rustSrcRoots {
		for _, rootFile := range []string{sr.dir + "/lib.rs", sr.dir + "/main.rs", sr.dir + "/mod.rs"} {
			if _, ok := readContent(rootFile); ok {
				rustPaths = append(rustPaths, rootFile)
			}
		}
	}
	rustPaths = uniqueStrings(rustPaths)
	sort.Strings(rustPaths)
	for i, path := range rustPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		for _, module := range resolver.rustModuleKeysForPath(path) {
			if _, exists := resolver.rustModules[module]; !exists {
				resolver.rustModules[module] = path
			}
		}
	}
	for i, path := range rustPaths {
		if i%stopPollStride == 0 && stopped(stop) {
			return resolver
		}
		content, ok := readContent(path)
		if !ok {
			continue
		}
		for _, alias := range resolver.rustAliasesForFile(path, content) {
			if alias.From != "" && alias.To != "" {
				resolver.rustAliases[alias.From] = alias.To
			}
		}
	}
	return resolver
}

func (resolver manifestImportResolver) addJVMType(qualifiedName, path, evidenceKind string) {
	if _, exists := resolver.jvmTypes[qualifiedName]; exists {
		return
	}
	resolver.jvmTypes[qualifiedName] = path
	resolver.jvmTypeEvidence[qualifiedName] = evidenceKind
}

func (resolver manifestImportResolver) addCSharpNamespace(namespace, path, evidenceKind string) {
	namespace = normalizeCSharpNamespace(namespace)
	if namespace == "" {
		return
	}
	if existing, exists := resolver.csharpNamespaces[namespace]; exists {
		if existing != path {
			resolver.csharpAmbiguous[namespace] = true
		}
		return
	}
	resolver.csharpNamespaces[namespace] = path
	resolver.csharpEvidence[namespace] = evidenceKind
}

func (resolver manifestImportResolver) addPHPType(qualifiedName, path, evidenceKind string) {
	qualifiedName = normalizePHPClassName(qualifiedName)
	if qualifiedName == "" {
		return
	}
	if existing, exists := resolver.phpTypes[qualifiedName]; exists {
		if existing != path {
			resolver.phpTypeAmbiguous[qualifiedName] = true
		}
		return
	}
	resolver.phpTypes[qualifiedName] = path
	resolver.phpTypeEvidence[qualifiedName] = evidenceKind
}

func parseGoModulePath(content string) string {
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" || strings.HasPrefix(line, "//") {
			continue
		}
		if strings.HasPrefix(line, "module ") {
			return strings.Trim(strings.TrimSpace(strings.TrimPrefix(line, "module ")), `"`)
		}
	}
	return ""
}

func parsePackageJSONName(content string) string {
	var data struct {
		Name string `json:"name"`
	}
	if err := json.Unmarshal([]byte(content), &data); err != nil {
		return ""
	}
	return strings.TrimSpace(data.Name)
}

func parsePackageJSONTargets(content, field string) map[string]string {
	var data map[string]any
	if err := json.Unmarshal([]byte(content), &data); err != nil {
		return map[string]string{}
	}
	raw, ok := data[field]
	if !ok {
		return map[string]string{}
	}
	out := map[string]string{}
	if entries, ok := raw.(map[string]any); ok {
		if packageJSONTargetObjectIsEntryMap(field, entries) {
			for key, value := range entries {
				key = strings.TrimSpace(key)
				if key == "" {
					continue
				}
				if target := jsManifestTarget(value); target != "" {
					out[key] = target
				}
			}
			return out
		}
		if field == "exports" {
			if target := jsManifestTarget(entries); target != "" {
				out["."] = target
			}
		}
		return out
	}
	if field == "exports" {
		if target := jsManifestTarget(raw); target != "" {
			out["."] = target
		}
	}
	return out
}

func packageJSONTargetObjectIsEntryMap(field string, entries map[string]any) bool {
	switch field {
	case "imports":
		return true
	case "exports":
		for key := range entries {
			if strings.HasPrefix(strings.TrimSpace(key), ".") {
				return true
			}
		}
	}
	return false
}

func parseJSImportMapTargets(content string) map[string]string {
	var data struct {
		Imports map[string]any `json:"imports"`
	}
	if err := json.Unmarshal([]byte(stripJSONLineComments(content)), &data); err != nil {
		return map[string]string{}
	}
	out := map[string]string{}
	for key, value := range data.Imports {
		key = strings.TrimSpace(key)
		if key == "" {
			continue
		}
		if target := jsManifestTarget(value); target != "" {
			out[key] = target
		}
	}
	return out
}

func parseJSImportMapScopes(content string) []jsImportMapScope {
	var data struct {
		Scopes map[string]map[string]any `json:"scopes"`
	}
	if err := json.Unmarshal([]byte(stripJSONLineComments(content)), &data); err != nil {
		return nil
	}
	var scopes []jsImportMapScope
	for rawPrefix, imports := range data.Scopes {
		prefix := normalizeJSImportMapScope(rawPrefix)
		if prefix == "" {
			continue
		}
		targets := map[string]string{}
		for key, value := range imports {
			key = strings.TrimSpace(key)
			if key == "" {
				continue
			}
			if target := jsManifestTarget(value); target != "" {
				targets[key] = target
			}
		}
		if len(targets) == 0 {
			continue
		}
		scopes = append(scopes, jsImportMapScope{Prefix: prefix, Targets: targets})
	}
	sort.Slice(scopes, func(i, j int) bool {
		if len(scopes[i].Prefix) == len(scopes[j].Prefix) {
			return scopes[i].Prefix < scopes[j].Prefix
		}
		return len(scopes[i].Prefix) > len(scopes[j].Prefix)
	})
	return scopes
}

func normalizeJSImportMapScope(scope string) string {
	scope = strings.TrimSpace(filepath.ToSlash(scope))
	scope = strings.TrimPrefix(scope, "./")
	scope = strings.TrimPrefix(scope, "/")
	scope = strings.Trim(scope, "/")
	if scope == "" {
		return ""
	}
	return scope + "/"
}

func jsManifestTarget(value any) string {
	switch v := value.(type) {
	case string:
		return strings.TrimSpace(v)
	case []any:
		for _, item := range v {
			if target := jsManifestTarget(item); target != "" {
				return target
			}
		}
	case map[string]any:
		for _, key := range []string{"import", "module", "browser", "default", "types", "require"} {
			if target := jsManifestTarget(v[key]); target != "" {
				return target
			}
		}
		keys := make([]string, 0, len(v))
		for key := range v {
			keys = append(keys, key)
		}
		sort.Strings(keys)
		for _, key := range keys {
			if target := jsManifestTarget(v[key]); target != "" {
				return target
			}
		}
	}
	return ""
}

// tsConfigs walks local configs in decreasing precedence. A stack visits
// the child first, then the last parent and its ancestors before earlier
// parents. Visiting a path once handles cycles and shared ancestors. Only
// root alias tests use it. visitTSConfigInputs supplies the
// configs the Rust engine and worktree verification depend on.
func tsConfigs(readContent contentReader) iter.Seq2[string, string] {
	return func(yield func(string, string) bool) {
		seen := map[string]bool{}
		stack := []string{"tsconfig.json"}
		for len(stack) > 0 {
			path := stack[len(stack)-1]
			stack = stack[:len(stack)-1]
			if seen[path] {
				continue
			}
			seen[path] = true
			content, ok := readContent(path)
			if !ok {
				// JS projects use the same paths and extends rules. Prefer
				// the TypeScript project when both root configs exist.
				if path == "tsconfig.json" {
					stack = append(stack, "jsconfig.json")
				}
				// Try the literal path first. A dotted name such as
				// tsconfig.base can still omit the .json extension.
				if !strings.HasSuffix(path, ".json") {
					stack = append(stack, path+".json")
				}
				continue
			}
			if !yield(path, content) {
				return
			}
			var cfg struct {
				Extends any `json:"extends"`
			}
			if json.Unmarshal([]byte(stripJSONLineComments(content)), &cfg) != nil {
				continue
			}
			parents, ok := cfg.Extends.([]any)
			if !ok {
				parents = []any{cfg.Extends}
			}
			for _, parent := range parents {
				spec, _ := parent.(string)
				if next, ok := resolveTSConfigExtendsPath(path, spec); ok {
					stack = append(stack, next)
				}
			}
		}
	}
}

func tsConfigImports(readContent contentReader) ([]tsPathMapping, []string, string) {
	var root string
	type mapping struct {
		dir     string
		targets []any
	}
	byPattern := map[string]mapping{}
	var baseURLs []string
	for path, content := range tsConfigs(readContent) {
		if root == "" {
			root = path
		}
		var cfg struct {
			CompilerOptions struct {
				BaseURL any `json:"baseUrl"`
				Paths   any `json:"paths"`
			} `json:"compilerOptions"`
		}
		if json.Unmarshal([]byte(stripJSONLineComments(content)), &cfg) != nil {
			continue
		}
		dir := filepath.Dir(path)
		if value, ok := cfg.CompilerOptions.BaseURL.(string); ok && baseURLs == nil {
			// An explicit empty baseUrl means the declaring config's directory.
			if value == "" {
				value = "."
			}
			baseURLs = []string{normalizeTSConfigRelativePath(value, dir)}
		}
		// Ignore malformed entries independently, as the Rust resolver does.
		paths, _ := cfg.CompilerOptions.Paths.(map[string]any)
		// Match the Rust resolver's sorted JSON keys when two keys trim to the same pattern.
		for _, key := range sortedKeysOf(paths) {
			pattern := strings.TrimSpace(key)
			targets, _ := paths[key].([]any)
			if _, exists := byPattern[pattern]; !exists && pattern != "" && len(targets) > 0 {
				byPattern[pattern] = mapping{dir, targets}
			}
		}
	}
	// The effective baseUrl can come from a different config than paths.
	// Without baseUrl each pattern stays relative to its declaring config.
	var mappings []tsPathMapping
	for _, pattern := range sortedKeysOf(byPattern) {
		m := byPattern[pattern]
		if baseURLs != nil {
			m.dir = baseURLs[0]
		}
		var targets []string
		for _, value := range m.targets {
			raw, ok := value.(string)
			if !ok {
				continue
			}
			if target := normalizeTSConfigRelativePath(raw, m.dir); target != "" {
				targets = append(targets, target)
			}
		}
		if len(targets) > 0 {
			mappings = append(mappings, tsPathMapping{Pattern: pattern, Targets: targets})
		}
	}
	return mappings, baseURLs, root
}

func resolveTSConfigExtendsPath(currentPath, spec string) (string, bool) {
	spec = strings.Trim(strings.TrimSpace(spec), `"'`)
	if spec == "" || !(strings.HasPrefix(spec, "./") || strings.HasPrefix(spec, "../")) {
		return "", false
	}
	baseDir := filepath.Dir(filepath.ToSlash(currentPath))
	if baseDir == "." {
		baseDir = ""
	}
	resolved := filepath.ToSlash(filepath.Clean(filepath.Join(baseDir, spec)))
	if strings.HasPrefix(resolved, "../") || resolved == ".." {
		return "", false
	}
	return strings.TrimPrefix(resolved, "./"), true
}

func normalizeTSConfigRelativePath(target, configDir string) string {
	target = strings.TrimSpace(filepath.ToSlash(target))
	if target == "" {
		return ""
	}
	if strings.HasPrefix(target, "/") {
		return strings.TrimPrefix(target, "/")
	}
	configDir = strings.TrimSpace(filepath.ToSlash(configDir))
	if configDir == "." {
		configDir = ""
	}
	configDir = strings.Trim(configDir, "/")
	resolved := filepath.ToSlash(filepath.Clean(filepath.Join(configDir, target)))
	if resolved == "." {
		return ""
	}
	if resolved == ".." || strings.HasPrefix(resolved, "../") {
		return ""
	}
	return strings.TrimPrefix(resolved, "./")
}

func parsePyProjectName(content string) string {
	inProject := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(stripTOMLComment(scanner.Text()))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inProject = line == "[project]"
			continue
		}
		if inProject && strings.HasPrefix(line, "name") {
			if name, ok := parseSimpleConfigValue(line); ok {
				return name
			}
		}
	}
	return ""
}

func parsePyProjectPythonSourceRoots(content string) []string {
	inSetuptools := false
	inSetuptoolsFind := false
	inSetuptoolsPackageDir := false
	var roots []string
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(stripTOMLComment(scanner.Text()))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inSetuptools = line == "[tool.setuptools]"
			inSetuptoolsFind = line == "[tool.setuptools.packages.find]"
			inSetuptoolsPackageDir = line == "[tool.setuptools.package-dir]" || line == "[tool.setuptools.package_dir]"
			continue
		}
		if inSetuptoolsFind && strings.HasPrefix(line, "where") {
			roots = append(roots, parsePythonSourceRootValues(line)...)
		}
		if inSetuptools && (strings.HasPrefix(line, "package-dir") || strings.HasPrefix(line, "package_dir")) {
			roots = append(roots, parsePyProjectPackageDirRoots(line)...)
		}
		if inSetuptoolsPackageDir {
			roots = append(roots, parsePythonPackageDirRootMapping(line)...)
		}
	}
	return normalizePythonSourceRoots(roots)
}

func parsePyProjectPythonPackageDirs(content string) []pythonPackageDirMapping {
	inSetuptools := false
	inSetuptoolsPackageDir := false
	var mappings []pythonPackageDirMapping
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(stripTOMLComment(scanner.Text()))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inSetuptools = line == "[tool.setuptools]"
			inSetuptoolsPackageDir = line == "[tool.setuptools.package-dir]" || line == "[tool.setuptools.package_dir]"
			continue
		}
		if inSetuptools && (strings.HasPrefix(line, "package-dir") || strings.HasPrefix(line, "package_dir")) {
			mappings = append(mappings, parsePyProjectPackageDirMappings(line)...)
		}
		if inSetuptoolsPackageDir {
			mappings = append(mappings, parsePythonPackageDirMapping(line)...)
		}
	}
	return normalizePythonPackageDirMappings(mappings)
}

func parseSetupCFGName(content string) string {
	inMetadata := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" || strings.HasPrefix(line, "#") || strings.HasPrefix(line, ";") {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inMetadata = strings.EqualFold(line, "[metadata]")
			continue
		}
		if inMetadata && strings.HasPrefix(strings.ToLower(line), "name") {
			if name, ok := parseSimpleConfigValue(line); ok {
				return name
			}
		}
	}
	return ""
}

func parseSetupCFGPythonSourceRoots(content string) []string {
	inOptions := false
	inFind := false
	inPackageDirSection := false
	inPackageDirContinuation := false
	var roots []string
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		rawLine := scanner.Text()
		line := strings.TrimSpace(rawLine)
		if line == "" || strings.HasPrefix(line, "#") || strings.HasPrefix(line, ";") {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inOptions = strings.EqualFold(line, "[options]")
			inFind = strings.EqualFold(line, "[options.packages.find]")
			inPackageDirSection = strings.EqualFold(line, "[options.package_dir]") || strings.EqualFold(line, "[options.package-dir]")
			inPackageDirContinuation = false
			continue
		}
		if inFind && strings.HasPrefix(strings.ToLower(line), "where") {
			roots = append(roots, parsePythonSourceRootValues(line)...)
		}
		if inOptions && strings.HasPrefix(strings.ToLower(line), "package_dir") {
			value := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line[len("package_dir"):]), "="))
			if value != "" {
				roots = append(roots, strings.Trim(value, `"'`))
			}
			inPackageDirContinuation = value == ""
			continue
		}
		if inPackageDirSection || inPackageDirContinuation {
			roots = append(roots, parsePythonPackageDirRootMapping(line)...)
		}
	}
	return normalizePythonSourceRoots(roots)
}

func parseSetupCFGPythonPackageDirs(content string) []pythonPackageDirMapping {
	inOptions := false
	inPackageDirSection := false
	inPackageDirContinuation := false
	var mappings []pythonPackageDirMapping
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if line == "" || strings.HasPrefix(line, "#") || strings.HasPrefix(line, ";") {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inOptions = strings.EqualFold(line, "[options]")
			inPackageDirSection = strings.EqualFold(line, "[options.package_dir]") || strings.EqualFold(line, "[options.package-dir]")
			inPackageDirContinuation = false
			continue
		}
		if inOptions && strings.HasPrefix(strings.ToLower(line), "package_dir") {
			value := strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(line[len("package_dir"):]), "="))
			if value != "" {
				mappings = append(mappings, pythonPackageDirMapping{Dir: strings.Trim(value, `"'`)})
			}
			inPackageDirContinuation = value == ""
			continue
		}
		if inPackageDirSection || inPackageDirContinuation {
			mappings = append(mappings, parsePythonPackageDirMapping(line)...)
		}
	}
	return normalizePythonPackageDirMappings(mappings)
}

func parsePyProjectPackageDirRoots(line string) []string {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 {
		return nil
	}
	value := strings.TrimSpace(parts[1])
	if strings.HasPrefix(value, "{") {
		return regexpPackageDirRootValues(value)
	}
	value = strings.Trim(value, `"'`)
	if value == "" {
		return nil
	}
	return []string{value}
}

var parsePyProjectPackageDirMappingsRe = regexp.MustCompile(`(?m)["']([^"']*)["']\s*=\s*["']([^"']+)["']`)

func parsePyProjectPackageDirMappings(line string) []pythonPackageDirMapping {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 {
		return nil
	}
	value := strings.TrimSpace(parts[1])
	if !strings.HasPrefix(value, "{") {
		return []pythonPackageDirMapping{{Dir: strings.Trim(value, `"'`)}}
	}
	var mappings []pythonPackageDirMapping
	for _, match := range parsePyProjectPackageDirMappingsRe.FindAllStringSubmatch(value, -1) {
		if len(match) == 3 {
			mappings = append(mappings, pythonPackageDirMapping{Package: match[1], Dir: match[2]})
		}
	}
	return mappings
}

var regexpPackageDirRootValuesRe = regexp.MustCompile(`(?m)(?:""|'')\s*=\s*["']([^"']+)["']`)

func regexpPackageDirRootValues(value string) []string {
	var roots []string
	for _, match := range regexpPackageDirRootValuesRe.FindAllStringSubmatch(value, -1) {
		if len(match) == 2 && strings.TrimSpace(match[1]) != "" {
			roots = append(roots, match[1])
		}
	}
	return roots
}

func parsePythonPackageDirRootMapping(line string) []string {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 || strings.TrimSpace(parts[0]) != "" {
		return nil
	}
	value := strings.Trim(strings.TrimSpace(parts[1]), `"'`)
	if value == "" {
		return nil
	}
	return []string{value}
}

func parsePythonPackageDirMapping(line string) []pythonPackageDirMapping {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 {
		return nil
	}
	pkg := strings.Trim(strings.TrimSpace(parts[0]), `"'`)
	dir := strings.Trim(strings.TrimSpace(parts[1]), `"'`)
	if dir == "" {
		return nil
	}
	return []pythonPackageDirMapping{{Package: pkg, Dir: dir}}
}

func normalizePythonPackageDirMappings(mappings []pythonPackageDirMapping) []pythonPackageDirMapping {
	seen := map[string]bool{}
	var out []pythonPackageDirMapping
	for _, mapping := range mappings {
		pkg := strings.Trim(strings.ReplaceAll(strings.TrimSpace(mapping.Package), "/", "."), ".")
		dir := strings.Trim(filepath.ToSlash(strings.TrimSpace(mapping.Dir)), "/")
		if dir == "" {
			continue
		}
		key := pkg + "\x00" + dir
		if seen[key] {
			continue
		}
		seen[key] = true
		out = append(out, pythonPackageDirMapping{Package: pkg, Dir: dir})
	}
	sort.Slice(out, func(i, j int) bool {
		if len(out[i].Dir) == len(out[j].Dir) {
			if out[i].Dir == out[j].Dir {
				return out[i].Package < out[j].Package
			}
			return out[i].Dir < out[j].Dir
		}
		return len(out[i].Dir) > len(out[j].Dir)
	})
	return out
}

func parseCargoPackageName(content string) string {
	inPackage := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(stripTOMLComment(scanner.Text()))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inPackage = line == "[package]"
			continue
		}
		if inPackage && strings.HasPrefix(strings.ToLower(line), "name") {
			if name, ok := parseSimpleConfigValue(line); ok {
				return name
			}
		}
	}
	return ""
}

func parseCargoLibPath(content string) string {
	inLib := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(stripTOMLComment(scanner.Text()))
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "[") && strings.HasSuffix(line, "]") {
			inLib = line == "[lib]"
			continue
		}
		if inLib && strings.HasPrefix(strings.ToLower(line), "path") {
			if path, ok := parseSimpleConfigKeyValue(line, "path"); ok {
				return filepath.ToSlash(path)
			}
		}
	}
	return ""
}

func cargoRustSourceRootDir(cargoPath, content string) string {
	dir := filepath.ToSlash(filepath.Dir(cargoPath))
	if libPath := parseCargoLibPath(content); libPath != "" {
		root := filepath.ToSlash(filepath.Dir(filepath.Join(dir, libPath)))
		if root == "." {
			return ""
		}
		return root
	}
	if dir == "." || dir == "" {
		return "src"
	}
	return dir + "/src"
}

// inferGoModulesFromGoPaths returns every go.mod that governs at least one Go
// file, found by walking each file's ancestor directories to the repository
// root. Mirrors inferCargoManifestsFromRustPaths: a manifest with no supported
// extension never reaches the file list, so it has to be looked up by path.
func inferGoModulesFromGoPaths(goPaths []string, readContent contentReader) []string {
	seen := map[string]bool{}
	var out []string
	for _, path := range goPaths {
		dir := filepath.ToSlash(filepath.Dir(path))
		for {
			candidate := "go.mod"
			if dir != "." && dir != "" {
				candidate = dir + "/go.mod"
			}
			if !seen[candidate] {
				seen[candidate] = true
				if _, ok := readContent(candidate); ok {
					out = append(out, candidate)
				}
			}
			if dir == "." || dir == "" {
				break
			}
			parent := filepath.ToSlash(filepath.Dir(dir))
			if parent == dir {
				break
			}
			dir = parent
		}
	}
	sort.Strings(out)
	return out
}

func inferCargoManifestsFromRustPaths(rustPaths []string, readContent contentReader) []string {
	seen := map[string]bool{}
	var out []string
	for _, path := range rustPaths {
		dir := filepath.ToSlash(filepath.Dir(path))
		for {
			candidate := "Cargo.toml"
			if dir != "." && dir != "" {
				candidate = dir + "/Cargo.toml"
			}
			if !seen[candidate] {
				if _, ok := readContent(candidate); ok {
					seen[candidate] = true
					out = append(out, candidate)
				}
			}
			if dir == "." || dir == "" {
				break
			}
			parent := filepath.ToSlash(filepath.Dir(dir))
			if parent == dir {
				break
			}
			dir = parent
		}
	}
	sort.Strings(out)
	return out
}

func parseSimpleConfigValue(line string) (string, bool) {
	return parseSimpleConfigKeyValue(line, "name")
}

func parseSimpleConfigKeyValue(line, key string) (string, bool) {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 || strings.ToLower(strings.TrimSpace(parts[0])) != strings.ToLower(key) {
		return "", false
	}
	value := strings.TrimSpace(parts[1])
	value = strings.Trim(value, `"'`)
	return strings.TrimSpace(value), strings.TrimSpace(value) != ""
}

func stripTOMLComment(line string) string {
	inString := false
	escaped := false
	for i := 0; i < len(line); i++ {
		ch := line[i]
		if escaped {
			escaped = false
			continue
		}
		if ch == '\\' && inString {
			escaped = true
			continue
		}
		if ch == '"' || ch == '\'' {
			inString = !inString
			continue
		}
		if !inString && ch == '#' {
			return line[:i]
		}
	}
	return line
}

func stripJSONLineComments(content string) string {
	var b strings.Builder
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := scanner.Text()
		inString := false
		escaped := false
		for i := 0; i < len(line)-1; i++ {
			ch := line[i]
			if escaped {
				escaped = false
				continue
			}
			if ch == '\\' && inString {
				escaped = true
				continue
			}
			if ch == '"' {
				inString = !inString
				continue
			}
			if !inString && ch == '/' && line[i+1] == '/' {
				line = line[:i]
				break
			}
		}
		b.WriteString(line)
		b.WriteByte('\n')
	}
	return b.String()
}

func (resolver manifestImportResolver) resolve(importingPath, spec string) (manifestImportResolution, bool) {
	ext := importExtension(importingPath)
	if ext == ".go" {
		return resolver.resolveGoImport(importingPath, spec)
	}
	if jsImporterExtension(ext) {
		return resolver.resolveJSImport(importingPath, spec)
	}
	if ext == ".py" {
		return resolver.resolvePythonImport(importingPath, spec)
	}
	if jvmLikeExtension(ext) {
		return resolver.resolveJVMImport(importingPath, spec)
	}
	if ext == ".cs" {
		return resolver.resolveCSharpImport(importingPath, spec)
	}
	if ext == ".php" {
		return resolver.resolvePHPImport(importingPath, spec)
	}
	if ext == ".rs" {
		return resolver.resolveRustImport(importingPath, spec)
	}
	return manifestImportResolution{}, false
}

func (resolver manifestImportResolver) resolveGoImport(importingPath, spec string) (manifestImportResolution, bool) {
	if importExtension(importingPath) != ".go" {
		return manifestImportResolution{}, false
	}
	spec = strings.TrimSpace(spec)
	if spec == "" || resolver.goModule == "" || (spec != resolver.goModule && !strings.HasPrefix(spec, resolver.goModule+"/")) {
		return manifestImportResolution{}, false
	}
	path, ok := resolver.goPackages[spec]
	if !ok || path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   0.93,
		Scope:        "module",
		Reason:       "Go module import resolved through go.mod",
		EvidenceKind: "go_mod_import",
	}, true
}

func (resolver manifestImportResolver) resolveJSImport(importingPath, spec string) (manifestImportResolution, bool) {
	spec = strings.TrimSpace(spec)
	// Local lookup already exhausted native extensions and index files.
	if strings.HasPrefix(spec, "./") || strings.HasPrefix(spec, "../") {
		base := filepath.ToSlash(filepath.Join(filepath.Dir(importingPath), spec))
		if target := resolver.jsModuleFiles[base]; target != "" && configuredAliases().importAlias(target) != "" {
			return manifestImportResolution{Path: target, Confidence: 0.95, Scope: "module",
				Reason: "relative import resolved to local file", EvidenceKind: "import_statement"}, true
		}
		return manifestImportResolution{}, false
	}
	if spec == "" || strings.HasPrefix(spec, ".") {
		return manifestImportResolution{}, false
	}
	if resolver.jsPackageName != "" && (spec == resolver.jsPackageName || strings.HasPrefix(spec, resolver.jsPackageName+"/")) {
		exportKey := "."
		if spec != resolver.jsPackageName {
			exportKey = "./" + strings.TrimPrefix(strings.TrimPrefix(spec, resolver.jsPackageName), "/")
		}
		if targetModule, ok := resolver.resolveJSTargetMap(resolver.jsPackageExports, exportKey); ok {
			if path, resolved := resolver.resolveJSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
				return manifestImportResolution{
					Path:         path,
					Confidence:   0.92,
					Scope:        "module",
					Reason:       "JS/TS package export resolved through package.json exports",
					EvidenceKind: "package_exports_import",
				}, true
			}
		}
		module := strings.TrimPrefix(exportKey, "./")
		if module == "." || module == "" {
			module = "index"
		}
		if path, ok := resolver.resolveJSModulePath(module); ok && path != filepath.ToSlash(importingPath) {
			return manifestImportResolution{
				Path:         path,
				Confidence:   0.9,
				Scope:        "module",
				Reason:       "JS/TS package self-import resolved through package.json",
				EvidenceKind: "package_json_import",
			}, true
		}
	}
	if strings.HasPrefix(spec, "#") {
		if targetModule, ok := resolver.resolveJSTargetMap(resolver.jsPackageImports, spec); ok {
			if path, resolved := resolver.resolveJSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
				return manifestImportResolution{
					Path:         path,
					Confidence:   0.91,
					Scope:        "module",
					Reason:       "JS/TS package import alias resolved through package.json imports",
					EvidenceKind: "package_imports_import",
				}, true
			}
		}
	}
	if resolution, ok := resolver.resolveJSWorkspacePackageImport(importingPath, spec); ok {
		return resolution, true
	}
	if targetModule, ok := resolver.resolveScopedJSImportMap(importingPath, spec); ok {
		if path, resolved := resolver.resolveJSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
			return manifestImportResolution{
				Path:         path,
				Confidence:   0.9,
				Scope:        "module",
				Reason:       "JS/TS import resolved through scoped import map",
				EvidenceKind: "import_map_scoped_import",
			}, true
		}
	}
	if targetModule, ok := resolver.resolveJSTargetMap(resolver.jsImportMap, spec); ok {
		if path, resolved := resolver.resolveJSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
			return manifestImportResolution{
				Path:         path,
				Confidence:   0.89,
				Scope:        "module",
				Reason:       "JS/TS import resolved through import map",
				EvidenceKind: "import_map_import",
			}, true
		}
	}
	if mapping, wildcard := resolver.tsPathTargets(spec); mapping.Targets != nil {
		for _, target := range mapping.Targets {
			targetModule := strings.Replace(target, "*", wildcard, 1)
			if path, resolved := resolver.resolveTSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
				return manifestImportResolution{
					Path:         path,
					Confidence:   0.9,
					Scope:        "module",
					Reason:       "JS/TS path alias resolved through " + resolver.tsConfigName,
					EvidenceKind: "tsconfig_paths_import",
				}, true
			}
		}
	}
	for _, baseURL := range resolver.tsBaseURLDirs {
		targetModule := filepath.ToSlash(filepath.Join(baseURL, spec))
		if path, resolved := resolver.resolveTSModulePath(targetModule); resolved && path != filepath.ToSlash(importingPath) {
			return manifestImportResolution{
				Path:         path,
				Confidence:   0.88,
				Scope:        "module",
				Reason:       "JS/TS bare module import resolved through " + resolver.tsConfigName + " baseUrl",
				EvidenceKind: "tsconfig_baseurl_import",
			}, true
		}
	}
	return manifestImportResolution{}, false
}

// An explicit TypeScript source names a file. A stem lookup could instead
// return a sibling .js or an index file, or hide a missing target.
func (resolver manifestImportResolver) resolveTSModulePath(module string) (string, bool) {
	switch importExtension(module) {
	case ".ts", ".tsx":
		_, found := slices.BinarySearch(resolver.jsPaths, module)
		return module, found
	default:
		return resolver.resolveJSModulePath(module)
	}
}

func (resolver manifestImportResolver) resolveScopedJSImportMap(importingPath, spec string) (string, bool) {
	if len(resolver.jsImportMapScopes) == 0 {
		return "", false
	}
	importingPath = strings.Trim(strings.TrimSpace(filepath.ToSlash(importingPath)), "/")
	for _, scope := range resolver.jsImportMapScopes {
		if strings.HasPrefix(importingPath, scope.Prefix) {
			if target, ok := resolver.resolveJSTargetMap(scope.Targets, spec); ok {
				return target, true
			}
		}
	}
	return "", false
}

func (resolver manifestImportResolver) resolveJSWorkspacePackageImport(importingPath, spec string) (manifestImportResolution, bool) {
	if len(resolver.jsWorkspacePackages) == 0 {
		return manifestImportResolution{}, false
	}
	importingPath = filepath.ToSlash(importingPath)
	for _, pkg := range resolver.jsWorkspacePackages {
		if spec != pkg.Name && !strings.HasPrefix(spec, pkg.Name+"/") {
			continue
		}
		exportKey := "."
		if spec != pkg.Name {
			exportKey = "./" + strings.TrimPrefix(strings.TrimPrefix(spec, pkg.Name), "/")
		}
		if targetModule, ok := resolver.resolveJSTargetMap(pkg.Exports, exportKey); ok {
			if path, resolved := resolver.resolveJSWorkspacePackageModule(pkg, targetModule); resolved && path != importingPath {
				return manifestImportResolution{
					Path:         path,
					Confidence:   0.91,
					Scope:        "module",
					Reason:       "JS/TS workspace package export resolved through nested package.json",
					EvidenceKind: "package_workspace_exports_import",
				}, true
			}
		}
		module := strings.TrimPrefix(exportKey, "./")
		if module == "." || module == "" {
			module = "index"
		}
		if path, ok := resolver.resolveJSWorkspacePackageModule(pkg, module); ok && path != importingPath {
			return manifestImportResolution{
				Path:         path,
				Confidence:   0.89,
				Scope:        "module",
				Reason:       "JS/TS workspace package import resolved through nested package.json",
				EvidenceKind: "package_workspace_import",
			}, true
		}
	}
	return manifestImportResolution{}, false
}

func (resolver manifestImportResolver) resolveJSWorkspacePackageModule(pkg jsPackageRoot, module string) (string, bool) {
	module = strings.TrimPrefix(strings.TrimSpace(filepath.ToSlash(module)), "./")
	if module == "" {
		return "", false
	}
	if path, ok := resolver.resolveJSModulePath(filepath.ToSlash(filepath.Join(pkg.Root, module))); ok {
		return path, true
	}
	return resolver.resolveJSModulePath(filepath.ToSlash(filepath.Join(pkg.Root, "src", module)))
}

func (resolver manifestImportResolver) resolveJSTargetMap(targets map[string]string, spec string) (string, bool) {
	if len(targets) == 0 {
		return "", false
	}
	spec = filepath.ToSlash(strings.TrimSpace(spec))
	if target, ok := targets[spec]; ok && strings.TrimSpace(target) != "" {
		return target, true
	}
	keys := make([]string, 0, len(targets))
	for key := range targets {
		if strings.Contains(key, "*") || strings.HasSuffix(key, "/") {
			keys = append(keys, key)
		}
	}
	sort.Slice(keys, func(i, j int) bool {
		if len(keys[i]) == len(keys[j]) {
			return keys[i] < keys[j]
		}
		return len(keys[i]) > len(keys[j])
	})
	for _, key := range keys {
		target := strings.TrimSpace(targets[key])
		if target == "" {
			continue
		}
		if strings.Contains(key, "*") {
			if value, ok := applyJSWildcardTarget(key, target, spec); ok {
				return value, true
			}
			continue
		}
		if strings.HasSuffix(key, "/") && strings.HasPrefix(spec, key) {
			return filepath.ToSlash(target) + strings.TrimPrefix(spec, key), true
		}
	}
	return "", false
}

func applyJSWildcardTarget(pattern, target, spec string) (string, bool) {
	star := strings.Index(pattern, "*")
	if star < 0 {
		return "", false
	}
	prefix, suffix := pattern[:star], pattern[star+1:]
	if !strings.HasPrefix(spec, prefix) || !strings.HasSuffix(spec, suffix) {
		return "", false
	}
	wildcard := strings.TrimSuffix(strings.TrimPrefix(spec, prefix), suffix)
	if strings.Contains(target, "*") {
		return strings.Replace(filepath.ToSlash(target), "*", wildcard, 1), true
	}
	return target, true
}

func (resolver manifestImportResolver) resolveJSModulePath(module string) (string, bool) {
	module = strings.Trim(strings.TrimSpace(filepath.ToSlash(module)), "/")
	module = strings.TrimPrefix(module, "./")
	if module == "" {
		return "", false
	}
	if jsLikeExtension(filepath.Ext(module)) {
		module = strings.TrimSuffix(module, filepath.Ext(module))
	}
	if path, ok := resolver.jsModuleFiles[module]; ok {
		return path, true
	}
	// Components are keyed with their extension; an extensionless alias
	// (`@/components/Base`) reaches one as webpack's resolve.extensions does.
	if filepath.Ext(module) == "" {
		if path, ok := resolver.jsModuleFiles[module+".vue"]; ok {
			return path, true
		}
	}
	return "", false
}

// tsPathTargets picks the exact alias or the wildcard with the longest
// matching prefix. Only targets of the winning pattern are alternatives.
func (resolver manifestImportResolver) tsPathTargets(spec string) (tsPathMapping, string) {
	var best tsPathMapping
	var wildcard string
	longest := -1
	for _, mapping := range resolver.tsPathMappings {
		prefix, suffix, star := strings.Cut(mapping.Pattern, "*")
		if !star {
			if spec == mapping.Pattern {
				return mapping, ""
			}
			continue
		}
		if len(prefix) <= longest {
			continue
		}
		if rest, ok := strings.CutPrefix(spec, prefix); ok {
			if match, ok := strings.CutSuffix(rest, suffix); ok {
				longest, best, wildcard = len(prefix), mapping, match
			}
		}
	}
	return best, wildcard
}

func jsLikeExtension(ext string) bool {
	switch strings.ToLower(ext) {
	case ".js", ".jsx", ".ts", ".tsx":
		return true
	default:
		return false
	}
}

func (resolver manifestImportResolver) resolvePythonImport(importingPath, spec string) (manifestImportResolution, bool) {
	spec = strings.Trim(strings.TrimSpace(spec), ".")
	if spec == "" {
		return manifestImportResolution{}, false
	}
	path, ok := resolver.pythonModules[spec]
	if !ok {
		return manifestImportResolution{}, false
	}
	if path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	confidence := 0.88
	reason := "Python module import resolved through local module files"
	evidenceKind := "python_module_import"
	if resolver.pythonNamespaces[spec] {
		confidence = 0.89
		reason = "Python namespace package import resolved through discovered source roots"
		evidenceKind = "python_namespace_import"
	}
	for _, name := range resolver.pythonPackages {
		if spec == name || strings.HasPrefix(spec, name+".") {
			confidence = 0.9
			reason = "Python package import resolved through project metadata"
			evidenceKind = "python_project_import"
			break
		}
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   confidence,
		Scope:        "module",
		Reason:       reason,
		EvidenceKind: evidenceKind,
	}, true
}

type pythonModuleKey struct {
	Module    string
	Namespace bool
}

func pythonModuleKeysForPath(path string, sourceRoots []string, pyFileSet map[string]bool) []pythonModuleKey {
	path = filepath.ToSlash(path)
	withoutExt, ok := pythonImportStem(path)
	if !ok {
		return nil
	}
	if strings.HasSuffix(withoutExt, "/__init__") {
		withoutExt = strings.TrimSuffix(withoutExt, "/__init__")
	}
	var keys []pythonModuleKey
	seen := map[string]bool{}
	add := func(module string, namespace bool) {
		module = strings.Trim(strings.ReplaceAll(filepath.ToSlash(module), "/", "."), ".")
		if module != "" && !seen[module] {
			seen[module] = true
			keys = append(keys, pythonModuleKey{Module: module, Namespace: namespace})
		}
	}
	add(withoutExt, false)
	for _, root := range sourceRoots {
		root = strings.Trim(filepath.ToSlash(root), "/")
		if root == "" || !strings.HasPrefix(withoutExt, root+"/") {
			continue
		}
		add(strings.TrimPrefix(withoutExt, root+"/"), pythonPathUnderNamespaceRoot(path, root, pyFileSet))
	}
	return keys
}

func pythonPackageDirModuleKeysForPath(path string, mappings []pythonPackageDirMapping, pyFileSet map[string]bool) []pythonModuleKey {
	path = filepath.ToSlash(path)
	withoutExt, ok := pythonImportStem(path)
	if !ok || len(mappings) == 0 {
		return nil
	}
	if strings.HasSuffix(withoutExt, "/__init__") {
		withoutExt = strings.TrimSuffix(withoutExt, "/__init__")
	}
	var keys []pythonModuleKey
	seen := map[string]bool{}
	for _, mapping := range mappings {
		dir := strings.Trim(filepath.ToSlash(mapping.Dir), "/")
		if dir == "" || (withoutExt != dir && !strings.HasPrefix(withoutExt, dir+"/")) {
			continue
		}
		rel := strings.Trim(strings.TrimPrefix(withoutExt, dir), "/")
		module := strings.Trim(strings.ReplaceAll(filepath.ToSlash(rel), "/", "."), ".")
		if mapping.Package != "" {
			module = strings.Trim(mapping.Package+"."+module, ".")
		}
		if module == "" || seen[module] {
			continue
		}
		seen[module] = true
		keys = append(keys, pythonModuleKey{
			Module:    module,
			Namespace: pythonPackageDirUnderNamespaceRoot(path, mapping, pyFileSet),
		})
	}
	return keys
}

func pythonPackageDirUnderNamespaceRoot(path string, mapping pythonPackageDirMapping, pyFileSet map[string]bool) bool {
	dir := strings.Trim(filepath.ToSlash(mapping.Dir), "/")
	if dir == "" || mapping.Package == "" {
		return false
	}
	return !pyFileSet[dir+"/__init__.py"]
}

var parsePythonSourceRootValuesRe = regexp.MustCompile(`["']([^"']+)["']`)

func parsePythonSourceRootValues(line string) []string {
	parts := strings.SplitN(line, "=", 2)
	if len(parts) != 2 || !strings.EqualFold(strings.TrimSpace(parts[0]), "where") {
		return nil
	}
	value := strings.TrimSpace(parts[1])
	if value == "" {
		return nil
	}
	var roots []string
	if strings.HasPrefix(value, "[") {
		matches := parsePythonSourceRootValuesRe.FindAllStringSubmatch(value, -1)
		for _, match := range matches {
			roots = append(roots, match[1])
		}
		return roots
	}
	for _, part := range strings.Split(value, ",") {
		part = strings.Trim(strings.TrimSpace(part), `"'`)
		if part != "" {
			roots = append(roots, part)
		}
	}
	return roots
}

func normalizePythonSourceRoots(roots []string) []string {
	seen := map[string]bool{}
	var normalized []string
	for _, root := range roots {
		root = strings.Trim(filepath.ToSlash(strings.TrimSpace(root)), "/")
		if root == "" || root == "." || seen[root] {
			continue
		}
		seen[root] = true
		normalized = append(normalized, root)
	}
	sort.Slice(normalized, func(i, j int) bool {
		if len(normalized[i]) == len(normalized[j]) {
			return normalized[i] < normalized[j]
		}
		return len(normalized[i]) > len(normalized[j])
	})
	return normalized
}

func inferPythonSourceRoots(paths []string) []string {
	seen := map[string]bool{}
	var roots []string
	for _, path := range paths {
		parts := strings.Split(filepath.ToSlash(path), "/")
		for i, part := range parts {
			if part != "src" || i >= len(parts)-1 {
				continue
			}
			root := strings.Join(parts[:i+1], "/")
			if root != "" && !seen[root] {
				seen[root] = true
				roots = append(roots, root)
			}
		}
	}
	return normalizePythonSourceRoots(roots)
}

func pythonPathUnderNamespaceRoot(path, sourceRoot string, pyFileSet map[string]bool) bool {
	withoutRoot := strings.TrimPrefix(filepath.ToSlash(path), strings.Trim(filepath.ToSlash(sourceRoot), "/")+"/")
	parts := strings.Split(withoutRoot, "/")
	if len(parts) < 2 || parts[0] == "" {
		return false
	}
	return !pyFileSet[strings.Trim(filepath.ToSlash(sourceRoot), "/")+"/"+parts[0]+"/__init__.py"]
}

func normalizePythonPackageNames(names []string) []string {
	seen := map[string]bool{}
	var normalized []string
	for _, name := range names {
		name = strings.TrimSpace(strings.ToLower(name))
		if name == "" {
			continue
		}
		name = strings.ReplaceAll(name, "-", "_")
		if !seen[name] {
			seen[name] = true
			normalized = append(normalized, name)
		}
	}
	sort.Strings(normalized)
	return normalized
}

func (resolver manifestImportResolver) resolveCSharpImport(importingPath, spec string) (manifestImportResolution, bool) {
	spec = normalizeCSharpNamespace(spec)
	if spec == "" || resolver.csharpAmbiguous[spec] {
		return manifestImportResolution{}, false
	}
	path, ok := resolver.csharpNamespaces[spec]
	if !ok || path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	evidenceKind := resolver.csharpEvidence[spec]
	if evidenceKind == "" {
		evidenceKind = "csharp_namespace_import"
	}
	confidence := 0.86
	reason := "C# namespace import resolved through local namespace"
	if evidenceKind == "csharp_csproj_namespace_import" {
		confidence = 0.87
		reason = "C# namespace import resolved through .csproj root namespace"
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   confidence,
		Scope:        "module",
		Reason:       reason,
		EvidenceKind: evidenceKind,
	}, true
}

func (resolver manifestImportResolver) resolveJVMImport(importingPath, spec string) (manifestImportResolution, bool) {
	spec = strings.TrimSpace(spec)
	if spec == "" || strings.HasSuffix(spec, ".*") {
		return manifestImportResolution{}, false
	}
	path, ok := resolver.jvmTypes[spec]
	matchedSpec := spec
	if !ok {
		probe := spec
		for strings.Contains(probe, ".") {
			probe = probe[:strings.LastIndex(probe, ".")]
			if path, ok = resolver.jvmTypes[probe]; ok {
				matchedSpec = probe
				break
			}
		}
	}
	if !ok || path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	evidenceKind := resolver.jvmTypeEvidence[matchedSpec]
	if evidenceKind == "" {
		evidenceKind = "jvm_package_import"
	}
	reason := "JVM package import resolved through package declaration"
	if evidenceKind == "jvm_manifest_package_import" {
		reason = "JVM package import resolved through Maven/Gradle package identity"
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   0.9,
		Scope:        "module",
		Reason:       reason,
		EvidenceKind: evidenceKind,
	}, true
}

func parsePOMJVMPackagePrefixes(content string) []string {
	groupID := firstXMLTagValue(content, "groupId")
	artifactID := firstXMLTagValue(content, "artifactId")
	return jvmPackagePrefixesFromGroupArtifact(groupID, artifactID)
}

func parseCSharpProjectNamespacePrefixes(path, content string) []string {
	var prefixes []string
	if root := firstXMLTagValue(content, "RootNamespace"); root != "" {
		prefixes = append(prefixes, root)
	}
	if assembly := firstXMLTagValue(content, "AssemblyName"); assembly != "" {
		prefixes = append(prefixes, assembly)
	}
	if len(prefixes) == 0 {
		base := strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))
		if base != "" {
			prefixes = append(prefixes, base)
		}
	}
	return normalizeCSharpNamespaces(prefixes)
}

func firstXMLTagValue(content, tag string) string {
	re := regexp.MustCompile(`(?is)<` + regexp.QuoteMeta(tag) + `>\s*([^<]+?)\s*</` + regexp.QuoteMeta(tag) + `>`)
	if match := re.FindStringSubmatch(content); len(match) == 2 {
		return strings.TrimSpace(match[1])
	}
	return ""
}

func parseGradleJVMPackagePrefixes(content, fallbackArtifact string) []string {
	group := firstGradleStringAssignment(content, "group")
	artifact := firstGradleStringAssignment(content, "archivesBaseName")
	if artifact == "" {
		artifact = firstGradleStringAssignment(content, "archivesName")
	}
	if artifact == "" {
		artifact = fallbackArtifact
	}
	return jvmPackagePrefixesFromGroupArtifact(group, artifact)
}

func parseGradleRootProjectName(content string) string {
	return firstGradleStringAssignment(content, "rootProject.name")
}

func firstGradleStringAssignment(content, key string) string {
	pattern := `(?m)^\s*` + regexp.QuoteMeta(key) + `\s*(?:=|\(\s*)\s*["']([^"']+)["']`
	re := regexp.MustCompile(pattern)
	if match := re.FindStringSubmatch(content); len(match) == 2 {
		return strings.TrimSpace(match[1])
	}
	return ""
}

func jvmPackagePrefixesFromGroupArtifact(groupID, artifactID string) []string {
	groupID = normalizeJVMPackagePrefix(groupID)
	artifactID = normalizeJVMPackagePrefix(artifactID)
	if groupID == "" || artifactID == "" {
		return nil
	}
	return []string{groupID + "." + artifactID}
}

func normalizeJVMPackagePrefixes(prefixes []string) []string {
	seen := map[string]bool{}
	var out []string
	for _, prefix := range prefixes {
		prefix = normalizeJVMPackagePrefix(prefix)
		if prefix == "" || seen[prefix] {
			continue
		}
		seen[prefix] = true
		out = append(out, prefix)
	}
	sort.Strings(out)
	return out
}

var (
	normalizeJVMPackagePrefixRe  = regexp.MustCompile(`[^A-Za-z0-9.]+`)
	normalizeJVMPackagePrefixRe2 = regexp.MustCompile(`\.+`)
)

func normalizeJVMPackagePrefix(prefix string) string {
	prefix = strings.TrimSpace(prefix)
	prefix = strings.ReplaceAll(prefix, "-", ".")
	prefix = strings.ReplaceAll(prefix, "_", ".")
	prefix = normalizeJVMPackagePrefixRe.ReplaceAllString(prefix, ".")
	prefix = normalizeJVMPackagePrefixRe2.ReplaceAllString(prefix, ".")
	return strings.Trim(prefix, ".")
}

var jvmQualifiedTypeNameRe = regexp.MustCompile(`(?m)^\s*package\s+([A-Za-z_][A-Za-z0-9_\.]*)\s*;?`)

func jvmQualifiedTypeName(path, content string) string {
	base := strings.TrimSuffix(filepath.Base(path), filepath.Ext(path))
	if base == "" {
		return ""
	}
	pkg := ""
	if match := jvmQualifiedTypeNameRe.FindStringSubmatch(content); len(match) == 2 {
		pkg = strings.TrimSpace(match[1])
	}
	if pkg == "" {
		return base
	}
	return pkg + "." + base
}

var csharpNamespaceNameRe = regexp.MustCompile(`(?m)^\s*namespace\s+([A-Za-z_][A-Za-z0-9_\.]*)\s*(?:[;{]|$)`)

func csharpNamespaceName(content string) string {
	if match := csharpNamespaceNameRe.FindStringSubmatch(content); len(match) == 2 {
		return normalizeCSharpNamespace(match[1])
	}
	return ""
}

func normalizeCSharpNamespaces(names []string) []string {
	seen := map[string]bool{}
	var out []string
	for _, name := range names {
		name = normalizeCSharpNamespace(name)
		if name == "" || seen[name] {
			continue
		}
		seen[name] = true
		out = append(out, name)
	}
	sort.Strings(out)
	return out
}

var normalizeCSharpNamespaceRe = regexp.MustCompile(`[^A-Za-z0-9_.]+`)

func normalizeCSharpNamespace(name string) string {
	name = strings.TrimSpace(name)
	name = strings.ReplaceAll(name, "-", ".")
	name = normalizeCSharpNamespaceRe.ReplaceAllString(name, ".")
	name = normalizeJVMPackagePrefixRe2.ReplaceAllString(name, ".")
	return strings.Trim(name, ".")
}

func (resolver manifestImportResolver) resolvePHPImport(importingPath, spec string) (manifestImportResolution, bool) {
	spec = normalizePHPClassName(spec)
	if spec == "" || resolver.phpTypeAmbiguous[spec] {
		return manifestImportResolution{}, false
	}
	path, ok := resolver.phpTypes[spec]
	if !ok || path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	evidenceKind := resolver.phpTypeEvidence[spec]
	if evidenceKind == "" {
		evidenceKind = "php_namespace_import"
	}
	confidence := 0.87
	reason := "PHP namespace import resolved through local type declaration"
	if evidenceKind == "composer_psr4_import" {
		confidence = 0.88
		reason = "PHP namespace import resolved through composer PSR-4 autoload"
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   confidence,
		Scope:        "module",
		Reason:       reason,
		EvidenceKind: evidenceKind,
	}, true
}

func parseComposerPSR4Prefixes(content string) []phpPSR4Prefix {
	var data struct {
		Autoload struct {
			PSR4 map[string]any `json:"psr-4"`
		} `json:"autoload"`
		AutoloadDev struct {
			PSR4 map[string]any `json:"psr-4"`
		} `json:"autoload-dev"`
	}
	if err := json.Unmarshal([]byte(stripJSONLineComments(content)), &data); err != nil {
		return nil
	}
	byPrefix := map[string]map[string]bool{}
	add := func(rawPrefix string, rawDirs any) {
		prefix := normalizePHPClassPrefix(rawPrefix)
		if prefix == "" {
			return
		}
		dirs := composerPSR4Dirs(rawDirs)
		if len(dirs) == 0 {
			return
		}
		if byPrefix[prefix] == nil {
			byPrefix[prefix] = map[string]bool{}
		}
		for _, dir := range dirs {
			byPrefix[prefix][dir] = true
		}
	}
	for prefix, dirs := range data.Autoload.PSR4 {
		add(prefix, dirs)
	}
	for prefix, dirs := range data.AutoloadDev.PSR4 {
		add(prefix, dirs)
	}
	var prefixes []phpPSR4Prefix
	for prefix, dirs := range byPrefix {
		values := make([]string, 0, len(dirs))
		for dir := range dirs {
			values = append(values, dir)
		}
		sort.Strings(values)
		prefixes = append(prefixes, phpPSR4Prefix{Prefix: prefix, Dirs: values})
	}
	sort.Slice(prefixes, func(i, j int) bool {
		if len(prefixes[i].Prefix) == len(prefixes[j].Prefix) {
			return prefixes[i].Prefix < prefixes[j].Prefix
		}
		return len(prefixes[i].Prefix) > len(prefixes[j].Prefix)
	})
	return prefixes
}

func composerPSR4Dirs(raw any) []string {
	var dirs []string
	add := func(value string) {
		value = strings.Trim(filepath.ToSlash(strings.TrimSpace(value)), "/")
		if value == "" || value == "." {
			value = ""
		}
		dirs = append(dirs, value)
	}
	switch value := raw.(type) {
	case string:
		add(value)
	case []any:
		for _, item := range value {
			if text, ok := item.(string); ok {
				add(text)
			}
		}
	}
	seen := map[string]bool{}
	var out []string
	for _, dir := range dirs {
		if !seen[dir] {
			seen[dir] = true
			out = append(out, dir)
		}
	}
	sort.Slice(out, func(i, j int) bool {
		if len(out[i]) == len(out[j]) {
			return out[i] < out[j]
		}
		return len(out[i]) > len(out[j])
	})
	return out
}

var phpQualifiedTypeNamesRe = regexp.MustCompile(`(?im)^\s*(?:abstract\s+|final\s+)?(?:class|interface|trait|enum)\s+([A-Za-z_][A-Za-z0-9_]*)\b`)

func phpQualifiedTypeNames(content string) []string {
	namespace := phpNamespaceName(content)
	var names []string
	seen := map[string]bool{}
	for _, match := range phpQualifiedTypeNamesRe.FindAllStringSubmatch(content, -1) {
		name := match[1]
		if namespace != "" {
			name = namespace + `\` + name
		}
		name = normalizePHPClassName(name)
		if name != "" && !seen[name] {
			seen[name] = true
			names = append(names, name)
		}
	}
	sort.Strings(names)
	return names
}

var phpNamespaceNameRe = regexp.MustCompile(`(?im)^\s*namespace\s+([A-Za-z_][A-Za-z0-9_\\]*)\s*(?:[;{]|$)`)

func phpNamespaceName(content string) string {
	if match := phpNamespaceNameRe.FindStringSubmatch(content); len(match) == 2 {
		return normalizePHPClassName(match[1])
	}
	return ""
}

func phpPathUnderAnyDir(path string, dirs []string) bool {
	path = strings.Trim(filepath.ToSlash(path), "/")
	for _, dir := range dirs {
		dir = strings.Trim(filepath.ToSlash(dir), "/")
		if dir == "" || path == dir || strings.HasPrefix(path, dir+"/") {
			return true
		}
	}
	return false
}

func phpClassNameHasPrefix(name, prefix string) bool {
	name = normalizePHPClassName(name)
	prefix = normalizePHPClassPrefix(prefix)
	return prefix != "" && (name == strings.TrimSuffix(prefix, `\`) || strings.HasPrefix(name, prefix))
}

func normalizePHPClassPrefix(name string) string {
	name = normalizePHPClassName(name)
	if name == "" {
		return ""
	}
	return strings.TrimSuffix(name, `\`) + `\`
}

var (
	normalizePHPClassNameRe  = regexp.MustCompile(`(?i)\s+as\s+`)
	normalizePHPClassNameRe2 = regexp.MustCompile(`[^A-Za-z0-9_\\]+`)
	normalizePHPClassNameRe3 = regexp.MustCompile(`\\+`)
)

func normalizePHPClassName(name string) string {
	name = strings.TrimSpace(name)
	lower := strings.ToLower(name)
	for _, prefix := range []string{"function ", "const "} {
		if strings.HasPrefix(lower, prefix) {
			name = strings.TrimSpace(name[len(prefix):])
			lower = strings.ToLower(name)
			break
		}
	}
	if idx := normalizePHPClassNameRe.FindStringIndex(name); len(idx) == 2 {
		name = strings.TrimSpace(name[:idx[0]])
	}
	name = strings.Trim(name, `\`)
	name = strings.ReplaceAll(name, "/", `\`)
	name = normalizePHPClassNameRe2.ReplaceAllString(name, `\`)
	name = normalizePHPClassNameRe3.ReplaceAllString(name, `\`)
	return strings.Trim(name, `\`)
}

func jvmLikeExtension(ext string) bool {
	switch strings.ToLower(ext) {
	case ".java", ".kt", ".kts", ".scala", ".sc":
		return true
	default:
		return false
	}
}

func (resolver manifestImportResolver) resolveRustImport(importingPath, spec string) (manifestImportResolution, bool) {
	module := normalizeRustImportSpec(spec)
	if module == "" {
		return manifestImportResolution{}, false
	}
	// Module keys are crate-qualified (e.g. "tokio::runtime::handle"), so import
	// specs are resolved relative to the importing file's crate. crate::/self::/
	// super:: are intra-crate; a bare path whose head is a known workspace crate is
	// a cross-crate import; everything else (std, third-party deps) is external.
	importCrate := resolver.crateForPath(importingPath)
	evidenceKind := "rust_crate_import"
	var qualified string
	switch {
	case module == "crate" || strings.HasPrefix(module, "crate::"):
		qualified = rustJoinCrateRest(importCrate, strings.TrimPrefix(strings.TrimPrefix(module, "crate"), "::"))
	case strings.HasPrefix(module, "self::"):
		qualified = rustJoinCrateRest(resolver.rustCurrentModuleForPath(importingPath), strings.TrimPrefix(module, "self::"))
	case strings.HasPrefix(module, "super::"):
		current := resolver.rustCurrentModuleForPath(importingPath)
		rest := module
		for strings.HasPrefix(rest, "super::") {
			rest = strings.TrimPrefix(rest, "super::")
			if idx := strings.LastIndex(current, "::"); idx >= 0 {
				current = current[:idx]
			} else {
				current = ""
			}
		}
		qualified = rustJoinCrateRest(current, rest)
	default:
		head := module
		if idx := strings.Index(module, "::"); idx >= 0 {
			head = module[:idx]
		}
		if !resolver.rustCrateNames[head] {
			return manifestImportResolution{}, false
		}
		qualified = module
		evidenceKind = "cargo_package_import"
	}
	path, ok := resolver.resolveRustModulePath(qualified)
	if !ok || path == filepath.ToSlash(importingPath) {
		return manifestImportResolution{}, false
	}
	return manifestImportResolution{
		Path:         path,
		Confidence:   0.88,
		Scope:        "module",
		Reason:       "Rust crate import resolved through local module files",
		EvidenceKind: evidenceKind,
	}, true
}

func (resolver manifestImportResolver) resolveRustModulePath(module string) (string, bool) {
	module = strings.Trim(module, ":")
	// No indexed modules (e.g. a Cargo workspace where crates live under
	// <crate>/src/ rather than ./src/, so rustModuleKeysForPath matched nothing):
	// resolution can never succeed, so skip the O(depth^2) alias-expansion walk
	// that would otherwise run — and fail — for every import on large repos.
	if len(resolver.rustModules) == 0 {
		return "", false
	}
	seen := map[string]bool{}
	for iters := 0; module != "" && iters < 256; iters++ {
		if path, ok := resolver.rustModules[module]; ok {
			return path, true
		}
		if seen[module] {
			break
		}
		seen[module] = true
		if expanded, ok := resolver.expandRustAlias(module); ok && expanded != module {
			module = expanded
			continue
		}
		idx := strings.LastIndex(module, "::")
		if idx < 0 {
			break
		}
		module = module[:idx]
	}
	return "", false
}

func (resolver manifestImportResolver) expandRustAlias(module string) (string, bool) {
	probe := strings.Trim(module, ":")
	for probe != "" {
		if target, ok := resolver.rustAliases[probe]; ok {
			suffix := strings.TrimPrefix(strings.TrimPrefix(module, probe), "::")
			if suffix == "" {
				return target, true
			}
			return strings.Trim(target+"::"+suffix, ":"), true
		}
		idx := strings.LastIndex(probe, "::")
		if idx < 0 {
			break
		}
		probe = probe[:idx]
	}
	return "", false
}

func normalizeRustImportSpec(spec string) string {
	spec = strings.TrimSpace(spec)
	if spec == "" {
		return ""
	}
	if idx := strings.Index(spec, " as "); idx >= 0 {
		spec = spec[:idx]
	}
	if idx := strings.Index(spec, "::{"); idx >= 0 {
		spec = spec[:idx]
	}
	spec = strings.Trim(spec, "{} ")
	return strings.Trim(spec, ":")
}

func rustModuleFromRel(rel string) string {
	rel = strings.TrimSuffix(rel, ".rs")
	if rel == "lib" || rel == "main" {
		return ""
	}
	rel = strings.TrimSuffix(rel, "/mod")
	return strings.ReplaceAll(rel, "/", "::")
}

func rustJoinCrateRest(base, rest string) string {
	base, rest = strings.Trim(base, ":"), strings.Trim(rest, ":")
	if base == "" {
		return rest
	}
	if rest == "" {
		return base
	}
	return base + "::" + rest
}

// rustModuleKeysForPath maps a .rs file to its crate-qualified module key
// (e.g. tokio/src/runtime/handle.rs -> "tokio::runtime::handle") using the
// per-crate src roots discovered from every Cargo.toml. Falls back to a bare
// key for a root-level src/ when no crate metadata is available.
func (resolver manifestImportResolver) rustModuleKeysForPath(path string) []string {
	path = filepath.ToSlash(path)
	if !strings.HasSuffix(path, ".rs") {
		return nil
	}
	for _, sr := range resolver.rustSrcRoots {
		if strings.HasPrefix(path, sr.dir+"/") {
			mod := rustModuleFromRel(strings.TrimPrefix(path, sr.dir+"/"))
			if mod == "" {
				return []string{sr.crate}
			}
			return []string{sr.crate + "::" + mod}
		}
	}
	if strings.HasPrefix(path, "src/") {
		mod := rustModuleFromRel(strings.TrimPrefix(path, "src/"))
		if mod == "" {
			return nil
		}
		return []string{mod}
	}
	return nil
}

func (resolver manifestImportResolver) crateForPath(path string) string {
	path = filepath.ToSlash(path)
	for _, sr := range resolver.rustSrcRoots {
		if strings.HasPrefix(path, sr.dir+"/") {
			return sr.crate
		}
	}
	return resolver.rustCrateName
}

type rustAlias struct {
	From string
	To   string
}

func (resolver manifestImportResolver) rustAliasesForFile(path, content string) []rustAlias {
	current := resolver.rustCurrentModuleForPath(path)
	crate := resolver.crateForPath(path)
	var aliases []rustAlias
	aliases = append(aliases, resolver.rustPathModuleAliases(path, content, current)...)
	aliases = append(aliases, rustPubUseAliases(content, current, crate)...)
	return aliases
}

var manifestImportResolverRustPathModuleAliasesRe = regexp.MustCompile(`(?m)#\s*\[\s*path\s*=\s*"([^"]+)"\s*\]\s*(?:pub\s+)?mod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;`)

func (resolver manifestImportResolver) rustPathModuleAliases(path, content, current string) []rustAlias {
	var aliases []rustAlias
	for _, match := range manifestImportResolverRustPathModuleAliasesRe.FindAllStringSubmatch(content, -1) {
		targetPath := filepath.ToSlash(filepath.Join(filepath.Dir(path), match[1]))
		keys := resolver.rustModuleKeysForPath(targetPath)
		if len(keys) == 0 {
			continue
		}
		from := rustJoinModule(current, match[2])
		aliases = append(aliases, rustAlias{From: from, To: keys[0]})
	}
	return aliases
}

var rustPubUseAliasesRe = regexp.MustCompile(`(?m)^\s*pub\s+use\s+([^;]+);`)

func rustPubUseAliases(content, current, crate string) []rustAlias {
	var aliases []rustAlias
	for _, match := range rustPubUseAliasesRe.FindAllStringSubmatch(content, -1) {
		source, exported, ok := parseRustPubUseAlias(match[1], current, crate)
		if ok {
			aliases = append(aliases, rustAlias{From: exported, To: source})
		}
	}
	return aliases
}

func parseRustPubUseAlias(expr, current, crate string) (string, string, bool) {
	expr = strings.TrimSpace(expr)
	if expr == "" || strings.Contains(expr, "*") || strings.Contains(expr, "{") || strings.Contains(expr, "}") {
		return "", "", false
	}
	alias := ""
	if idx := strings.LastIndex(expr, " as "); idx >= 0 {
		alias = strings.TrimSpace(expr[idx+4:])
		expr = strings.TrimSpace(expr[:idx])
	}
	expr = normalizeRustImportSpec(expr)
	target := rustNormalizeUsePath(expr, current, crate)
	if target == "" {
		return "", "", false
	}
	if alias == "" {
		parts := strings.Split(target, "::")
		alias = parts[len(parts)-1]
	}
	exported := rustJoinModule(current, alias)
	return target, exported, true
}

func rustNormalizeUsePath(path, current, crate string) string {
	path = strings.Trim(path, ": ")
	switch {
	case strings.HasPrefix(path, "crate::"):
		return rustJoinModule(crate, strings.TrimPrefix(path, "crate::"))
	case strings.HasPrefix(path, "self::"):
		return rustJoinModule(current, strings.TrimPrefix(path, "self::"))
	case strings.HasPrefix(path, "super::"):
		parent := current
		for strings.HasPrefix(path, "super::") {
			path = strings.TrimPrefix(path, "super::")
			if idx := strings.LastIndex(parent, "::"); idx >= 0 {
				parent = parent[:idx]
			} else {
				parent = ""
			}
		}
		return rustJoinModule(parent, path)
	default:
		return rustJoinModule(current, path)
	}
}

func (resolver manifestImportResolver) rustCurrentModuleForPath(path string) string {
	keys := resolver.rustModuleKeysForPath(path)
	if len(keys) == 0 {
		return ""
	}
	return keys[0]
}

func rustJoinModule(prefix, suffix string) string {
	prefix = strings.Trim(prefix, ":")
	suffix = strings.Trim(suffix, ":")
	if prefix == "" {
		return suffix
	}
	if suffix == "" {
		return prefix
	}
	return prefix + "::" + suffix
}

func normalizeRustCrateName(name string) string {
	name = strings.TrimSpace(strings.ToLower(name))
	return strings.ReplaceAll(name, "-", "_")
}

var (
	shellSourceRe     = regexp.MustCompile(`(?m)^\s*(?:source|\.)\s+["']?([^"'\s]+)`)
	cIncludeRe        = regexp.MustCompile(`(?m)^\s*#\s*include\s+[<"]([^>"]+)[>"]`)
	csharpUsingRe     = regexp.MustCompile(`(?m)^\s*using\s+([A-Za-z0-9_\.]+)\s*;`)
	cueImportRe       = regexp.MustCompile(`(?m)^\s*import\s+(?:\(\s*)?["]([^"]+)["]`)
	elixirImportRe    = regexp.MustCompile(`(?m)^\s*(?:alias|import|require|use)\s+([A-Za-z0-9_\.]+)`)
	groovyImportRe    = regexp.MustCompile(`(?m)^\s*import\s+([A-Za-z0-9_\.]+)`)
	jvmImportRe       = regexp.MustCompile(`(?m)^\s*import\s+(?:static\s+)?([A-Za-z0-9_\.\*]+)`)
	luaRequireRe      = regexp.MustCompile(`(?m)require\s*(?:\(|\s)\s*["']([^"']+)["']`)
	ocamlImportOpenRe = regexp.MustCompile(`(?m)^\s*open\s+([A-Za-z0-9_\.]+)`)
	phpUseRe          = regexp.MustCompile(`(?m)^\s*(?:use|include|require|include_once|require_once)\s+['"]?([^'";]+)`)
	protoImportRe     = regexp.MustCompile(`(?m)^\s*import\s+["]([^"]+)["]`)
	rubyRequireRe     = regexp.MustCompile(`(?m)^\s*require(?:_relative)?\s+['"]([^'"]+)['"]`)
	rustUseRe         = regexp.MustCompile(`(?m)^\s*use\s+([^;]+);`)
	swiftImportRe     = regexp.MustCompile(`(?m)^\s*import\s+([A-Za-z0-9_]+)`)
	pythonImportFn    = scanPythonImports
	jsImportFn        = scanJSImports
	goImportFn        = scanGoImports
	regexImportScan   = func(re *regexp.Regexp) func(string) []string {
		return func(content string) []string { return scanImports(content, re) }
	}
)

// importScanners maps a file extension to the scanner that reads its import
// statements. It is the SINGLE source of truth for import support: importsFor
// dispatches through it and importCapableExtension reports membership, so a
// scanner cannot be added or removed without the capability report following.
// The two used to be parallel switch statements that a comment asked future
// editors to keep in sync by hand — the same drift hazard that let Julia and R
// emit calls the capability report denied.
//
// An extension that is recognized but genuinely carries no imports (.hcl, .sql)
// is deliberately absent rather than mapped to a nil-returning scanner, so that
// membership and capability stay the same question.
var importScanners = map[string]func(content string) []string{
	".bash":   regexImportScan(shellSourceRe),
	".sh":     regexImportScan(shellSourceRe),
	".zsh":    regexImportScan(shellSourceRe),
	".c":      regexImportScan(cIncludeRe),
	".h":      regexImportScan(cIncludeRe),
	".cc":     regexImportScan(cIncludeRe),
	".cpp":    regexImportScan(cIncludeRe),
	".cxx":    regexImportScan(cIncludeRe),
	".hh":     regexImportScan(cIncludeRe),
	".hpp":    regexImportScan(cIncludeRe),
	".hxx":    regexImportScan(cIncludeRe),
	".cs":     regexImportScan(csharpUsingRe),
	".cue":    regexImportScan(cueImportRe),
	".ex":     regexImportScan(elixirImportRe),
	".exs":    regexImportScan(elixirImportRe),
	".go":     goImportFn,
	".gradle": regexImportScan(groovyImportRe),
	".groovy": regexImportScan(groovyImportRe),
	".gvy":    regexImportScan(groovyImportRe),
	".java":   regexImportScan(jvmImportRe),
	".kt":     regexImportScan(jvmImportRe),
	".kts":    regexImportScan(jvmImportRe),
	".scala":  regexImportScan(jvmImportRe),
	".sc":     regexImportScan(jvmImportRe),
	".sbt":    regexImportScan(jvmImportRe),
	".py":     pythonImportFn,
	".js":     jsImportFn,
	".jsx":    jsImportFn,
	".ts":     jsImportFn,
	".tsx":    jsImportFn,
	".vue":    jsImportFn,
	".lua":    regexImportScan(luaRequireRe),
	".ml":     regexImportScan(ocamlImportOpenRe),
	".mli":    regexImportScan(ocamlImportOpenRe),
	".php":    regexImportScan(phpUseRe),
	".proto":  regexImportScan(protoImportRe),
	".rb":     regexImportScan(rubyRequireRe),
	".rs":     regexImportScan(rustUseRe),
	".swift":  regexImportScan(swiftImportRe),
}

func importsFor(path, content string) []string {
	scan, ok := importScanners[importExtension(path)]
	if !ok {
		return nil
	}
	return scan(content)
}

var (
	scanPythonImportsRe  = regexp.MustCompile(`(?m)^\s*import\s+([A-Za-z0-9_\.]+)`)
	scanPythonImportsRe2 = regexp.MustCompile(`(?m)^\s*import\s+([^\n#]+)`)
)

func scanPythonImports(content string) []string {
	seen := map[string]struct{}{}
	add := func(module string) {
		module = strings.TrimSpace(module)
		if module != "" {
			seen[module] = struct{}{}
		}
	}
	for _, module := range scanImports(content, scanPythonImportsRe) {
		if strings.HasPrefix(module, ".") && strings.Trim(module, ".") == "" {
			continue
		}
		add(module)
	}
	for _, statement := range pythonFromImportStatements(content) {
		if strings.HasPrefix(statement.module, ".") && strings.Trim(statement.module, ".") == "" {
			continue
		}
		add(statement.module)
	}
	runtimeImportCalls := []string{`importlib\s*\.\s*import_module`, `__import__`}
	for _, match := range scanPythonImportsRe2.FindAllStringSubmatch(content, -1) {
		if len(match) != 2 {
			continue
		}
		for _, imported := range strings.Split(match[1], ",") {
			fields := strings.Fields(strings.TrimSpace(imported))
			if len(fields) == 3 && fields[0] == "importlib" && fields[1] == "as" && isSimpleIdentifier(fields[2]) {
				runtimeImportCalls = append(runtimeImportCalls, regexp.QuoteMeta(fields[2])+`\s*\.\s*import_module`)
			}
		}
	}
	for _, statement := range pythonFromImportStatements(content) {
		if statement.module != "importlib" {
			continue
		}
		for _, imported := range statement.items {
			fields := strings.Fields(imported)
			if len(fields) == 1 && fields[0] == "import_module" {
				runtimeImportCalls = append(runtimeImportCalls, regexp.QuoteMeta(fields[0]))
			}
			if len(fields) == 3 && fields[0] == "import_module" && fields[1] == "as" && isSimpleIdentifier(fields[2]) {
				runtimeImportCalls = append(runtimeImportCalls, regexp.QuoteMeta(fields[2]))
			}
		}
	}
	runtimeImportCallRe := strings.Join(runtimeImportCalls, "|")
	for _, match := range regexp.MustCompile(`\b(?:`+runtimeImportCallRe+`)\s*\(\s*["']([^"']+)["']`).FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			add(match[1])
		}
	}
	constants := staticStringConstants(content)
	for _, match := range regexp.MustCompile(`\b(?:`+runtimeImportCallRe+`)\s*\(\s*([^,\n)]+)`).FindAllStringSubmatch(content, -1) {
		if len(match) != 2 {
			continue
		}
		if module, ok := staticStringExpressionValue(match[1], constants); ok {
			add(module)
		}
	}
	for _, statement := range pythonFromImportStatements(content) {
		module := statement.module
		if module == "" {
			continue
		}
		for _, item := range statement.items {
			name, _ := parsePythonImportItem(item)
			if name == "" || name == "*" {
				continue
			}
			switch {
			case strings.HasPrefix(module, ".") && strings.Trim(module, ".") == "":
				add(pythonFromImportModuleSpec(module, name))
			case !strings.HasPrefix(module, ".") && !strings.Contains(module, "."):
				add(strings.TrimRight(module, ".") + "." + name)
			}
		}
	}
	return sortedKeys(seen)
}

func isSimpleIdentifier(value string) bool {
	if value == "" {
		return false
	}
	for i, r := range value {
		if i == 0 {
			if r != '_' && (r < 'A' || r > 'Z') && (r < 'a' || r > 'z') {
				return false
			}
			continue
		}
		if r != '_' && (r < 'A' || r > 'Z') && (r < 'a' || r > 'z') && (r < '0' || r > '9') {
			return false
		}
	}
	return true
}

var scanJSImportsRe = regexp.MustCompile(`(?m)^\s*import\s+.*?\s+from\s+['"]([^'"]+)['"]|^\s*import\s+['"]([^'"]+)['"]|require\s*\(\s*['"]([^'"]+)['"]\s*\)|import\s*\(\s*['"]([^'"]+)['"]\s*\)`)

func scanJSImports(content string) []string {
	seen := map[string]struct{}{}
	add := func(module string) {
		module = strings.TrimSpace(module)
		if module != "" {
			seen[module] = struct{}{}
		}
	}
	for _, match := range importedJavaScriptNamesNamedImport.FindAllStringSubmatch(content, -1) {
		add(match[2])
	}
	for _, module := range scanImports(content, scanJSImportsRe) {
		add(module)
	}
	constants := staticJSStringConstants(content)
	for _, expr := range scanJSDynamicImportExpressions(content) {
		if module, ok := staticStringExpressionValue(expr, constants); ok {
			add(module)
		}
	}
	return sortedKeys(seen)
}

const jsImportComments = `(?:\s*(?:/\*(?s:.*?)\*/|//[^\n]*\n))+`

var jsImportHint = regexp.MustCompile(`^` + jsImportComments)

var scanJSDynamicImportExpressionsCallRe = regexp.MustCompile(`\b(?:require|import)\s*\(`)

func scanJSDynamicImportExpressions(content string) []string {
	var expressions []string
	for _, loc := range scanJSDynamicImportExpressionsCallRe.FindAllStringIndex(content, -1) {
		if len(loc) != 2 {
			continue
		}
		if loc[0] > 0 {
			prev := content[loc[0]-1]
			if prev == '.' || isASCIIIdentifierByte(prev) {
				continue
			}
		}
		open := strings.LastIndex(content[loc[0]:loc[1]], "(")
		if open < 0 {
			continue
		}
		open += loc[0]
		// Bundler hints can contain commas, quotes and unmatched parentheses.
		// Skip them before splitting arguments or looking for the closing ')'.
		if hint := jsImportHint.FindStringIndex(content[open+1:]); hint != nil {
			open += hint[1]
		}
		close := matchingStaticDelimiterAfterOpen(content, open+1, '(', ')')
		if close < 0 {
			continue
		}
		args := splitTopLevelStaticComma(content[open+1 : close])
		if len(args) != 1 {
			continue
		}
		expressions = append(expressions, args[0])
	}
	return expressions
}

func isASCIIIdentifierByte(ch byte) bool {
	return ch == '_' || ch == '$' || (ch >= 'A' && ch <= 'Z') || (ch >= 'a' && ch <= 'z') || (ch >= '0' && ch <= '9')
}

func staticJSStringConstants(content string) map[string]string {
	constants := map[string]string{}
	for i := 0; i < 5; i++ {
		changed := false
		for _, match := range staticStringAssignRe.FindAllStringSubmatch(content, -1) {
			if len(match) != 3 {
				continue
			}
			value, ok := staticStringExpressionValue(match[2], constants)
			if !ok || constants[match[1]] == value {
				continue
			}
			constants[match[1]] = value
			changed = true
		}
		if !changed {
			break
		}
	}
	return constants
}

var (
	scanGoImportsSingleImport = regexp.MustCompile(`^\s*import\s+(?:\w+\s+)?["]([^"]+)["]`)
	scanGoImportsBlockImport  = regexp.MustCompile(`^\s*(?:\w+\s+)?["]([^"]+)["]`)
)

func scanGoImports(content string) []string {
	seen := map[string]struct{}{}
	inBlock := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if !inBlock {
			if strings.HasPrefix(line, "import (") {
				inBlock = true
				continue
			}
			if matches := scanGoImportsSingleImport.FindStringSubmatch(line); len(matches) > 1 {
				seen[matches[1]] = struct{}{}
			}
			continue
		}
		if strings.HasPrefix(line, ")") {
			inBlock = false
			continue
		}
		if matches := scanGoImportsBlockImport.FindStringSubmatch(line); len(matches) > 1 {
			seen[matches[1]] = struct{}{}
		}
	}
	return sortedKeys(seen)
}

func scanImports(content string, expressions ...*regexp.Regexp) []string {
	seen := map[string]struct{}{}
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := scanner.Text()
		for _, expression := range expressions {
			matches := expression.FindStringSubmatch(line)
			if len(matches) == 0 {
				continue
			}
			for _, match := range matches[1:] {
				if match == "" {
					continue
				}
				seen[strings.TrimSpace(match)] = struct{}{}
			}
		}
	}
	return sortedKeys(seen)
}

func importedNamesFor(path, content string) map[string][]string {
	switch importExtension(path) {
	case ".go":
		return importedGoNames(content)
	case ".js", ".jsx", ".ts", ".tsx", ".vue":
		return importedJavaScriptNames(content)
	case ".kt", ".kts":
		return importedKotlinNames(content)
	case ".py":
		return importedPythonNames(content)
	case ".rs":
		return importedRustNames(content)
	default:
		return map[string][]string{}
	}
}

var (
	importedGoNamesSingleImport = regexp.MustCompile(`^\s*import\s+(?:(\w+)\s+)?["]([^"]+)["]`)
	importedGoNamesBlockImport  = regexp.MustCompile(`^\s*(?:(\w+)\s+)?["]([^"]+)["]`)
)

func importedGoNames(content string) map[string][]string {
	imports := map[string][]string{}
	add := func(alias, module string) {
		if module == "" || alias == "." || alias == "_" {
			return
		}
		if alias == "" {
			alias = goImportDefaultName(module)
		}
		if alias != "" {
			imports[alias] = append(imports[alias], module)
		}
	}
	inBlock := false
	scanner := bufio.NewScanner(strings.NewReader(content))
	for scanner.Scan() {
		line := strings.TrimSpace(scanner.Text())
		if !inBlock {
			if strings.HasPrefix(line, "import (") {
				inBlock = true
				continue
			}
			if matches := importedGoNamesSingleImport.FindStringSubmatch(line); len(matches) == 3 {
				add(matches[1], matches[2])
			}
			continue
		}
		if strings.HasPrefix(line, ")") {
			inBlock = false
			continue
		}
		if matches := importedGoNamesBlockImport.FindStringSubmatch(line); len(matches) == 3 {
			add(matches[1], matches[2])
		}
	}
	return imports
}

func goImportDefaultName(module string) string {
	module = strings.Trim(strings.TrimSpace(module), "/")
	if module == "" {
		return ""
	}
	base := filepath.Base(filepath.ToSlash(module))
	base = strings.TrimSuffix(base, ".git")
	return strings.ReplaceAll(base, "-", "_")
}

var (
	importedJavaScriptNamesNamedImport        = regexp.MustCompile(`(?m)^\s*import\s+(?:type\s+)?\{([^}]+)\}\s+from\s+['"]([^'"]+)['"]`)
	importedJavaScriptNamesDefaultImport      = regexp.MustCompile(`(?m)^\s*import\s+(?:type\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s+from\s+['"]([^'"]+)['"]`)
	importedJavaScriptNamesNamespaceImport    = regexp.MustCompile(`(?m)^\s*import\s+\*\s+as\s+([A-Za-z_$][A-Za-z0-9_$]*)\s+from\s+['"]([^'"]+)['"]`)
	importedJavaScriptNamesRequireNamed       = regexp.MustCompile(`(?m)\b(?:const|let|var)\s+\{([^}]+)\}\s*=\s*require\s*\(\s*['"]([^'"]+)['"]\s*\)`)
	importedJavaScriptNamesRequireDefault     = regexp.MustCompile(`(?m)\b(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?(?:require|import)\s*\(\s*['"]([^'"]+)['"]\s*\)`)
	importedJavaScriptNamesRequireNamedExpr   = regexp.MustCompile(`(?m)\b(?:const|let|var)\s+\{([^}]+)\}\s*=\s*require\s*\(\s*([^\n)]+)\s*\)`)
	importedJavaScriptNamesRequireDefaultExpr = regexp.MustCompile(`(?m)\b(?:const|let|var)\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*=\s*(?:await\s+)?(?:require|import)\s*\(\s*([^\n)]+)\s*\)`)
)

// Expose static async loaders under their local component spelling.
// The template pass decides whether the component is actually rendered.
const jsAsyncLoader = `\(\s*\)\s*=>\s*import\s*\((?:` + jsImportComments + `)?\s*['"]([^'"]+)['"]\s*\)`

var jsAsyncComponent = regexp.MustCompile(`\b(?:const|let|var)\s+([A-Za-z_$][\w$]*)\s*=\s*defineAsyncComponent\s*\(\s*` + jsAsyncLoader)
var jsComponentsOption = regexp.MustCompile(`\bcomponents\s*:\s*\{([^{}]*)\}`)
var jsAsyncOption = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\s*:\s*` + jsAsyncLoader)

func importedJavaScriptNames(content string) map[string][]string {
	imports, _ := jsNamesAndAliases(content)
	return imports
}

func jsNamesAndAliases(content string) (map[string][]string, map[string]string) {
	return jsImportBindings(content, false)
}

func jsImportBindings(content string, forTemplate bool) (map[string][]string, map[string]string) {
	aliases := map[string]string{}
	imports := map[string][]string{}
	constants := staticJSStringConstants(content)
	add := func(local, module string) {
		local = strings.TrimSpace(local)
		module = strings.TrimSpace(module)
		if prev, exists := imports[local]; exists && prev == nil {
			return
		}
		if local != "" && module != "" {
			imports[local] = append(imports[local], module)
		}
	}
	// Only a default import denotes the SFC itself. Keep other local
	// names present but unresolved so they still shadow global tags.
	addMember := func(original, local, module string) {
		if forTemplate && original != "default" {
			if local != "" {
				imports[local] = nil
			}
			return
		}
		add(local, module)
	}
	if strings.Contains(content, "import") {
		for _, m := range jsAsyncComponent.FindAllStringSubmatch(content, -1) {
			add(m[1], m[2])
		}
		if !forTemplate {
			for _, option := range jsComponentsOption.FindAllStringSubmatch(content, -1) {
				for _, m := range jsAsyncOption.FindAllStringSubmatch(option[1], -1) {
					add(m[1], m[2])
				}
			}
		}
	}
	for _, match := range importedJavaScriptNamesNamedImport.FindAllStringSubmatch(content, -1) {
		for _, item := range strings.Split(match[1], ",") {
			original, local := javascriptImportNames(item)
			addMember(original, local, match[2])
			if original != local {
				aliases[local] = original
			}
		}
	}
	for _, match := range importedJavaScriptNamesDefaultImport.FindAllStringSubmatch(content, -1) {
		add(match[1], match[2])
		// The local spelling is not a request for a named export.
		aliases[match[1]] = "default"
	}
	for _, match := range importedJavaScriptNamesNamespaceImport.FindAllStringSubmatch(content, -1) {
		addMember("*", match[1], match[2])
	}
	for _, match := range importedJavaScriptNamesRequireNamed.FindAllStringSubmatch(content, -1) {
		for _, item := range strings.Split(match[1], ",") {
			original, local := javascriptImportNames(item)
			addMember(original, local, match[2])
		}
	}
	for _, match := range importedJavaScriptNamesRequireDefault.FindAllStringSubmatch(content, -1) {
		add(match[1], match[2])
	}
	for _, match := range importedJavaScriptNamesRequireNamedExpr.FindAllStringSubmatch(content, -1) {
		if len(match) != 3 {
			continue
		}
		module, ok := staticStringExpressionValue(match[2], constants)
		if !ok {
			continue
		}
		for _, item := range strings.Split(match[1], ",") {
			original, local := javascriptImportNames(item)
			addMember(original, local, module)
		}
	}
	for _, match := range importedJavaScriptNamesRequireDefaultExpr.FindAllStringSubmatch(content, -1) {
		if len(match) != 3 {
			continue
		}
		if module, ok := staticStringExpressionValue(match[2], constants); ok {
			add(match[1], module)
		}
	}
	return imports, aliases
}

var importedKotlinNamesImportRe = regexp.MustCompile(`(?m)^\s*import\s+([A-Za-z_][A-Za-z0-9_.]*(?:\.\*)?)(?:\s+as\s+([A-Za-z_][A-Za-z0-9_]*))?`)

func importedKotlinNames(content string) map[string][]string {
	imports := map[string][]string{}
	for _, match := range importedKotlinNamesImportRe.FindAllStringSubmatch(content, -1) {
		module := strings.TrimSpace(match[1])
		if module == "" || strings.HasSuffix(module, ".*") {
			continue
		}
		local := strings.TrimSpace(match[2])
		if local == "" {
			parts := strings.Split(module, ".")
			local = parts[len(parts)-1]
		}
		if local != "" {
			imports[local] = append(imports[local], module)
		}
	}
	return imports
}

// resolvedImportPathPrefix tags entries of an imported-name module list that
// carry a resolved repository-relative file path, appended by
// resolvedImportedNameModules next to the authored import spec. The tag holds
// for every language, letting importModuleMatchesFile match resolved paths
// exactly while authored specs keep their per-language matching heuristics —
// without it a resolved path fell into the loose suffix fallback, where e.g.
// resolved `src/config/mod.rs` also matched `src/cli/config/mod.rs`.
const resolvedImportPathPrefix = "\x00resolved\x00"

// missingTSPathAlias marks an explicit alias with no local target. Keep
// the authored specifier for external evidence, but never guess a local
// file by suffix or by a matching exported name.
const missingTSPathAlias = "\x00missing-ts-alias\x00"

func resolvedImportedNameModules(importingPath string, imports map[string][]string, manifestImports manifestImportResolver, knownFiles map[string]bool, readContent contentReader) map[string][]string {
	resolved, _ := resolvedImportedNameModulesWithAliases(importingPath, imports, manifestImports, knownFiles, readContent, nil, nil)
	return resolved
}

// Keep the complete module graph for imports and types. A call can use
// the final member spelling only after its explicit re-export chain, never
// to select a private declaration in one of the forwarding modules.
func resolvedImportedNameModulesWithAliases(importingPath string, imports map[string][]string, manifestImports manifestImportResolver, knownFiles map[string]bool, readContent contentReader, aliases, direct map[string]string) (resolved, calls map[string][]string) {
	if len(imports) == 0 {
		return imports, imports
	}
	forwarders := map[string][]string{}
	readCached := cachingContentReader(readContent)
	reexportCache := map[string][]string{}
	localExports := map[string]map[string]string{}
	resolved = make(map[string][]string, len(imports))
	for name, modules := range imports {
		resolved[name] = append(resolved[name], modules...)
		for _, module := range modules {
			targetPath, _ := resolveImportSpecPath(importingPath, module, manifestImports, knownFiles, readCached)
			if targetPath == "" {
				// The catch-all "*" alone says nothing about whether a bare
				// package import was intended to name a local alias.
				if jsImporterExtension(importExtension(importingPath)) && !strings.HasPrefix(module, ".") {
					if mapping, _ := manifestImports.tsPathTargets(module); mapping.Pattern != "" && mapping.Pattern != "*" {
						resolved[name] = append(resolved[name], missingTSPathAlias)
					}
				}
				continue
			}
			resolved[name] = append(resolved[name], resolvedImportPathPrefix+targetPath)
			member := name
			if aliases[name] != "" {
				member = aliases[name]
			}
			// Preserve the directly imported module before sorting the closure.
			if direct != nil && len(modules) == 1 {
				direct[name] = targetPath
			}
			// Follow an unambiguous named barrel chain using the spelling
			// visible in each module, retaining the local name at the call site.
			if aliases != nil && javaScriptReexportCandidate(targetPath) {
				for depth := 0; depth < 8; depth++ {
					source, ok := readCached(targetPath)
					if !ok {
						break
					}
					original, spec := jsNamedReexport(source, member)
					if original == "" {
						if _, seen := localExports[targetPath]; !seen {
							localExports[targetPath] = jsLocalExportAliases(targetPath, source)
						}
						if local := localExports[targetPath][member]; local != "" {
							member, aliases[name] = local, local
						}
						break
					}
					forwarders[name] = append(forwarders[name], resolvedImportPathPrefix+targetPath)
					aliases[name] = original
					next, ok := resolveImportSpecPath(targetPath, spec, manifestImports, knownFiles, readCached)
					if !ok || next == "" || slices.Contains(resolved[name], resolvedImportPathPrefix+next) {
						break
					}
					resolved[name] = append(resolved[name], resolvedImportPathPrefix+next)
					targetPath = next
					member = original
				}
			}
			for _, reexport := range resolvedJavaScriptReexportTargets(targetPath, member, manifestImports, knownFiles, readCached, map[string]bool{}, reexportCache, 0) {
				resolved[name] = append(resolved[name], resolvedImportPathPrefix+reexport)
			}
		}
		resolved[name] = uniqueStrings(resolved[name])
	}
	if len(forwarders) == 0 {
		return resolved, resolved
	}
	calls = maps.Clone(resolved)
	for name, paths := range forwarders {
		// Keep terminal wildcard targets and authored specifiers for
		// external evidence. Never fall back to a barrel on a broken chain.
		var targets []string
		var found bool
		for _, module := range resolved[name] {
			if !slices.Contains(paths, module) {
				targets = append(targets, module)
				found = found || strings.HasPrefix(module, resolvedImportPathPrefix)
			}
		}
		if !found {
			targets = append(targets, missingTSPathAlias)
		}
		calls[name] = targets
	}
	return resolved, calls
}

func cachingContentReader(readContent contentReader) contentReader {
	type cached struct {
		content string
		ok      bool
	}
	cache := map[string]cached{}
	return func(path string) (string, bool) {
		if hit, ok := cache[path]; ok {
			return hit.content, hit.ok
		}
		content, ok := readContent(path)
		cache[path] = cached{content: content, ok: ok}
		return content, ok
	}
}

func resolveImportSpecPath(importingPath, module string, manifestImports manifestImportResolver, knownFiles map[string]bool, readContent contentReader) (string, bool) {
	switch {
	case isRelativeImportSpec(importingPath, module):
		if path, ok := resolveLocalImportWithAliases(importingPath, module, knownFiles, manifestImports.pythonAliases); ok {
			return path, true
		}
		if path, ok := resolveReadableLocalImport(importingPath, module, readContent); ok {
			return path, true
		}
		if jsImporterExtension(importExtension(importingPath)) {
			resolution, ok := manifestImports.resolveJSImport(importingPath, module)
			return resolution.Path, ok
		}
	default:
		if resolution, ok := manifestImports.resolve(importingPath, module); ok {
			return resolution.Path, true
		}
	}
	return "", false
}

// javaScriptReexportCandidate reports whether a path can carry JS/TS re-export
// syntax. Declaration files are included: `export { X } from "./y"` in a .d.ts
// is exactly the chain this resolution follows.
func javaScriptReexportCandidate(path string) bool {
	switch importExtension(path) {
	case ".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts":
		return true
	default:
		return false
	}
}

func resolvedJavaScriptReexportTargets(path, name string, manifestImports manifestImportResolver, knownFiles map[string]bool, readContent contentReader, seen map[string]bool, cache map[string][]string, depth int) []string {
	if path == "" || depth > 8 || seen[path] {
		return nil
	}
	// Only a JS/TS module can re-export (`export { x } from "./y"`), but this
	// ran for every resolved import in every language: it opened the target
	// file and scanned it for re-export syntax, recursing up to eight levels.
	// On a Rust repository that was 32% of a fast-profile snapshot spent
	// looking for JavaScript in `use` targets. Nothing downstream changes for
	// JS/TS, which still takes the same path.
	if !javaScriptReexportCandidate(path) {
		return nil
	}
	cacheKey := path + "\x00" + name
	if cached, ok := cache[cacheKey]; ok {
		return cached
	}
	seen[path] = true
	content, ok := readContent(path)
	if !ok {
		return nil
	}
	var out []string
	for _, reexport := range javascriptNamedReexportModulesForName(content, name) {
		targetPath, ok := resolveImportSpecPath(path, reexport, manifestImports, knownFiles, readContent)
		if !ok || targetPath == "" {
			continue
		}
		out = append(out, targetPath)
		out = append(out, resolvedJavaScriptReexportTargets(targetPath, name, manifestImports, knownFiles, readContent, seen, cache, depth+1)...)
	}
	out = append(out, resolvedJavaScriptStarReexportClosure(path, manifestImports, knownFiles, readContent, map[string]bool{}, cache, 0)...)
	out = uniqueStrings(out)
	cache[cacheKey] = out
	return out
}

func resolvedJavaScriptStarReexportClosure(path string, manifestImports manifestImportResolver, knownFiles map[string]bool, readContent contentReader, seen map[string]bool, cache map[string][]string, depth int) []string {
	if path == "" || depth > 8 || seen[path] {
		return nil
	}
	// Guarded like resolvedJavaScriptReexportTargets: today every caller is
	// already behind that gate, but this recurses into resolved targets and is
	// the other entry point, so it should not depend on the caller for it.
	if !javaScriptReexportCandidate(path) {
		return nil
	}
	cacheKey := "\x00star\x00" + path
	if cached, ok := cache[cacheKey]; ok {
		return cached
	}
	seen[path] = true
	content, ok := readContent(path)
	if !ok {
		return nil
	}
	var out []string
	for _, reexport := range javascriptStarReexportModules(content) {
		targetPath, ok := resolveImportSpecPath(path, reexport, manifestImports, knownFiles, readContent)
		if !ok || targetPath == "" {
			continue
		}
		out = append(out, targetPath)
		out = append(out, resolvedJavaScriptStarReexportClosure(targetPath, manifestImports, knownFiles, readContent, seen, cache, depth+1)...)
	}
	out = uniqueStrings(out)
	cache[cacheKey] = out
	return out
}

var jsDefaultDeclaration = regexp.MustCompile(`(?m)(?:^|[;}])\s*(?:export\s+default\s+|(?:module\s*\.\s*exports(?:\s*\.\s*default)?|exports\s*\.\s*default)\s*=\s*)(?:async\s+)?(?:function\s*\*?|class)\s+([A-Za-z_$][\w$]*)`)
var jsDefaultBinding = regexp.MustCompile(`(?m)(?:^|[;}])\s*(?:export\s+default\b\s*|(?:module\s*\.\s*exports(?:\s*\.\s*default)?|exports\s*\.\s*default)\s*=\s*)((?:\(\s*)*)([A-Za-z_$][\w$]*)((?:\s*\))*)[ \t\r]*(?:;|$)`)

// Leave the closing brace available as the next statement's boundary.
var jsLocalExportPattern = regexp.MustCompile(`(?m)(?:^|[;}])\s*export\s*\{([^}]+)`)
var jsExportFrom = regexp.MustCompile(`^\s*from\b`)
var jsNamedReexportPattern = regexp.MustCompile(`(?ms)^\s*export\s+(?:type\s+)?\{([^}]+)\}\s+from\s+['"]([^'"]+)['"]`)
var jsStarReexportPattern = regexp.MustCompile(`(?m)^\s*export\s+(?:type\s+)?(\*)\s+from\s+['"]([^'"]+)['"]`)

// Export lists can follow another statement on the same line. Scan masked
// source so comments and literals cannot introduce exports. A following
// "from" names a different module, not a local binding.
func jsLocalExportLists(code string) iter.Seq[string] {
	return func(yield func(string) bool) {
		for _, match := range jsLocalExportPattern.FindAllStringSubmatchIndex(code, -1) {
			tail, closed := strings.CutPrefix(code[match[1]:], "}")
			if !closed || jsExportFrom.MatchString(tail) {
				continue
			}
			if !yield(code[match[2]:match[3]]) {
				return
			}
		}
	}
}

// Local exports include named declarations, default bindings and CommonJS
// assignments.
func jsLocalExportAliases(path, source string) map[string]string {
	if !strings.Contains(source, "export") {
		return nil
	}
	defaults := strings.Contains(source, "default") || strings.Contains(source, "module")
	if !defaults && !strings.Contains(source, " as") {
		return nil
	}
	code := stripCodeLiteralsAndComments(source)
	out := map[string]string{}
	if name, _ := jsAnonymousDefault(path, code); name != "" {
		out["default"] = name
	} else if defaults {
		if match := jsDefaultDeclaration.FindStringSubmatch(code); match != nil {
			out["default"] = match[1]
		} else if match := jsDefaultBinding.FindStringSubmatch(code); match != nil && strings.Count(match[1], "(") == strings.Count(match[3], ")") {
			// Only balanced parentheses around a single identifier are transparent.
			out["default"] = match[2]
		}
	}
	for list := range jsLocalExportLists(code) {
		for _, item := range strings.Split(list, ",") {
			fields := strings.Fields(item)
			if len(fields) == 3 && fields[1] == "as" && fields[0] != "type" {
				local, name := fields[0], fields[2]
				if _, duplicate := out[name]; duplicate {
					local = ""
				}
				out[name] = local
			}
		}
	}
	return out
}

type jsReexport struct{ names, spec string }

// Match the quoted path on the original source, but require a live export
// statement and read the binding list from its byte-preserving code mask.
func jsReexports(content string, pattern *regexp.Regexp) []jsReexport {
	matches := pattern.FindAllStringSubmatchIndex(content, -1)
	if len(matches) == 0 {
		return nil
	}
	code := stripCodeLiteralsAndComments(content)
	var exports []jsReexport
	for _, match := range matches {
		if !strings.HasPrefix(strings.TrimSpace(code[match[0]:match[1]]), "export") {
			continue
		}
		exports = append(exports, jsReexport{
			names: code[match[2]:match[3]],
			spec:  content[match[4]:match[5]],
		})
	}
	return exports
}

func jsNamedReexport(content, name string) (string, string) {
	var member, spec string
	for _, match := range jsReexports(content, jsNamedReexportPattern) {
		for _, item := range strings.Split(match.names, ",") {
			original, exported := javascriptImportNames(item)
			if exported == name {
				if member != "" {
					return "", ""
				}
				member, spec = original, match.spec
			}
		}
	}
	return member, spec
}

func javascriptNamedReexportModulesForName(content, name string) []string {
	var modules []string
	for _, match := range jsReexports(content, jsNamedReexportPattern) {
		for _, item := range strings.Split(match.names, ",") {
			imported, local := javascriptImportNames(item)
			if imported == name || local == name {
				modules = append(modules, match.spec)
				break
			}
		}
	}
	return uniqueStrings(modules)
}

func javascriptStarReexportModules(content string) []string {
	var modules []string
	for _, match := range jsReexports(content, jsStarReexportPattern) {
		modules = append(modules, match.spec)
	}
	return uniqueStrings(modules)
}

func uniqueStrings(values []string) []string {
	seen := map[string]struct{}{}
	for _, value := range values {
		value = strings.TrimSpace(value)
		if value == "" {
			continue
		}
		seen[value] = struct{}{}
	}
	return sortedKeys(seen)
}

func importedJavaScriptBindings(content string) map[string][]jsImportBinding {
	bindings := map[string][]jsImportBinding{}
	add := func(local string, binding jsImportBinding) {
		local = strings.TrimSpace(local)
		if local == "" || binding.Module == "" {
			return
		}
		bindings[local] = append(bindings[local], binding)
	}
	constants := staticJSStringConstants(content)
	for _, match := range importedJavaScriptNamesNamedImport.FindAllStringSubmatch(content, -1) {
		for _, item := range strings.Split(match[1], ",") {
			imported, local := javascriptImportNames(item)
			add(local, jsImportBinding{Module: match[2], Imported: imported})
		}
	}
	for _, match := range importedJavaScriptNamesDefaultImport.FindAllStringSubmatch(content, -1) {
		add(match[1], jsImportBinding{Module: match[2], Imported: "default"})
	}
	for _, match := range importedJavaScriptNamesNamespaceImport.FindAllStringSubmatch(content, -1) {
		add(match[1], jsImportBinding{Module: match[2], Namespace: true})
	}
	for _, match := range importedJavaScriptNamesRequireNamed.FindAllStringSubmatch(content, -1) {
		for _, item := range strings.Split(match[1], ",") {
			imported, local := javascriptImportNames(item)
			add(local, jsImportBinding{Module: match[2], Imported: imported})
		}
	}
	for _, match := range importedJavaScriptNamesRequireDefault.FindAllStringSubmatch(content, -1) {
		add(match[1], jsImportBinding{Module: match[2]})
	}
	for _, match := range importedJavaScriptNamesRequireNamedExpr.FindAllStringSubmatch(content, -1) {
		if len(match) != 3 {
			continue
		}
		module, ok := staticStringExpressionValue(match[2], constants)
		if !ok {
			continue
		}
		for _, item := range strings.Split(match[1], ",") {
			imported, local := javascriptImportNames(item)
			add(local, jsImportBinding{Module: module, Imported: imported})
		}
	}
	for _, match := range importedJavaScriptNamesRequireDefaultExpr.FindAllStringSubmatch(content, -1) {
		if len(match) != 3 {
			continue
		}
		if module, ok := staticStringExpressionValue(match[2], constants); ok {
			add(match[1], jsImportBinding{Module: module})
		}
	}
	return bindings
}

func javascriptImportedLocalName(item string) string {
	_, local := javascriptImportNames(item)
	return local
}

func javascriptImportNames(item string) (string, string) {
	item = strings.TrimSpace(strings.TrimPrefix(strings.TrimSpace(item), "type "))
	if item == "" {
		return "", ""
	}
	if before, after, ok := strings.Cut(item, ":"); ok {
		return strings.TrimSpace(before), strings.TrimSpace(after)
	}
	parts := strings.Fields(item)
	if len(parts) == 0 {
		return "", ""
	}
	imported := parts[0]
	local := imported
	if len(parts) >= 3 && parts[len(parts)-2] == "as" {
		local = parts[len(parts)-1]
	}
	return imported, local
}

// pythonImportForm records the syntactic shape of a Python import binding so the
// dotted-call composer can resolve `alias.<tail>.fn()` from the form the binding
// was written with instead of guessing it back from the recorded module string.
// `from pkg import name` and `import pkg as name` record string-identical
// importsByName entries but mean different things; the form disambiguates them.
type pythonImportForm int

const (
	// pythonPlainImport: `import a.b` — the local name is the module's leading
	// segment, so the literal dotted call path `local.<tail>` names the module.
	// This is the zero value, so a nil/absent form map composes as a plain import
	// (the pure-string unit tests rely on that default).
	pythonPlainImport pythonImportForm = iota
	// pythonAliasRename: `import a.b as c` — the local name IS the module a.b, so
	// the terminal lives in module.<tail>.
	pythonAliasRename
	// pythonFromImport: `from pkg import name` — name is a member of pkg (a class,
	// function, or module-level value) unless pkg.name is a real submodule.
	pythonFromImport
)

func importedPythonNames(content string) map[string][]string {
	names, _ := importedPythonNamesAndForms(content)
	return names
}

type pythonFromImportStatement struct {
	line   int
	module string
	items  []string
}

var pythonFromImportRE = regexp.MustCompile(`(?s)^from\s+(\.*(?:[A-Za-z_][A-Za-z0-9_\.]*)?)(.*)$`)

// A relative import may put the import keyword directly after its leading
// dots (`from .import name`). Keep this ahead of pythonFromImportRE, whose
// module expression would otherwise greedily consume that keyword.
var pythonRelativeFromImportRE = regexp.MustCompile(`(?s)^from(?:\s+|\.)(\.*)import(.*)$`)

// pythonFromImportStatements parses the parenthesized and one-line forms of
// `from module import item [, item ...]`. The ordinary import scanners share
// it with the AST scope walker so multiline bindings cannot diverge between
// call resolution, import records, and router discovery.
func pythonFromImportStatements(content string) []pythonFromImportStatement {
	lines := strings.Split(content, "\n")
	var statements []pythonFromImportStatement
	for line := 0; line < len(lines); line++ {
		startLine := line
		text := strings.TrimLeft(lines[line], " \t")
		if strings.HasPrefix(strings.TrimSpace(text), "#") {
			continue
		}
		module, rawItems, ok := pythonFromImportParts(text)
		if !ok {
			continue
		}
		continued, validContinuation := pythonImportContinuationLine(rawItems)
		if !validContinuation {
			continue
		}
		var joinedItems strings.Builder
		joinedItems.WriteString(rawItems)
		if strings.HasPrefix(strings.TrimSpace(rawItems), "(") {
			depth := pythonImportParenDepthLine(rawItems)
			cursor := line
			for (depth > 0 || continued) && cursor+1 < len(lines) {
				nextLine := lines[cursor+1]
				if pythonImportContinuationStartsStatement(nextLine) || pythonImportContinuationHasNestedOpening(nextLine) {
					validContinuation = false
					break
				}
				cursor++
				joinedItems.WriteByte('\n')
				joinedItems.WriteString(nextLine)
				depth += pythonImportParenDepthLine(nextLine)
				continued, validContinuation = pythonImportContinuationLine(nextLine)
				if !validContinuation {
					break
				}
			}
			if !validContinuation || depth != 0 || continued {
				continue
			}
			line = cursor
		} else if continued {
			cursor := line
			depth := 0
			grouped := false
			for (continued || depth > 0) && cursor+1 < len(lines) {
				nextLine := lines[cursor+1]
				groupStart := depth == 0 && !grouped && strings.HasPrefix(strings.TrimSpace(nextLine), "(")
				if ((depth == 0 || continued) && pythonImportContinuationTargetEmpty(nextLine)) || pythonImportContinuationStartsStatement(nextLine) || (!groupStart && pythonImportContinuationHasNestedOpening(nextLine)) {
					validContinuation = false
					break
				}
				cursor++
				joinedItems.WriteByte('\n')
				joinedItems.WriteString(nextLine)
				if groupStart {
					grouped = true
				}
				depth += pythonImportParenDepthLine(nextLine)
				continued, validContinuation = pythonImportContinuationLine(nextLine)
				if !validContinuation {
					break
				}
			}
			if !validContinuation || continued || depth != 0 {
				continue
			}
			line = cursor
		}
		items := pythonFromImportItems(joinedItems.String())
		if len(items) > 0 {
			statements = append(statements, pythonFromImportStatement{line: startLine, module: module, items: items})
		}
	}
	return statements
}

func pythonFromImportParts(text string) (module, items string, ok bool) {
	if matches := pythonRelativeFromImportRE.FindStringSubmatch(text); len(matches) == 3 {
		dots := matches[1]
		if strings.HasPrefix(text, "from.") {
			dots = "." + dots
		}
		if dots != "" && (len(matches[2]) == 0 || !isPythonImportNameByte(matches[2][0])) {
			if len(matches[2]) == 0 || strings.ContainsRune(" \t\r\n(*\\", rune(matches[2][0])) {
				return dots, matches[2], true
			}
		}
	}
	matches := pythonFromImportRE.FindStringSubmatch(text)
	if len(matches) != 3 {
		return "", "", false
	}
	module = strings.TrimSpace(matches[1])
	rest := strings.TrimLeft(matches[2], " \t\r\n")
	if module == "" || !strings.HasPrefix(rest, "import") {
		return "", "", false
	}
	after := len("import")
	if after < len(rest) && isPythonImportNameByte(rest[after]) {
		return "", "", false
	}
	return module, rest[after:], true
}

func isPythonImportNameByte(b byte) bool {
	return b == '_' || (b >= 'a' && b <= 'z') || (b >= 'A' && b <= 'Z') || (b >= '0' && b <= '9') || b >= 0x80
}

func pythonImportParenDepthLine(line string) int {
	line = strings.SplitN(line, "#", 2)[0]
	return strings.Count(line, "(") - strings.Count(line, ")")
}

// pythonImportContinuationLine reports whether a physical import line
// explicitly continues and whether its backslash placement is syntactically
// valid. A backslash before a comment does not continue Python source.
func pythonImportContinuationLine(line string) (continued, valid bool) {
	code, _, hasComment := strings.Cut(line, "#")
	slash := strings.LastIndex(code, "\\")
	if slash < 0 {
		return false, true
	}
	if strings.TrimSuffix(code[slash+1:], "\r") != "" {
		return false, false
	}
	if hasComment {
		return false, false
	}
	return true, true
}

func pythonImportContinuationTargetEmpty(line string) bool {
	line = strings.TrimSpace(line)
	return line == "" || strings.HasPrefix(line, "#")
}

func pythonImportContinuationStartsStatement(line string) bool {
	line = strings.TrimSpace(line)
	for _, keyword := range []string{"from", "import"} {
		if strings.HasPrefix(line, keyword) && (len(line) == len(keyword) || line[len(keyword)] == ' ' || line[len(keyword)] == '\t' || line[len(keyword)] == '.') {
			return true
		}
	}
	return false
}

func pythonImportContinuationHasNestedOpening(line string) bool {
	line = strings.SplitN(line, "#", 2)[0]
	return strings.Contains(line, "(")
}

func pythonFromImportItems(items string) []string {
	var uncommented []string
	for _, line := range strings.Split(items, "\n") {
		line = strings.SplitN(line, "#", 2)[0]
		line = strings.TrimSuffix(strings.TrimSpace(line), "\\")
		uncommented = append(uncommented, line)
	}
	items = strings.TrimSpace(strings.Join(uncommented, "\n"))
	if strings.HasPrefix(items, "(") {
		items = strings.TrimSpace(strings.TrimPrefix(items, "("))
		items = strings.TrimSpace(strings.TrimSuffix(items, ")"))
	}
	var out []string
	for _, item := range strings.Split(items, ",") {
		item = strings.TrimSpace(item)
		if item != "" {
			out = append(out, item)
		}
	}
	return out
}

var importedPythonNamesAndFormsImportRe = regexp.MustCompile(`^\s*import\s+(.+)$`)

// importedPythonNamesAndForms is the single parser shared by importedPythonNames
// and importedPythonImportForms, so the module strings and their recorded forms
// can never drift apart.
func importedPythonNamesAndForms(content string) (map[string][]string, map[string]map[string]pythonImportForm) {
	imports := map[string][]string{}
	forms := map[string]map[string]pythonImportForm{}
	recordForm := func(local, module string, form pythonImportForm) {
		if forms[local] == nil {
			forms[local] = map[string]pythonImportForm{}
		}
		forms[local][module] = form
	}
	fromByLine := map[int]pythonFromImportStatement{}
	for _, statement := range pythonFromImportStatements(content) {
		fromByLine[statement.line] = statement
	}
	for lineNumber, text := range strings.Split(content, "\n") {
		if statement, ok := fromByLine[lineNumber]; ok {
			for _, item := range statement.items {
				name, alias := parsePythonImportItem(item)
				if name == "" || name == "*" {
					continue
				}
				local := alias
				if local == "" {
					local = name
				}
				importedModule := pythonFromImportModuleSpec(statement.module, name)
				imports[local] = append(imports[local], importedModule)
				recordForm(local, importedModule, pythonFromImport)
			}
			continue
		}
		line := strings.TrimSpace(text)
		if strings.HasPrefix(line, "#") {
			continue
		}
		if matches := importedPythonNamesAndFormsImportRe.FindStringSubmatch(pythonDirectImportStatement(line)); len(matches) == 2 {
			for _, item := range strings.Split(matches[1], ",") {
				module, alias := parsePythonImportItem(item)
				if module == "" {
					continue
				}
				local := alias
				form := pythonAliasRename
				if local == "" {
					local = strings.Split(module, ".")[0]
					form = pythonPlainImport
				}
				imports[local] = append(imports[local], module)
				recordForm(local, module, form)
			}
			continue
		}
	}
	return imports, forms
}

func pythonDirectImportStatement(line string) string {
	end := len(line)
	for _, terminator := range []byte{'#', ';'} {
		if index := strings.IndexByte(line, terminator); index >= 0 && index < end {
			end = index
		}
	}
	return strings.TrimSpace(line[:end])
}

func parsePythonImportItem(item string) (name, alias string) {
	item = strings.TrimSpace(item)
	if item == "" {
		return "", ""
	}
	parts := strings.Fields(item)
	if len(parts) >= 3 && parts[len(parts)-2] == "as" {
		return parts[0], parts[len(parts)-1]
	}
	return parts[0], ""
}

func pythonFromImportModuleSpec(module, imported string) string {
	module = strings.TrimSpace(module)
	imported = strings.TrimSpace(imported)
	if strings.HasPrefix(module, ".") && strings.Trim(module, ".") == "" && imported != "" {
		return module + imported
	}
	return module
}

func importedNameMatchesFile(modules []string, importingPath, targetPath string) bool {
	if len(modules) == 0 {
		return false
	}
	// Resolved modules (including JS/TS re-exports) take precedence
	// over basename guesses from the authored specifier.
	ext := importExtension(importingPath)
	if jsImporterExtension(ext) || (ext == ".py" && configuredAliases().pythonImportUsesAlias(importingPath, targetPath, modules)) {
		authoritative := false
		for _, module := range modules {
			if module == missingTSPathAlias {
				authoritative = true
			} else if path, ok := strings.CutPrefix(module, resolvedImportPathPrefix); ok {
				if path == targetPath {
					return true
				}
				authoritative = true
			}
		}
		if authoritative {
			return false
		}
	}
	for _, module := range modules {
		if importModuleMatchesFile(module, importingPath, targetPath) {
			return true
		}
	}
	return false
}

func goImportTestFile(path string) bool {
	return strings.HasSuffix(strings.TrimSuffix(path, filepath.Ext(path)), "_test")
}

func sameGoImportPackage(module, target string) bool {
	return !goImportTestFile(target) && filepath.ToSlash(filepath.Dir(module)) == filepath.ToSlash(filepath.Dir(target))
}

func importModuleMatchesFile(module, importingPath, targetPath string) bool {
	module = strings.TrimSpace(module)
	if module == "" {
		return false
	}
	targetPath = filepath.ToSlash(targetPath)
	// A resolved entry (tagged by resolvedImportedNameModules) is an exact
	// repository-relative file path, so it matches exactly — for every
	// language. Suffix matching would also select generated mirrors such as
	// `deno/lib/helpers/x.ts` for resolved `src/helpers/x.ts`, or
	// `src/cli/config/mod.rs` for resolved `src/config/mod.rs`. Go is the one
	// semantic exception: a Go import names a package — every non-test .go
	// file in a directory — and resolveGoImport records one representative
	// file per package, so a resolved .go entry matches any importable
	// sibling in its directory.
	if resolved, ok := strings.CutPrefix(module, resolvedImportPathPrefix); ok {
		resolved = filepath.ToSlash(resolved)
		if importExtension(resolved) == ".go" && importExtension(targetPath) == ".go" {
			return sameGoImportPackage(resolved, targetPath)
		}
		return resolved == targetPath
	}
	// Authored JS/TS specifiers may themselves name an exact file (a path
	// alias or deep import ending in a source extension); match those exactly
	// for the same mirror-avoidance reason. Relative specs (leading ".") are
	// handled below.
	if !strings.HasPrefix(module, ".") {
		switch strings.ToLower(filepath.Ext(module)) {
		case ".js", ".jsx", ".ts", ".tsx":
			return filepath.ToSlash(module) == targetPath
		}
	}
	if strings.Contains(module, ".") && !strings.Contains(module, "/") {
		dottedPath := strings.ReplaceAll(module, ".", "/")
		target := strings.TrimSuffix(targetPath, filepath.Ext(targetPath))
		if target == dottedPath || strings.HasSuffix(target, "/"+dottedPath) {
			return true
		}
		if parent := filepath.ToSlash(filepath.Dir(dottedPath)); parent != "." && parent != "" {
			targetDir := filepath.ToSlash(filepath.Dir(targetPath))
			if targetDir == parent || strings.HasSuffix(targetDir, "/"+parent) {
				return true
			}
		}
	}
	if strings.HasPrefix(module, ".") {
		if importExtension(importingPath) == ".py" && pythonRelativeModuleMatchesFile(module, importingPath, targetPath) {
			return true
		}
		if dottedRelativeModuleStemMatchesFile(module, targetPath) {
			return true
		}
		base := filepath.ToSlash(filepath.Join(filepath.Dir(importingPath), module))
		target := strings.TrimSuffix(targetPath, filepath.Ext(targetPath))
		return target == base || (strings.HasSuffix(target, "/index") && strings.TrimSuffix(target, "/index") == base)
	}
	if importExtension(module) == ".go" && importExtension(targetPath) == ".go" {
		return sameGoImportPackage(module, targetPath)
	}
	module = strings.TrimPrefix(module, "@/")
	module = strings.TrimPrefix(module, "src/")
	module = strings.TrimSuffix(filepath.ToSlash(module), filepath.Ext(module))
	target := strings.TrimSuffix(targetPath, filepath.Ext(targetPath))
	return strings.HasSuffix(target, module) || strings.HasSuffix(target, "/"+module) || target == module
}

func pythonRelativeModuleMatchesFile(module, importingPath, targetPath string) bool {
	level := 0
	for level < len(module) && module[level] == '.' {
		level++
	}
	if level == 0 || level == len(module) {
		return false
	}
	dir := filepath.Dir(importingPath)
	for i := 1; i < level; i++ {
		dir = filepath.Dir(dir)
	}
	base := filepath.ToSlash(filepath.Join(dir, strings.ReplaceAll(module[level:], ".", "/")))
	target := strings.TrimSuffix(filepath.ToSlash(targetPath), filepath.Ext(targetPath))
	return target == base || strings.HasSuffix(target, "/"+base)
}

func dottedRelativeModuleStemMatchesFile(module, targetPath string) bool {
	stem := jsModuleSpecifierStem(module)
	if !strings.Contains(stem, ".") {
		return false
	}
	parts := strings.Split(stem, ".")
	if len(parts) < 2 {
		return false
	}
	exportedModule := strings.TrimSpace(parts[len(parts)-1])
	targetBase := strings.TrimSuffix(filepath.Base(targetPath), filepath.Ext(targetPath))
	return exportedModule != "" && targetBase == exportedModule
}

func jsModuleSpecifierStem(module string) string {
	base := filepath.Base(filepath.ToSlash(module))
	for _, suffix := range []string{".d.ts", ".d.tsx", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"} {
		if strings.HasSuffix(base, suffix) {
			return strings.TrimSuffix(base, suffix)
		}
	}
	return strings.TrimSuffix(base, filepath.Ext(base))
}

// rustCodegenMacroStart matches the opening of a Rust code-generation macro
// invocation (`quote! { ... }`, `quote_block! { ... }`, etc.). The bodies of
// these macros are token templates for generated code, not calls executed by
// the surrounding function, so identifiers inside them must not produce CALLS
// edges (e.g. serde_derive's `_serde::Serializer::serialize_struct(...)` inside
// quote! wrongly resolved to the local `fn serialize_struct`).
var rustCodegenMacroStart = regexp.MustCompile(`\b(?:quote|quote_block|quote_spanned|parse_quote|parse_quote_spanned)\s*!\s*[\[({]`)

// matchDelimiter returns the index of the delimiter that closes the opening
// bracket at openIdx, tracking nesting of the same bracket family, or -1.
func matchDelimiter(b []byte, openIdx int) int {
	open := b[openIdx]
	var close byte
	switch open {
	case '(':
		close = ')'
	case '{':
		close = '}'
	case '[':
		close = ']'
	default:
		return -1
	}
	depth := 0
	for i := openIdx; i < len(b); i++ {
		switch b[i] {
		case open:
			depth++
		case close:
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

var callLikeIdentifiersCall = regexp.MustCompile(`\b([A-Za-z_$][A-Za-z0-9_$]*)\s*(?:<[^>\n;{}()]*>)?\(`)

func callLikeIdentifiers(content, language string) map[string]struct{} {
	stripped := stripCodeLiteralsAndComments(content)
	if language == "Python" {
		// Python uses # line comments and triple-quoted strings. The generic
		// C-family masker intentionally does not consume either, which allowed
		// examples in comments and docstrings (for example `Path("-")`) to
		// become real CALLS/CONSTRUCTS edges when a same-named repository symbol
		// happened to exist. Reuse the Python-aware, length-preserving masker
		// before scanning bare call expressions.
		stripped = stripPythonLiteralsAndComments(content)
	}
	identifiers := map[string]struct{}{}
	for _, match := range callLikeIdentifiersCall.FindAllStringSubmatchIndex(stripped, -1) {
		if len(match) < 4 {
			continue
		}
		start := match[2]
		name := stripped[match[2]:match[3]]
		if callNameIgnored(stripped, start, name, language) {
			continue
		}
		identifiers[name] = struct{}{}
	}
	return identifiers
}

func callNameIgnored(content string, start int, name, language string) bool {
	for i := start - 1; i >= 0; i-- {
		switch content[i] {
		case ' ', '\t', '\n', '\r':
			continue
		case '.':
			return true
		default:
			i = -1
		}
	}
	switch name {
	case "if", "for", "while", "switch", "catch", "function", "return", "typeof", "sizeof":
		return true
	case "append", "cap", "close", "complex", "copy", "delete", "imag", "len", "make", "new", "panic", "print", "println", "real", "recover":
		return true
	case "Array", "Boolean", "Date", "Error", "Map", "Math", "Number", "Object", "Promise", "RegExp", "Request", "Response", "Set", "String", "URL", "URLSearchParams":
		// JS/browser globals; a call to these names is almost never a call to a
		// repo symbol in a JS-family file. Dart is different: names like Request
		// and Response are ordinary user classes (dart:core has no such globals),
		// and resolution only fires when a repo symbol actually matches — so the
		// blanket skip would silently drop Dart constructor calls.
		return language != "Dart"
	default:
		return false
	}
}

// maskFSharpBlockComments blanks `(* ... *)` comment bodies, preserving length and
// line structure so every offset around them is unchanged.
//
// The generic literal/comment stripper does not know this form, so a commented
// pipeline -- `(* xs |> helper *)` -- reached the F# scanners and emitted a CALLS edge
// to a function the code does not call. Commented-out code is the shape most likely to
// contain a call, which is what makes the fabrication easy to hit.
//
// F# block comments NEST, so the scan counts depth rather than stopping at the first
// `*)`; a single-pass strip would end the mask early and expose the tail of an outer
// comment. Line comments are already handled by the generic stripper.
func maskFSharpBlockComments(text string) string {
	if !strings.Contains(text, "(*") {
		return text
	}
	return maskFSharpSource(text, true, false)
}

// maskFSharpLiteralsAndLineComments blanks F# STRING and CHARACTER literal
// bodies and `//` line comments, preserving length and line structure.
//
// The F# call scanners used stripCodeLiteralsAndComments, which is shared by
// thirty-odd languages and models none of F#'s literal forms. A triple-quoted
// string is raw -- it ends only at the next `"""` -- but the generic stripper
// pairs quotes two at a time, so `let s = """a " x |> helper """` left
// `x |> helper` standing as code and the pipeline scanner emitted a CALLS edge
// to a function the file never calls. The same held for anything a verbatim or
// triple-quoted literal spanned a newline to reach, because the generic
// stripper abandons a string at the first line break, and for `""` preceded by
// a backslash, which it consumed as an escape a verbatim string does not have.
// It went wrong in the other direction too: F# spells a generic type parameter
// with the same apostrophe as a character literal, so `'T` opened a literal
// that closed on the next `'` on the line and blanked the real pipeline between
// them -- `let run (xs: 'T list) = xs |> other 'a'` lost its call to `other`.
//
// The state machine that already reads these forms correctly is the block
// comment masker's, so it is shared rather than reimplemented. Only literals
// are blanked here: `(* ... *)` is left exactly as it was, because in
// production this runs on a block that maskFSharpBlockComments has already
// masked, and on raw input the pipeline scanner deliberately matches its dotted
// sibling instead of diverging from it.
func maskFSharpLiteralsAndLineComments(text string) string {
	return maskFSharpSource(text, false, true)
}

// fsharpLiteral is the F# string form the masker is currently inside.
//
// `dollars` is the number of `$` sigils the literal opened with, and it is the
// width of its interpolation delimiter: `$"{x}"` holds an expression in ONE
// brace, `$$"""{{x}}"""` in two. Zero means the literal is not interpolated and
// has no holes at all.
type fsharpLiteral struct {
	verbatim bool
	triple   bool
	dollars  int
}

// fsharpHole is an OPEN interpolation hole: the literal to resume when it
// closes, how deeply bracketed the expression inside it currently is, and
// whether the scan has passed the `,`/`:` that ends the expression and begins
// the alignment/format text.
type fsharpHole struct {
	lit    fsharpLiteral
	nested int
	format bool
}

// maskFSharpSource walks F# source once, tracking the block comment depth and
// the literal it is inside, and blanks whichever of the two the caller asked
// for. Blanking is always length- and line-preserving.
//
// The holes of an INTERPOLATED string are the exception: they are not literal
// text, they are expressions the compiler evaluates, so `$"{value |> normalize}"`
// really does call normalize. Blanking the whole literal deleted that call and
// every other one written in a hole. Only the literal text around a hole is
// blanked; the expression inside it is left standing as the code it is, and a
// hole is entered by leaving string state entirely, so a string nested inside
// one (`$"{f (g "a |> helper")}"`) is masked by the same machine.
//
// What is deliberately NOT modelled: a run of `{` longer than the delimiter in
// a `$$`-style raw literal is read as escapes plus one opener, which is the
// rule F# states for `$` and merely extends to the wider delimiter; and the
// alignment/format text after an unbracketed `,` or `:` is blanked as the
// literal text it is, so a `::`, `:>` or `:?` operator is spelled out here to
// keep a cons or a cast from being mistaken for one.
func maskFSharpSource(text string, blankComments, blankLiterals bool) string {
	out := []byte(text)
	blank := func(from, to int) {
		if blankLiterals {
			maskBytes(out, from, to)
		}
	}
	depth := 0
	inString := false
	var cur fsharpLiteral
	var holes []fsharpHole
	for i := 0; i < len(out); i++ {
		if inString {
			start := i
			if cur.dollars > 0 && out[i] == '{' {
				// A run of `{` inside an interpolated literal either OPENS A
				// HOLE or is an escaped brace. Either way the braces themselves
				// are literal syntax and go; what follows an opener is code.
				run := fsharpBraceRun(out, i, '{')
				blank(start, i+run)
				i += run - 1
				if fsharpHoleOpens(run, cur.dollars) {
					holes = append(holes, fsharpHole{lit: cur})
					inString = false
				}
				continue
			}
			switch {
			case cur.triple:
				// A TRIPLE-QUOTED string is raw and ends only at the next
				// `"""`, so the unescaped quotes it exists to hold are
				// ordinary content. Ending it at the first one left the rest
				// of the literal being read as code: `"""a " (* b"""`
				// opened a block comment that never closed, and every genuine
				// pipeline after it was blanked away.
				if out[i] == '"' && i+2 < len(out) && out[i+1] == '"' && out[i+2] == '"' {
					i += 2
					inString = false
				}
			case !cur.verbatim && out[i] == '\\' && i+1 < len(out):
				// An escape consumes the next byte, so a `\"` does not end the
				// string and expose the code after it to the comment scanner.
				i++
			case out[i] == '"':
				if cur.verbatim && i+1 < len(out) && out[i+1] == '"' {
					i++ // "" is one escaped quote inside a verbatim string
					blank(start, i+1)
					continue
				}
				inString = false
			}
			blank(start, i+1)
			continue
		}
		if n := len(holes); n > 0 && depth == 0 {
			hole := &holes[n-1]
			if out[i] == '}' && hole.nested == 0 && fsharpBraceRun(out, i, '}') >= hole.lit.dollars {
				// The hole CLOSES: its delimiter is literal syntax, and the
				// text after it is literal text again.
				blank(i, i+hole.lit.dollars)
				i += hole.lit.dollars - 1
				cur, inString = hole.lit, true
				holes = holes[:n-1]
				continue
			}
			if hole.format {
				blank(i, i+1)
				continue
			}
			switch out[i] {
			case '(', '[', '{':
				hole.nested++
			case ')', ']', '}':
				if hole.nested > 0 {
					hole.nested--
				}
			case ',', ':':
				// `,` and `:` end the expression and begin the alignment and
				// FORMAT text, which is literal: a date format's dots
				// (`$"{d:yyyy.MM.dd}"`) would otherwise read as a qualified
				// call. `::`, `:>` and `:?` are operators, not a format.
				if out[i] == ':' && i+1 < len(out) && (out[i+1] == ':' || out[i+1] == '>' || out[i+1] == '?') {
					i++
					continue
				}
				// Only a TOP-LEVEL separator begins the format text. Inside a
				// bracket the same byte is ordinary code -- the argument comma
				// of `$"{f(a, b) |> normalize}"`, the type annotation of
				// `$"{(v: int) |> normalize}"` -- and reading it as a format
				// did not merely blank that hole: the `)` that followed was
				// blanked too, so `nested` never came back to zero, the hole
				// never closed, and every byte after it in the masked text was
				// blanked as literal. One nested comma deleted the call in the
				// hole and every call written after it.
				if hole.nested > 0 {
					break
				}
				hole.format = true
				blank(i, i+1)
				continue
			}
		}
		switch {
		case depth == 0 && out[i] == '/' && i+1 < len(out) && out[i+1] == '/':
			// A LINE COMMENT is not code, and it is the likeliest place in a
			// file for a lone `"` -- prose, or a quoted word. Counting that
			// quote as a string opener left the scan stuck inside a string for
			// the rest of the block, so a `(* xs |> helper *)` below it was
			// never masked and the pipeline scanner emitted a CALLS edge to a
			// function the code does not call.
			start := i
			for i+1 < len(out) && out[i+1] != '\n' {
				i++
			}
			blank(start, i+1)
		case depth == 0 && out[i] == '\'':
			// A CHARACTER LITERAL is one token: the quote in `'"'` opens
			// nothing. Reading it as a string opener stranded the scan the same
			// way a line comment did. F# spells generic type parameters with
			// the same leading apostrophe (`'T`, `'a`) and allows a trailing
			// one in identifiers (`f'`), so only a well-formed literal is
			// consumed and anything else is left exactly as before -- blanking
			// a `'T` and everything up to the next apostrophe is how the
			// generic stripper deleted real calls.
			if end := fsharpCharLiteralEnd(out, i); end > i {
				blank(i, end+1)
				i = end
			}
		case depth == 0 && out[i] == '"':
			// A STRING is not code. `let marker = "(*"` used to open a comment
			// that never closed, and the rest of the block -- every real
			// pipeline in it -- was blanked away, dropping those calls silently.
			start := i
			prefix, lit := fsharpLiteralPrefix(out, i)
			cur, inString = lit, true
			// `@"""x"""` is a VERBATIM string whose `""` are escaped
			// quotes, not a triple-quoted one, so the `@` is read first and
			// only an unprefixed `"""` opens the raw form.
			if !cur.verbatim && i+2 < len(out) && out[i+1] == '"' && out[i+2] == '"' {
				cur.triple = true
				i += 2
			}
			// The `$` and `@` sigils belong to the literal, not to the code
			// around it.
			blank(prefix, start)
			blank(start, i+1)
		case i+1 < len(out) && out[i] == '(' && out[i+1] == '*':
			depth++
			if blankComments {
				out[i], out[i+1] = ' ', ' '
			}
			i++
		case depth > 0 && i+1 < len(out) && out[i] == '*' && out[i+1] == ')':
			depth--
			if blankComments {
				out[i], out[i+1] = ' ', ' '
			}
			i++
		case depth > 0 && blankComments:
			// The line structure is load-bearing: callers index the masked copy
			// at offsets they read from the original, and entity line numbers
			// are counted in it. maskBytes leaves BOTH break bytes alone --
			// blanking a lone `\r` inside a comment, which this branch used to
			// do, breaks that invariant on a CRLF file.
			maskBytes(out, i, i+1)
		}
	}
	return string(out)
}

// fsharpLiteralPrefix reads the `$` and `@` sigils in front of the quote at
// `quote`, returning where they start and the literal form they describe.
//
// The number of `$` is load-bearing: it sets how many braces open a hole, so
// `$$"""{{x}}"""` is read with a two-brace delimiter and its single braces stay
// literal text. `@` may come on either side of the `$` (`$@"..."`, `@$"..."`).
func fsharpLiteralPrefix(out []byte, quote int) (int, fsharpLiteral) {
	var lit fsharpLiteral
	start := quote
	for start > 0 && (out[start-1] == '$' || out[start-1] == '@') {
		start--
		if out[start] == '$' {
			lit.dollars++
		} else {
			lit.verbatim = true
		}
	}
	return start, lit
}

// fsharpBraceRun counts the run of `brace` bytes starting at i.
func fsharpBraceRun(out []byte, i int, brace byte) int {
	run := 0
	for i+run < len(out) && out[i+run] == brace {
		run++
	}
	return run
}

// fsharpHoleOpens reports whether a run of `run` opening braces in a literal
// whose delimiter is `dollars` wide opens an interpolation hole.
//
// In a one-`$` literal `{{` is an ESCAPED brace, so pairs cancel and only an
// odd brace is left to open a hole -- `$"{{x}}"` prints `{x}` and calls
// nothing. The same rule read at the wider delimiter covers `$$`.
func fsharpHoleOpens(run, dollars int) bool {
	if dollars == 1 {
		return run%2 == 1
	}
	return run >= dollars
}

// fsharpCharLiteralEnd returns the index of the closing quote of the F#
// character literal starting at the apostrophe at i, or -1 when that apostrophe
// is not one. F# reuses the apostrophe for generic type parameters (`'T`) and
// permits it inside identifiers (`f'`), so the shape is checked rather than
// assumed: a bare `'` is left untouched and the caller's state is unchanged.
func fsharpCharLiteralEnd(b []byte, i int) int {
	if i+2 >= len(b) {
		return -1
	}
	if b[i+1] == '\\' {
		// An escape runs to the closing quote: `'\n'`, `'\''`, `'\u0041'`,
		// `'\U0001F600'`. Bounded so a stray backslash cannot swallow the file.
		for j := i + 2; j < len(b) && j <= i+12; j++ {
			if b[j] == '\n' || b[j] == '\r' {
				return -1
			}
			if b[j] == '\'' {
				return j
			}
		}
		return -1
	}
	if b[i+1] == '\'' || b[i+1] == '\n' || b[i+1] == '\r' {
		return -1
	}
	if b[i+2] == '\'' {
		return i + 2
	}
	return -1
}

func stripCodeLiteralsAndComments(content string) string {
	bytes := []byte(content)
	for i := 0; i < len(bytes); i++ {
		switch bytes[i] {
		case '"', '\'':
			quote := bytes[i]
			for j := i + 1; j < len(bytes); j++ {
				if bytes[j] == '\n' || bytes[j] == '\r' {
					i = j
					break
				}
				if bytes[j] == '\\' {
					j++
					continue
				}
				if bytes[j] == quote {
					maskBytes(bytes, i, j+1)
					i = j
					break
				}
			}
		case '`':
			for j := i + 1; j < len(bytes); j++ {
				if bytes[j] == '\\' {
					j++
					continue
				}
				if bytes[j] == '`' {
					maskBytes(bytes, i, j+1)
					i = j
					break
				}
			}
		case '/':
			if i+1 >= len(bytes) {
				continue
			}
			switch bytes[i+1] {
			case '/':
				j := i + 2
				for j < len(bytes) && bytes[j] != '\n' && bytes[j] != '\r' {
					j++
				}
				maskBytes(bytes, i, j)
				i = j
			case '*':
				j := i + 2
				for j+1 < len(bytes) && !(bytes[j] == '*' && bytes[j+1] == '/') {
					j++
				}
				if j+1 < len(bytes) {
					j += 2
				}
				maskBytes(bytes, i, j)
				i = j
			}
		}
	}
	return string(bytes)
}

func maskBytes(bytes []byte, start, end int) {
	if start < 0 {
		start = 0
	}
	if end > len(bytes) {
		end = len(bytes)
	}
	for i := start; i < end; i++ {
		if bytes[i] != '\n' && bytes[i] != '\r' {
			bytes[i] = ' '
		}
	}
}

var (
	routeLiteralRe            = regexp.MustCompile(`["'](/[A-Za-z0-9_\-/{}\[\]:.]*)["']`)
	staticRouteConcatRe       = regexp.MustCompile(`\b([A-Za-z_$][A-Za-z0-9_$]*)\s*\+\s*["']([^"']*)["']`)
	staticStringAssignRe      = regexp.MustCompile(`(?m)\b(?:(?:const|let|var)\s+)?([A-Za-z_$][A-Za-z0-9_$]*)\s*(?::[^=\n]+)?=\s*([^\n;]+)`)
	staticTemplateHoleRe      = regexp.MustCompile(`\$\{\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*\}`)
	staticPythonFStringHoleRe = regexp.MustCompile(`\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}`)
	routeCallExpressionRe     = regexp.MustCompile(`(?i)\b(?:get|post|put|patch|delete|head|options|route|handle|handlefunc|group|mapping|getmapping|postmapping|putmapping|deletemapping|patchmapping|requestmapping)\s*\(\s*([^,\n)]+)`)
	// routingCallRe marks a line as a route registration: an HTTP-verb or
	// routing method call, or a mapping decorator, immediately before "(".
	// Requiring this context next to the path literal avoids treating every
	// path-like string (URLs, file paths, test data) as a handled route.
	routingCallRe = regexp.MustCompile(`(?i)\b(get|post|put|patch|delete|head|options|route|handle|handlefunc|group|mapping|getmapping|postmapping|putmapping|deletemapping|patchmapping|requestmapping)\s*\(`)
)

// routeLiterals extracts route paths that appear on a line carrying routing
// context, so plain path-like string literals are not misreported as handled
// routes.
func routeLiterals(content string) []string {
	return routeLiteralsWithConstants(content, staticStringConstants(content))
}

func routeLiteralsWithConstants(content string, constants map[string]string) []string {
	seen := map[string]struct{}{}
	for _, line := range strings.Split(content, "\n") {
		if !routingCallRe.MatchString(line) || httpClientRe.MatchString(line) {
			continue // skip client HTTP calls; those are HTTP_CALLS, not routes
		}
		for _, match := range routeCallExpressionRe.FindAllStringSubmatch(line, -1) {
			if len(match) == 2 {
				if route, ok := staticRouteExpressionValue(match[1], constants); ok {
					seen[route] = struct{}{}
				}
			}
		}
		for _, match := range staticRouteConcatRe.FindAllStringSubmatch(line, -1) {
			if len(match) == 3 && constants[match[1]] != "" {
				seen[joinRoutePaths(constants[match[1]], match[2])] = struct{}{}
			}
		}
		for _, match := range routeLiteralRe.FindAllStringSubmatchIndex(line, -1) {
			if len(match) >= 4 {
				if routeLiteralPartOfConcat(line, match[0], match[1]) {
					continue
				}
				seen[normalizeRouteParamSyntax(line[match[2]:match[3]])] = struct{}{}
			}
		}
	}
	return sortedKeys(seen)
}

var jsHTTPVerbCall = regexp.MustCompile(`\b(get|post|put|patch|delete|head|options)\s*\(`)
var jsHTTPWrapper = regexp.MustCompile(`(?m)^\s*export\s+(?:(?:async\s+)?function\s+|(?:const|let|var)\s+)(get|post|put|patch|delete|head|options)\s*(?:=\s*(?:async\s+)?)?(?:<[^>\n]+>\s*)?(?:\([^)]*\)|[\w$]+)\s*(?::\s*[^={;\n]+)?\s*(?:=>\s*)?(?:\{\s*return\s+)?(?:await\s+)?([\w$]+)(?:\.(\w+))?\s*(?:<[^>\n]+>\s*)?\(`)
var jsAxiosInstance = regexp.MustCompile(`(?m)^\s*(?:const|let|var)\s+([\w$]+)\s*=\s*axios\.create\s*\(`)

// goHTTPRouteRelations returns the Go route relations with a named local
// handler, the inline-handler relations (attributed to the enclosing symbol),
// and per file the byte spans of every route argument the pass decided.
func goHTTPRouteRelations(files []FileRecord, recordsByFile map[string][]SymbolRecord, readContent contentReader, constantsByFile *fileStringConstants) ([]expressRouteRelation, []expressRouteRelation, map[string][][2]int, []PartialFailure) {
	var relations, inline []expressRouteRelation
	var failures []PartialFailure
	masks := map[string][][2]int{}
	// seen and inlineSeen map an edge (symbol, route) to its index in
	// relations or inline. The route id is the path, so a second ServeMux
	// method on the same path and symbol ("GET /x" and "DELETE /x") is the
	// same edge: its method is added to that edge's evidence instead.
	seen := map[string]int{}
	inlineSeen := map[string]int{}
	for _, file := range files {
		if !strings.EqualFold(filepath.Ext(file.Path), ".go") {
			continue
		}
		content, ok := readContent(file.Path)
		if !ok {
			continue
		}
		handlers := map[string]SymbolRecord{}
		for _, symbol := range recordsByFile[file.Path] {
			if typeLikeKind(symbol.Kind) {
				continue
			}
			if _, exists := handlers[symbol.Name]; !exists {
				handlers[symbol.Name] = symbol
			}
			if symbol.QualifiedName != "" {
				if _, exists := handlers[symbol.QualifiedName]; !exists {
					handlers[symbol.QualifiedName] = symbol
				}
			}
		}
		detail := goRouteRegistrationsDetailed(content, constantsByFile.forFile(file.Path, content))
		if detail.parseFailed {
			failures = append(failures, PartialFailure{
				Code: "E_PARSE_ERROR", Severity: "warning", FilePath: file.Path,
				EffectOnCompleteness: "Go route binding parse failed; only conservative named-handler token recovery retained and generic route-literal fallback omitted",
				Detail:               "Go parser rejected the source, including package-clause recovery",
			})
		}
		if detail.exhausted {
			failures = append(failures, PartialFailure{
				Code:                 "E_GO_ROUTE_BUDGET_EXCEEDED",
				Severity:             "warning",
				FilePath:             file.Path,
				EffectOnCompleteness: "Go route analysis exceeded its work budget; HANDLES_ROUTE relations and literal fallback omitted for this file",
				Detail:               "Scoped Go receiver and middleware resolution exhausted its bounded step budget",
			})
		}
		if len(detail.masks) > 0 {
			masks[file.Path] = detail.masks
		}
		inlineRegs := detail.inline
		for _, registration := range detail.regs {
			if _, ok := resolveRouteHandlerSymbol(handlers, registration.Handler); !ok {
				// A named handler that is not a symbol here (a local variable,
				// another package's function): attributed to the enclosing
				// symbol like an inline handler, never dropped to the bare path.
				inlineRegs = append(inlineRegs, goRouteInline{Route: registration.Route, Method: registration.method, Offset: registration.offset, Unplaced: registration.Unplaced})
			}
		}
		// Line lookup by binary search over the file's newline offsets, computed once: counting
		// newlines up to each registration was quadratic in a file with many inline handlers.
		var newlines []int
		if len(inlineRegs) > 0 {
			newlines = newlineOffsets(content)
		}
		for _, registration := range inlineRegs {
			from, ok := goRouteEnclosingSymbol(recordsByFile[file.Path], lineAtOffset(newlines, registration.Offset))
			if !ok {
				continue
			}
			key := from.ID + "\x00" + registration.Route
			if index, ok := inlineSeen[key]; ok {
				goRouteAddMethodEvidence(&inline[index].Relation, registration.Method, goRouteMethodDetail(registration.Method, registration.Route))
				if !registration.Unplaced {
					goRouteMarkPlaced(&inline[index].Relation, 0.7, "pattern", goRouteInlineReason)
				}
				continue
			}
			inlineSeen[key] = len(inline)
			relation := RelationRecord{
				RecordType:    "relation",
				FromID:        from.ID,
				ToID:          externalID("route", registration.Route),
				Type:          "HANDLES_ROUTE",
				Confidence:    0.7,
				Reason:        goRouteInlineReason,
				RelationScope: "external",
				Resolution:    "pattern",
				TargetKind:    "route",
				Evidence: []Evidence{{
					Kind:      "go_router_inline",
					FilePath:  from.FilePath,
					StartLine: from.StartLine,
					EndLine:   from.EndLine,
					Detail:    goRouteMethodDetail(registration.Method, registration.Route),
				}},
				WarningCodes: []string{},
			}
			if registration.Unplaced {
				goRouteMarkUnplaced(&relation)
			}
			inline = append(inline, expressRouteRelation{Route: registration.Route, Handler: from, Relation: relation})
		}
		for _, registration := range detail.regs {
			handler, ok := resolveRouteHandlerSymbol(handlers, registration.Handler)
			if !ok {
				continue
			}
			key := handler.ID + "\x00" + registration.Route
			if index, ok := seen[key]; ok {
				goRouteAddMethodEvidence(&relations[index].Relation, registration.method, registration.Detail)
				if !registration.Unplaced {
					goRouteMarkPlaced(&relations[index].Relation, 0.86, "exact", goRouteNamedReason)
				}
				continue
			}
			seen[key] = len(relations)
			relation := RelationRecord{
				RecordType:    "relation",
				FromID:        handler.ID,
				ToID:          externalID("route", registration.Route),
				Type:          "HANDLES_ROUTE",
				Confidence:    0.86,
				Reason:        goRouteNamedReason,
				RelationScope: "external",
				Resolution:    "exact",
				TargetKind:    "route",
				Evidence: []Evidence{{
					Kind:      registration.EvidenceKind,
					FilePath:  handler.FilePath,
					StartLine: handler.StartLine,
					EndLine:   handler.EndLine,
					Detail:    registration.Detail,
				}},
				WarningCodes: []string{},
			}
			if registration.Unplaced {
				goRouteMarkUnplaced(&relation)
			}
			relations = append(relations, expressRouteRelation{Route: registration.Route, Handler: handler, Relation: relation})
		}
	}
	sort.Slice(relations, func(i, j int) bool {
		if relations[i].Route != relations[j].Route {
			return relations[i].Route < relations[j].Route
		}
		return relations[i].Handler.ID < relations[j].Handler.ID
	})
	return relations, inline, masks, failures
}

// goRouteAddMethodEvidence records one more ServeMux method registration of
// an edge that already exists: a copy of its first evidence with this
// registration's detail. A registration without a method, or a detail the
// edge already carries, adds nothing, so other frameworks' edges are unchanged.
func goRouteAddMethodEvidence(relation *RelationRecord, method, detail string) {
	if method == "" || len(relation.Evidence) == 0 {
		return
	}
	for _, evidence := range relation.Evidence {
		if evidence.Detail == detail {
			return
		}
	}
	evidence := relation.Evidence[0]
	evidence.Detail = detail
	relation.Evidence = append(relation.Evidence, evidence)
}

// goRouteUnplacedWarning marks a Go route whose router is served under a
// prefix the source does not show (a struct-field router, a router parameter
// of a mountable root type, a router handed to a wrapper): the route is the
// path relative to that router and may lack a leading prefix.
const goRouteUnplacedWarning = "ROUTE_PREFIX_UNRESOLVED"

// goRouteMarkUnplaced lowers an unplaced route's confidence by 0.2 (0.86 to
// 0.66 for a named handler, 0.7 to 0.5 for an enclosing symbol), resolves it
// as a pattern, and names the open prefix in the reason and warning code.
func goRouteMarkUnplaced(relation *RelationRecord) {
	relation.Confidence = math.Round((relation.Confidence-0.2)*100) / 100
	relation.Resolution = "pattern"
	relation.Reason += "; the router's mount prefix is not visible, so the route is relative to it and may be incomplete"
	relation.WarningCodes = append(relation.WarningCodes, goRouteUnplacedWarning)
}

// goRouteMarkPlaced undoes goRouteMarkUnplaced when a duplicate registration
// of the same edge has a visible prefix: one placed registration proves the
// route, whichever of the two the file happens to list first.
func goRouteMarkPlaced(relation *RelationRecord, confidence float64, resolution, reason string) {
	if !goRouteRelationUnplaced(*relation) {
		return
	}
	relation.Confidence = confidence
	relation.Resolution = resolution
	relation.Reason = reason
	codes := relation.WarningCodes[:0]
	for _, code := range relation.WarningCodes {
		if code != goRouteUnplacedWarning {
			codes = append(codes, code)
		}
	}
	relation.WarningCodes = codes
}

// Reasons of placed Go route edges, before goRouteMarkUnplaced extends them.
const (
	goRouteNamedReason  = "Go net/http route registration resolved to local handler"
	goRouteInlineReason = "Go route registration with an inline handler; route composed from its router, attributed to the enclosing symbol"
)

// goRouteRelationUnplaced reports a relation goRouteMarkUnplaced marked.
func goRouteRelationUnplaced(relation RelationRecord) bool {
	for _, code := range relation.WarningCodes {
		if code == goRouteUnplacedWarning {
			return true
		}
	}
	return false
}

// goRouteEnclosingSymbol is the innermost non-type symbol spanning line.
func goRouteEnclosingSymbol(symbols []SymbolRecord, line int) (SymbolRecord, bool) {
	var best SymbolRecord
	found := false
	for _, symbol := range symbols {
		if typeLikeKind(symbol.Kind) || symbol.StartLine > line || symbol.EndLine < line {
			continue
		}
		if !found || symbol.EndLine-symbol.StartLine < best.EndLine-best.StartLine {
			best, found = symbol, true
		}
	}
	return best, found
}

// goRouteMaskContent blanks the given byte spans (newlines kept).
func goRouteMaskContent(content string, spans [][2]int) string {
	masked := []byte(content)
	for _, span := range spans {
		for i := span[0]; i < span[1] && i < len(masked); i++ {
			if masked[i] != '\n' {
				masked[i] = ' '
			}
		}
	}
	return string(masked)
}

func goHTTPRouteRegistrations(content string, constants map[string]string) []goHTTPRouteRegistration {
	// Registrations are read from real call expressions with their receiver's
	// prefix resolved at the call: see go_route_binding.go.
	return goRouteRegistrations(content, constants)
}

func resolveRouteHandlerSymbol(handlers map[string]SymbolRecord, expr string) (SymbolRecord, bool) {
	expr = strings.TrimSpace(expr)
	if handler, ok := handlers[expr]; ok {
		return handler, true
	}
	if !strings.Contains(expr, ".") {
		return SymbolRecord{}, false
	}
	_, member, ok := strings.Cut(expr, ".")
	if !ok || member == "" || strings.Contains(member, ".") {
		return SymbolRecord{}, false
	}
	var found SymbolRecord
	seen := map[string]bool{}
	for name, handler := range handlers {
		if seen[handler.ID] {
			continue
		}
		if name == member || strings.HasSuffix(name, "."+member) {
			found = handler
			seen[handler.ID] = true
		}
	}
	if len(seen) == 1 {
		return found, true
	}
	return SymbolRecord{}, false
}

var (
	djangoIncludeMountsStringRe = regexp.MustCompile(`\bpath\s*\(\s*([rRuUbB]*["'][^"']*["'])\s*,\s*include\s*\(\s*([rRuUbB]*["'][^"']*["'])`)
	djangoIncludeMountsTargetRe = regexp.MustCompile(`\bpath\s*\(\s*([rRuUbB]*["'][^"']*["'])\s*,\s*include\s*\(\s*([A-Za-z_][A-Za-z0-9_]*(?:\.urlpatterns)?)\s*[\),]`)
)

var pythonTornadoRouteRegistrationsRouteTupleRe = regexp.MustCompile(`\(\s*((?:[rRuUbB]*)?["'][^"']+["'])\s*,\s*([A-Za-z_][A-Za-z0-9_]*)\b`)

var (
	pythonTornadoRoutePatternValueNamedCaptureRe   = regexp.MustCompile(`\(\?P<([A-Za-z_][A-Za-z0-9_]*)>[^)]*\)`)
	pythonTornadoRoutePatternValueUnnamedCaptureRe = regexp.MustCompile(`\([^)]*\)`)
)

var (
	laravelRouteRegistrationsArrayRe  = regexp.MustCompile(`(?is)\bRoute::(?:get|post|put|patch|delete|options|any)\s*\(\s*["']([^"']+)["']\s*,\s*\[\s*([A-Za-z_\\][A-Za-z0-9_\\]*)::class\s*,\s*["']([A-Za-z_][A-Za-z0-9_]*)["']\s*\]`)
	laravelRouteRegistrationsStringRe = regexp.MustCompile(`(?is)\bRoute::(?:get|post|put|patch|delete|options|any)\s*\(\s*["']([^"']+)["']\s*,\s*["']([A-Za-z_\\][A-Za-z0-9_\\]*)@([A-Za-z_][A-Za-z0-9_]*)["']`)
)

var laravelPrefixGroupsRe = regexp.MustCompile(`(?is)Route::prefix\s*\(\s*["']([^"']+)["']\s*\)\s*->\s*group\s*\(\s*function\s*\(\)\s*\{(.*?)\}\s*\);`)

var (
	laravelControllerGroupsRe           = regexp.MustCompile(`(?is)\bRoute::((?:(?:prefix|controller)\s*\([^)]*\)\s*->\s*)+)group\s*\(\s*function\s*\(\)\s*\{(.*?)\}\s*\);`)
	laravelControllerGroupsPrefixRe     = regexp.MustCompile(`(?is)\bprefix\s*\(\s*["']([^"']+)["']\s*\)`)
	laravelControllerGroupsControllerRe = regexp.MustCompile(`(?is)\bcontroller\s*\(\s*([A-Za-z_\\][A-Za-z0-9_\\]*)::class\s*\)`)
)

var laravelControllerGroupMethodRouteReRe = regexp.MustCompile(`(?is)\bRoute::(?:get|post|put|patch|delete|options|any)\s*\(\s*["']([^"']+)["']\s*,\s*["']([A-Za-z_][A-Za-z0-9_]*)["']`)

var (
	railsRouteRegistrationsToRe         = regexp.MustCompile(`(?is)\b(?:get|post|put|patch|delete|match)\s+["']([^"']+)["']\s*,\s*to:\s*["']([A-Za-z0-9_/]+)#([A-Za-z_][A-Za-z0-9_]*)["']`)
	railsRouteRegistrationsHashRocketRe = regexp.MustCompile(`(?is)\b(?:get|post|put|patch|delete|match)\s+["']([^"']+)["']\s*=>\s*["']([A-Za-z0-9_/]+)#([A-Za-z_][A-Za-z0-9_]*)["']`)
)

var railsNestedResourceBlocksRe = regexp.MustCompile(`(?ims)^\s*resources\s+:([A-Za-z_][A-Za-z0-9_]*)([^\n]*)\s+do\s*(.*?)^\s*end\b`)

var railsScopedRouteBlocksRe = regexp.MustCompile(`(?ims)^\s*(scope\s+["']([^"']+)["']|namespace\s+:([A-Za-z_][A-Za-z0-9_]*))\s+do\s*(.*?)^\s*end\b`)

var railsResourceDeclarationsRe = regexp.MustCompile(`(?m)^\s*resources\s+:([A-Za-z_][A-Za-z0-9_]*)(?:\s*,\s*(.*))?$`)

var railsResourceActionsRe = regexp.MustCompile(`[:'",\[\]]`)

func routeLiteralPartOfConcat(line string, start, end int) bool {
	before := strings.TrimSpace(line[:start])
	after := strings.TrimSpace(line[end:])
	return strings.HasSuffix(before, "+") || strings.HasPrefix(after, "+")
}

func staticStringConstants(content string) map[string]string {
	// One scan collects the assignment candidates; the fixed-point passes that
	// chase constant-to-constant references (`B = A + "/x"`) then iterate over
	// the candidates in memory. The scan used to run INSIDE the loop,
	// re-matching the entire file — every assignment-shaped line, not just
	// string ones — on each pass, for a match list that cannot change between
	// iterations: only the resolution map does. Measured at ~5% of full-profile
	// snapshot CPU on a large Go repository before the hoist.
	matches := staticStringAssignRe.FindAllStringSubmatch(content, -1)
	constants := map[string]string{}
	for i := 0; i < 5; i++ {
		changed := false
		for _, match := range matches {
			if len(match) != 3 {
				continue
			}
			value, ok := staticStringExpressionValue(match[2], constants)
			if !ok {
				continue
			}
			if constants[match[1]] == value {
				continue
			}
			constants[match[1]] = value
			changed = true
		}
		if !changed {
			break
		}
	}
	return constants
}

type jsRouterMount struct {
	Receiver string
	Prefix   string
	Target   string
}

type jsFastifyPluginMount struct {
	Prefix string
	Target string
}

type jsRouterRoute struct {
	Receiver string
	Route    string
	Handler  string
}

type expressRouteRelation struct {
	Route    string
	Handler  SymbolRecord
	Relation RelationRecord
}

type goHTTPRouteRegistration struct {
	Route            string
	Handler          string
	EvidenceKind     string
	Detail           string
	AllowTypeHandler bool
	// Unplaced (Go route pass only): the router's serving prefix is not
	// visible, so Route is relative to it and may lack a leading prefix.
	Unplaced bool
	// offset of the registration call in the file (Go route pass only).
	offset int
	// method a net/http ServeMux pattern restricts the route to (Go route
	// pass only; "" for any method).
	method string
}

type jsImportBinding struct {
	Module    string
	Imported  string
	Namespace bool
}

type pythonRouterMount struct {
	Prefix string
	Target string
}

type pythonRouterTarget struct {
	File     string
	Receiver string
}

type pythonImportBinding struct {
	Module   string
	Imported string
}

type pythonRouterRoute struct {
	Receiver string
	Route    string
	Handler  SymbolRecord
}

var (
	jsRouterMountsRe         = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\.(?:use|route)\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)`)
	jsRouterMountsKoaMountRe = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\.use\s*\(\s*mount\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\.routes\s*\(\s*\)\s*\)\s*\)`)
	jsRouterMountsKoaUseRe   = regexp.MustCompile(`\b([A-Za-z_$][\w$]*)\.use\s*\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\.routes\s*\(\s*\)\s*\)`)
)

func jsRouterMounts(block string, constants map[string]string) []jsRouterMount {
	var mounts []jsRouterMount
	for _, match := range jsRouterMountsRe.FindAllStringSubmatch(block, -1) {
		if len(match) != 4 {
			continue
		}
		prefix, ok := staticRouteExpressionValue(match[2], constants)
		if ok {
			mounts = append(mounts, jsRouterMount{Receiver: match[1], Prefix: prefix, Target: match[3]})
		}
	}
	for _, match := range jsRouterMountsKoaMountRe.FindAllStringSubmatch(block, -1) {
		if len(match) != 4 {
			continue
		}
		prefix, ok := staticRouteExpressionValue(match[2], constants)
		if ok {
			mounts = append(mounts, jsRouterMount{Receiver: match[1], Prefix: prefix, Target: match[3]})
		}
	}
	for _, match := range jsRouterMountsKoaUseRe.FindAllStringSubmatch(block, -1) {
		if len(match) == 3 {
			mounts = append(mounts, jsRouterMount{Receiver: match[1], Prefix: "/", Target: match[2]})
		}
	}
	return mounts
}

var (
	jsFastifyPluginMountsRe  = regexp.MustCompile(`(?is)\b[A-Za-z_$][\w$]*\.register\s*\(\s*([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?)\s*,\s*\{([^}]*)\}`)
	jsFastifyPluginMountsRe2 = regexp.MustCompile(`(?is)\bprefix\s*:\s*([^,\n}]+)`)
)

func jsFastifyPluginMounts(block string, constants map[string]string) []jsFastifyPluginMount {
	var mounts []jsFastifyPluginMount
	for _, match := range jsFastifyPluginMountsRe.FindAllStringSubmatch(block, -1) {
		if len(match) != 3 {
			continue
		}
		options := match[2]
		prefixMatch := jsFastifyPluginMountsRe2.FindStringSubmatch(options)
		if len(prefixMatch) != 2 {
			continue
		}
		prefix, ok := staticRouteExpressionValue(prefixMatch[1], constants)
		if ok {
			mounts = append(mounts, jsFastifyPluginMount{Prefix: prefix, Target: match[1]})
		}
	}
	return mounts
}

func jsFastifyPluginRoutes(content string, constants map[string]string, symbols []SymbolRecord) map[string][]jsRouterRoute {
	lines := strings.Split(content, "\n")
	routes := map[string][]jsRouterRoute{}
	for _, symbol := range symbols {
		if typeLikeKind(symbol.Kind) {
			continue
		}
		block := symbolBlockFromLines(lines, symbol)
		for _, route := range jsRouterRoutes(block, constants) {
			if route.Handler != "" {
				routes[symbol.Name] = append(routes[symbol.Name], route)
			}
		}
	}
	return routes
}

func jsRouterRoutes(block string, constants map[string]string) []jsRouterRoute {
	jsHandlerExpr := `[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)?`
	re := regexp.MustCompile(`(?i)\b([A-Za-z_$][\w$]*)\.(get|post|put|patch|delete|head|options)\s*\(\s*([^,\n)]+)(?:\s*,\s*(` + jsHandlerExpr + `))?`)
	prefixes := jsRouterConstructorPrefixes(block, constants)
	var routes []jsRouterRoute
	for _, match := range re.FindAllStringSubmatch(block, -1) {
		if len(match) != 5 {
			continue
		}
		route, ok := staticRouteExpressionValue(match[3], constants)
		if ok {
			if prefix := prefixes[match[1]]; prefix != "" {
				route = joinRoutePaths(prefix, route)
			}
			routes = append(routes, jsRouterRoute{Receiver: match[1], Route: route, Handler: match[4]})
		}
	}
	return routes
}

var (
	jsRouterConstructorPrefixesRe  = regexp.MustCompile(`(?is)\b(?:const|let|var)?\s*([A-Za-z_$][\w$]*)\s*=\s*new\s+(?:[A-Za-z_$][\w$]*\.)?(?:Router|KoaRouter)\s*\(\s*\{([^}]*)\}\s*\)`)
	jsRouterConstructorPrefixesRe2 = regexp.MustCompile(`(?:^|,)\s*prefix\s*(?:,|$)`)
)

func jsRouterConstructorPrefixes(block string, constants map[string]string) map[string]string {
	prefixes := map[string]string{}
	for _, match := range jsRouterConstructorPrefixesRe.FindAllStringSubmatch(block, -1) {
		if len(match) != 3 {
			continue
		}
		prefixMatch := jsFastifyPluginMountsRe2.FindStringSubmatch(match[2])
		if len(prefixMatch) == 2 {
			prefix, ok := staticRouteExpressionValue(prefixMatch[1], constants)
			if !ok {
				continue
			}
			prefixes[match[1]] = prefix
			continue
		}
		if jsRouterConstructorPrefixesRe2.MatchString(strings.TrimSpace(match[2])) {
			if prefix, ok := staticRouteExpressionValue("prefix", constants); ok {
				prefixes[match[1]] = prefix
			}
		}
	}
	return prefixes
}

func staticRouteExpressionValue(expr string, constants map[string]string) (string, bool) {
	value, ok := staticStringExpressionValue(expr, constants)
	if !ok || !strings.HasPrefix(value, "/") {
		return "", false
	}
	return normalizeRouteParamSyntax(value), true
}

func staticStringExpressionValue(expr string, constants map[string]string) (string, bool) {
	expr = strings.TrimSpace(strings.TrimSuffix(strings.TrimSpace(expr), ";"))
	if expr == "" {
		return "", false
	}
	if value, ok := staticPythonFStringValue(expr, constants); ok {
		return value, true
	}
	if (strings.HasPrefix(expr, `"`) && strings.HasSuffix(expr, `"`)) || (strings.HasPrefix(expr, `'`) && strings.HasSuffix(expr, `'`)) {
		if parts := splitStaticConcatExpression(expr); len(parts) > 1 {
			return staticConcatStringValue(parts, constants)
		}
		return strings.Trim(expr, `"'`), true
	}
	if strings.HasPrefix(expr, "`") && strings.HasSuffix(expr, "`") {
		return staticTemplateStringValue(expr, constants)
	}
	if value, ok := staticTaggedTemplateStringValue(expr, constants); ok {
		return value, true
	}
	if value, ok := staticArrayJoinStringValue(expr, constants); ok {
		return value, true
	}
	if value, ok := staticPathJoinStringValue(expr, constants); ok {
		return value, true
	}
	if value, ok := staticURLPathnameStringValue(expr, constants); ok {
		return value, true
	}
	if parts := splitStaticConcatExpression(expr); len(parts) > 1 {
		return staticConcatStringValue(parts, constants)
	}
	if value := constants[expr]; value != "" {
		return value, true
	}
	return "", false
}

func staticTemplateStringValue(expr string, constants map[string]string) (string, bool) {
	body := strings.TrimSuffix(strings.TrimPrefix(expr, "`"), "`")
	ok := true
	value := staticTemplateHoleRe.ReplaceAllStringFunc(body, func(hole string) string {
		match := staticTemplateHoleRe.FindStringSubmatch(hole)
		if len(match) != 2 || constants[match[1]] == "" {
			ok = false
			return ""
		}
		return constants[match[1]]
	})
	if !ok || strings.Contains(value, "${") {
		return "", false
	}
	return value, true
}

func staticPythonFStringValue(expr string, constants map[string]string) (string, bool) {
	expr = strings.TrimSpace(expr)
	lower := strings.ToLower(expr)
	prefixLen := 0
	switch {
	case strings.HasPrefix(lower, "fr\"") || strings.HasPrefix(lower, "rf\"") || strings.HasPrefix(lower, "fr'") || strings.HasPrefix(lower, "rf'"):
		prefixLen = 2
	case strings.HasPrefix(lower, "f\"") || strings.HasPrefix(lower, "f'"):
		prefixLen = 1
	default:
		return "", false
	}
	if len(expr) <= prefixLen+1 {
		return "", false
	}
	quote := expr[prefixLen]
	if (quote != '"' && quote != '\'') || expr[len(expr)-1] != quote {
		return "", false
	}
	body := expr[prefixLen+1 : len(expr)-1]
	ok := true
	value := staticPythonFStringHoleRe.ReplaceAllStringFunc(body, func(hole string) string {
		match := staticPythonFStringHoleRe.FindStringSubmatch(hole)
		if len(match) != 2 || constants[match[1]] == "" {
			ok = false
			return ""
		}
		return constants[match[1]]
	})
	if !ok || strings.ContainsAny(value, "{}") {
		return "", false
	}
	return value, true
}

func staticTaggedTemplateStringValue(expr string, constants map[string]string) (string, bool) {
	const rawTag = "String.raw"
	if !strings.HasPrefix(expr, rawTag+"`") || !strings.HasSuffix(expr, "`") {
		return "", false
	}
	return staticTemplateStringValue(strings.TrimPrefix(expr, rawTag), constants)
}

func staticArrayJoinStringValue(expr string, constants map[string]string) (string, bool) {
	expr = strings.TrimSpace(expr)
	if !strings.HasPrefix(expr, "[") {
		return "", false
	}
	arrayEnd := findMatchingStaticDelimiter(expr, 0, '[', ']')
	if arrayEnd < 0 {
		return "", false
	}
	rest := strings.TrimSpace(expr[arrayEnd+1:])
	if !strings.HasPrefix(rest, ".join") {
		return "", false
	}
	call := strings.TrimSpace(strings.TrimPrefix(rest, ".join"))
	if !strings.HasPrefix(call, "(") {
		return "", false
	}
	callEnd := findMatchingStaticDelimiter(call, 0, '(', ')')
	if callEnd < 0 || strings.TrimSpace(call[callEnd+1:]) != "" {
		return "", false
	}
	separator := ","
	arg := strings.TrimSpace(call[1:callEnd])
	if arg != "" {
		value, ok := staticStringExpressionValue(arg, constants)
		if !ok {
			return "", false
		}
		separator = value
	}
	body := strings.TrimSpace(expr[1:arrayEnd])
	if body == "" {
		return "", true
	}
	items := splitTopLevelStaticComma(body)
	if len(items) == 0 {
		return "", false
	}
	values := make([]string, 0, len(items))
	for _, item := range items {
		value, ok := staticStringExpressionValue(item, constants)
		if !ok {
			return "", false
		}
		values = append(values, value)
	}
	return strings.Join(values, separator), true
}

func staticPathJoinStringValue(expr string, constants map[string]string) (string, bool) {
	expr = strings.TrimSpace(expr)
	call := ""
	switch {
	case strings.HasPrefix(expr, "path.join"):
		call = strings.TrimSpace(strings.TrimPrefix(expr, "path.join"))
	case strings.HasPrefix(expr, "path.posix.join"):
		call = strings.TrimSpace(strings.TrimPrefix(expr, "path.posix.join"))
	default:
		return "", false
	}
	if !strings.HasPrefix(call, "(") {
		return "", false
	}
	callEnd := findMatchingStaticDelimiter(call, 0, '(', ')')
	if callEnd < 0 || strings.TrimSpace(call[callEnd+1:]) != "" {
		return "", false
	}
	args := splitTopLevelStaticComma(call[1:callEnd])
	if len(args) == 0 {
		return "", false
	}
	values := make([]string, 0, len(args))
	for _, arg := range args {
		value, ok := staticStringExpressionValue(arg, constants)
		if !ok {
			return "", false
		}
		values = append(values, value)
	}
	return joinStaticPathSegments(values), true
}

func joinStaticPathSegments(values []string) string {
	var out string
	for _, value := range values {
		value = strings.TrimSpace(value)
		if value == "" {
			continue
		}
		if out == "" {
			out = strings.TrimRight(value, "/")
			if out == "" && strings.HasPrefix(value, "/") {
				out = "/"
			}
			continue
		}
		segment := strings.Trim(value, "/")
		if segment == "" {
			continue
		}
		out = strings.TrimRight(out, "/") + "/" + segment
	}
	if out == "" {
		return "."
	}
	return out
}

func staticURLPathnameStringValue(expr string, constants map[string]string) (string, bool) {
	expr = strings.TrimSpace(expr)
	if !strings.HasPrefix(expr, "new URL") {
		return "", false
	}
	call := strings.TrimSpace(strings.TrimPrefix(expr, "new URL"))
	if !strings.HasPrefix(call, "(") {
		return "", false
	}
	callEnd := findMatchingStaticDelimiter(call, 0, '(', ')')
	if callEnd < 0 || strings.TrimSpace(call[callEnd+1:]) != ".pathname" {
		return "", false
	}
	args := splitTopLevelStaticComma(call[1:callEnd])
	if len(args) == 0 {
		return "", false
	}
	value, ok := staticStringExpressionValue(args[0], constants)
	if !ok || !strings.HasPrefix(value, "/") {
		return "", false
	}
	return value, true
}

func staticConcatStringValue(parts []string, constants map[string]string) (string, bool) {
	var value string
	for _, part := range parts {
		part = strings.TrimSpace(part)
		var piece string
		switch {
		case (strings.HasPrefix(part, `"`) && strings.HasSuffix(part, `"`)) || (strings.HasPrefix(part, `'`) && strings.HasSuffix(part, `'`)):
			piece = strings.Trim(part, `"'`)
		case strings.HasPrefix(part, "`") && strings.HasSuffix(part, "`"):
			resolved, ok := staticTemplateStringValue(part, constants)
			if !ok {
				return "", false
			}
			piece = resolved
		default:
			if constants[part] == "" {
				return "", false
			}
			piece = constants[part]
		}
		if value == "" {
			value = piece
			continue
		}
		value += piece
	}
	return value, true
}

func splitStaticConcatExpression(expr string) []string {
	var parts []string
	var b strings.Builder
	quote := rune(0)
	templateDepth := 0
	escaped := false
	for _, r := range expr {
		if quote != 0 {
			b.WriteRune(r)
			if escaped {
				escaped = false
				continue
			}
			if r == '\\' {
				escaped = true
				continue
			}
			if quote == '`' {
				switch r {
				case '{':
					if strings.HasSuffix(b.String(), "${") {
						templateDepth++
					}
				case '}':
					if templateDepth > 0 {
						templateDepth--
					}
				}
			}
			if r == quote && templateDepth == 0 {
				quote = 0
			}
			continue
		}
		switch r {
		case '\'', '"', '`':
			quote = r
			b.WriteRune(r)
		case '+':
			part := strings.TrimSpace(b.String())
			if part == "" {
				return nil
			}
			parts = append(parts, part)
			b.Reset()
		default:
			b.WriteRune(r)
		}
	}
	part := strings.TrimSpace(b.String())
	if part == "" {
		return nil
	}
	parts = append(parts, part)
	return parts
}

func splitTopLevelStaticComma(expr string) []string {
	var parts []string
	var b strings.Builder
	quote := rune(0)
	escaped := false
	parenDepth := 0
	bracketDepth := 0
	braceDepth := 0
	templateDepth := 0
	for _, r := range expr {
		if quote != 0 {
			b.WriteRune(r)
			if escaped {
				escaped = false
				continue
			}
			if r == '\\' {
				escaped = true
				continue
			}
			if quote == '`' {
				switch r {
				case '{':
					if strings.HasSuffix(b.String(), "${") {
						templateDepth++
					}
				case '}':
					if templateDepth > 0 {
						templateDepth--
					}
				}
			}
			if r == quote && templateDepth == 0 {
				quote = 0
			}
			continue
		}
		switch r {
		case '\'', '"', '`':
			quote = r
			b.WriteRune(r)
		case '(':
			parenDepth++
			b.WriteRune(r)
		case ')':
			if parenDepth == 0 {
				return nil
			}
			parenDepth--
			b.WriteRune(r)
		case '[':
			bracketDepth++
			b.WriteRune(r)
		case ']':
			if bracketDepth == 0 {
				return nil
			}
			bracketDepth--
			b.WriteRune(r)
		case '{':
			braceDepth++
			b.WriteRune(r)
		case '}':
			if braceDepth == 0 {
				return nil
			}
			braceDepth--
			b.WriteRune(r)
		case ',':
			if parenDepth == 0 && bracketDepth == 0 && braceDepth == 0 {
				part := strings.TrimSpace(b.String())
				if part == "" {
					return nil
				}
				parts = append(parts, part)
				b.Reset()
				continue
			}
			b.WriteRune(r)
		default:
			b.WriteRune(r)
		}
	}
	if quote != 0 || parenDepth != 0 || bracketDepth != 0 || braceDepth != 0 {
		return nil
	}
	part := strings.TrimSpace(b.String())
	if part == "" {
		return nil
	}
	parts = append(parts, part)
	return parts
}

func findMatchingStaticDelimiter(expr string, start int, open, close rune) int {
	if start < 0 || start >= len(expr) || rune(expr[start]) != open {
		return -1
	}
	return matchingStaticDelimiterAfterOpen(expr, start+1, open, close)
}

func matchingStaticDelimiterAfterOpen(expr string, start int, open, close rune) int {
	depth := 1
	quote := rune(0)
	escaped := false
	templateDepth := 0
	for off, r := range expr[start:] {
		i := start + off
		if quote != 0 {
			if escaped {
				escaped = false
				continue
			}
			if r == '\\' {
				escaped = true
				continue
			}
			if quote == '`' {
				switch r {
				case '{':
					prefix := expr[:i]
					if strings.HasSuffix(prefix, "${") {
						templateDepth++
					}
				case '}':
					if templateDepth > 0 {
						templateDepth--
					}
				}
			}
			if r == quote && templateDepth == 0 {
				quote = 0
			}
			continue
		}
		switch r {
		case '\'', '"', '`':
			quote = r
		case open:
			depth++
		case close:
			depth--
			if depth == 0 {
				return i
			}
		}
	}
	return -1
}

func splitJavaScriptMember(value string) (string, string) {
	before, after, ok := strings.Cut(strings.TrimSpace(value), ".")
	if !ok {
		return strings.TrimSpace(value), ""
	}
	return strings.TrimSpace(before), strings.TrimSpace(after)
}

func crossFileExpressRouterRelations(files []FileRecord, recordsByFile map[string][]SymbolRecord, readContent contentReader, knownFiles map[string]bool, stop func() bool) []expressRouteRelation {
	routesByFile := map[string][]jsRouterRoute{}
	pluginRoutesByFile := map[string]map[string][]jsRouterRoute{}
	mountsByFile := map[string][]jsRouterMount{}
	pluginMountsByFile := map[string][]jsFastifyPluginMount{}
	importBindingsByFile := map[string]map[string][]jsImportBinding{}
	defaultExportsByFile := map[string]string{}
	symbolsByFileAndName := map[string]map[string]SymbolRecord{}
	for _, file := range files {
		// A file this loop has not reached yet is simply absent from every
		// *ByFile map below, which the join loop already treats the same as
		// readContent failing for it (a plain lookup miss, skipped). Stopping
		// mid-scan and joining only what was gathered is therefore as safe as
		// a normal partial read failure -- no relation is ever built from a
		// half-populated file's data.
		if stopped(stop) {
			break
		}
		if !jsLikeExtension(filepath.Ext(file.Path)) {
			continue
		}
		for _, symbol := range recordsByFile[file.Path] {
			if typeLikeKind(symbol.Kind) {
				continue
			}
			if symbolsByFileAndName[file.Path] == nil {
				symbolsByFileAndName[file.Path] = map[string]SymbolRecord{}
			}
			if _, exists := symbolsByFileAndName[file.Path][symbol.Name]; !exists {
				symbolsByFileAndName[file.Path][symbol.Name] = symbol
			}
			if symbol.QualifiedName != "" {
				if _, exists := symbolsByFileAndName[file.Path][symbol.QualifiedName]; !exists {
					symbolsByFileAndName[file.Path][symbol.QualifiedName] = symbol
				}
			}
		}
		content, ok := readContent(file.Path)
		if !ok {
			continue
		}
		constants := staticStringConstants(content)
		routesByFile[file.Path] = jsRouterRoutes(content, constants)
		pluginRoutesByFile[file.Path] = jsFastifyPluginRoutes(content, constants, recordsByFile[file.Path])
		mountsByFile[file.Path] = jsRouterMounts(content, constants)
		pluginMountsByFile[file.Path] = jsFastifyPluginMounts(content, constants)
		importBindingsByFile[file.Path] = importedJavaScriptBindings(content)
		defaultExportsByFile[file.Path] = javascriptDefaultExportName(content)
	}
	var relations []expressRouteRelation
	seen := map[string]bool{}
	for _, file := range files {
		if stopped(stop) {
			break
		}
		for _, mount := range mountsByFile[file.Path] {
			if stopped(stop) {
				break
			}
			targetLocal, targetMember := splitJavaScriptMember(mount.Target)
			localReceiver := targetLocal
			if targetMember != "" {
				localReceiver = targetMember
			}
			for _, route := range routesByFile[file.Path] {
				if stopped(stop) {
					break
				}
				if route.Receiver != localReceiver || route.Handler == "" {
					continue
				}
				handler, ok := resolveRouteHandlerSymbol(symbolsByFileAndName[file.Path], route.Handler)
				if !ok {
					continue
				}
				fullRoute := joinRoutePaths(mount.Prefix, route.Route)
				key := handler.ID + "\x00" + fullRoute
				if seen[key] {
					continue
				}
				seen[key] = true
				relations = append(relations, expressRouteRelation{
					Route:   fullRoute,
					Handler: handler,
					Relation: RelationRecord{
						RecordType:    "relation",
						FromID:        handler.ID,
						ToID:          externalID("route", fullRoute),
						Type:          "HANDLES_ROUTE",
						Confidence:    0.82,
						Reason:        "JavaScript router route resolved through local router mount",
						RelationScope: "external",
						Resolution:    "exact",
						TargetKind:    "route",
						Evidence: []Evidence{{
							Kind:      "js_router_mount",
							FilePath:  handler.FilePath,
							StartLine: handler.StartLine,
							EndLine:   handler.EndLine,
							Detail:    mount.Prefix + " + " + route.Receiver + "." + route.Route,
						}},
						WarningCodes: []string{},
					},
				})
			}
			for _, binding := range importBindingsByFile[file.Path][targetLocal] {
				if stopped(stop) {
					break
				}
				routeFile, ok := resolveLocalImport(file.Path, binding.Module, knownFiles)
				if !ok || routeFile == file.Path {
					continue
				}
				routeReceiver := binding.Imported
				if binding.Namespace {
					routeReceiver = targetMember
				}
				if routeReceiver == "default" || routeReceiver == "" {
					if exported := defaultExportsByFile[routeFile]; exported != "" {
						routeReceiver = exported
					}
				}
				if routeReceiver == "" {
					routeReceiver = targetLocal
				}
				for _, route := range routesByFile[routeFile] {
					if stopped(stop) {
						break
					}
					if route.Receiver != routeReceiver || route.Handler == "" {
						continue
					}
					handler, ok := resolveRouteHandlerSymbol(symbolsByFileAndName[routeFile], route.Handler)
					if !ok {
						continue
					}
					fullRoute := joinRoutePaths(mount.Prefix, route.Route)
					key := handler.ID + "\x00" + fullRoute
					if seen[key] {
						continue
					}
					seen[key] = true
					relations = append(relations, expressRouteRelation{
						Route:   fullRoute,
						Handler: handler,
						Relation: RelationRecord{
							RecordType:    "relation",
							FromID:        handler.ID,
							ToID:          externalID("route", fullRoute),
							Type:          "HANDLES_ROUTE",
							Confidence:    0.82,
							Reason:        "JavaScript router route resolved through local imported router mount",
							RelationScope: "external",
							Resolution:    "import_resolved",
							TargetKind:    "route",
							Evidence: []Evidence{{
								Kind:      "js_router_mount",
								FilePath:  handler.FilePath,
								StartLine: handler.StartLine,
								EndLine:   handler.EndLine,
								Detail:    mount.Prefix + " + " + route.Receiver + "." + route.Route,
							}},
							WarningCodes: []string{},
						},
					})
				}
			}
		}
		for _, mount := range pluginMountsByFile[file.Path] {
			if stopped(stop) {
				break
			}
			targetLocal, targetMember := splitJavaScriptMember(mount.Target)
			for _, binding := range importBindingsByFile[file.Path][targetLocal] {
				if stopped(stop) {
					break
				}
				routeFile, ok := resolveLocalImport(file.Path, binding.Module, knownFiles)
				if !ok || routeFile == file.Path {
					continue
				}
				pluginName := binding.Imported
				if binding.Namespace {
					pluginName = targetMember
				}
				if pluginName == "default" || pluginName == "" {
					if exported := defaultExportsByFile[routeFile]; exported != "" {
						pluginName = exported
					}
				}
				if pluginName == "" {
					pluginName = targetLocal
				}
				for _, route := range pluginRoutesByFile[routeFile][pluginName] {
					if stopped(stop) {
						break
					}
					if route.Handler == "" {
						continue
					}
					handler, ok := resolveRouteHandlerSymbol(symbolsByFileAndName[routeFile], route.Handler)
					if !ok {
						continue
					}
					fullRoute := joinRoutePaths(mount.Prefix, route.Route)
					key := handler.ID + "\x00" + fullRoute
					if seen[key] {
						continue
					}
					seen[key] = true
					relations = append(relations, expressRouteRelation{
						Route:   fullRoute,
						Handler: handler,
						Relation: RelationRecord{
							RecordType:    "relation",
							FromID:        handler.ID,
							ToID:          externalID("route", fullRoute),
							Type:          "HANDLES_ROUTE",
							Confidence:    0.82,
							Reason:        "Fastify plugin route resolved through local imported register prefix",
							RelationScope: "external",
							Resolution:    "import_resolved",
							TargetKind:    "route",
							Evidence: []Evidence{{
								Kind:      "fastify_plugin_register",
								FilePath:  handler.FilePath,
								StartLine: handler.StartLine,
								EndLine:   handler.EndLine,
								Detail:    mount.Prefix + " + " + pluginName + "." + route.Route,
							}},
							WarningCodes: []string{},
						},
					})
				}
			}
		}
	}
	sort.Slice(relations, func(i, j int) bool {
		if relations[i].Route != relations[j].Route {
			return relations[i].Route < relations[j].Route
		}
		return relations[i].Handler.ID < relations[j].Handler.ID
	})
	return relations
}

var (
	javascriptDefaultExportNameRe  = regexp.MustCompile(`(?m)^\s*export\s+default\s+([A-Za-z_$][A-Za-z0-9_$]*)\s*;?\s*$`)
	javascriptDefaultExportNameRe2 = regexp.MustCompile(`(?m)^\s*export\s*\{([^}]+)\}`)
	javascriptDefaultExportNameRe3 = regexp.MustCompile(`(?m)^\s*module\.exports\s*=\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*;?\s*$`)
	javascriptDefaultExportNameRe4 = regexp.MustCompile(`(?m)^\s*exports\.default\s*=\s*([A-Za-z_$][A-Za-z0-9_$]*)\s*;?\s*$`)
)

func javascriptDefaultExportName(content string) string {
	for _, match := range javascriptDefaultExportNameRe.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			return match[1]
		}
	}
	for _, match := range javascriptDefaultExportNameRe2.FindAllStringSubmatch(content, -1) {
		if len(match) != 2 {
			continue
		}
		for _, item := range strings.Split(match[1], ",") {
			imported, local := javascriptImportNames(item)
			if imported == "default" && local != "" {
				return local
			}
		}
	}
	for _, match := range javascriptDefaultExportNameRe3.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			return match[1]
		}
	}
	for _, match := range javascriptDefaultExportNameRe4.FindAllStringSubmatch(content, -1) {
		if len(match) == 2 {
			return match[1]
		}
	}
	return ""
}

func pythonIncludeRouterRelations(files []FileRecord, recordsByFile map[string][]SymbolRecord, readContent contentReader, knownFiles map[string]bool, stop func() bool) []expressRouteRelation {
	routesByFile := map[string][]pythonRouterRoute{}
	mountsByFile := map[string][]pythonRouterMount{}
	importsByFile := map[string]map[string][]pythonImportBinding{}
	for _, file := range files {
		// See crossFileExpressRouterRelations: a file this scan has not
		// reached is absent from every *ByFile map, which the join loop
		// below already treats like a plain readContent miss.
		if stopped(stop) {
			break
		}
		if !strings.EqualFold(filepath.Ext(file.Path), ".py") {
			continue
		}
		content, ok := readContent(file.Path)
		if !ok {
			continue
		}
		routesByFile[file.Path] = pythonRouterRoutes(content, recordsByFile[file.Path])
		mountsByFile[file.Path] = pythonRouterMounts(content)
		importsByFile[file.Path] = importedPythonBindings(content)
	}
	var relations []expressRouteRelation
	seen := map[string]bool{}
	for _, file := range files {
		if stopped(stop) {
			break
		}
		if len(mountsByFile[file.Path]) == 0 {
			continue
		}
		for _, mount := range mountsByFile[file.Path] {
			if stopped(stop) {
				break
			}
			for _, target := range pythonRouterTargetFiles(file.Path, mount.Target, importsByFile[file.Path], knownFiles) {
				if stopped(stop) {
					break
				}
				for _, route := range routesByFile[target.File] {
					if stopped(stop) {
						break
					}
					if route.Receiver != target.Receiver {
						continue
					}
					fullRoute := joinRoutePaths(mount.Prefix, route.Route)
					key := route.Handler.ID + "\x00" + fullRoute
					if seen[key] {
						continue
					}
					seen[key] = true
					relations = append(relations, expressRouteRelation{
						Route:   fullRoute,
						Handler: route.Handler,
						Relation: RelationRecord{
							RecordType:    "relation",
							FromID:        route.Handler.ID,
							ToID:          externalID("route", fullRoute),
							Type:          "HANDLES_ROUTE",
							Confidence:    0.82,
							Reason:        "Python router route resolved through local include_router mount",
							RelationScope: "external",
							Resolution:    "import_resolved",
							TargetKind:    "route",
							Evidence: []Evidence{{
								Kind:      "python_router_mount",
								FilePath:  route.Handler.FilePath,
								StartLine: route.Handler.StartLine,
								EndLine:   route.Handler.EndLine,
								Detail:    mount.Prefix + " + " + route.Receiver + "." + route.Route,
							}},
							WarningCodes: []string{},
						},
					})
				}
			}
		}
	}
	sort.Slice(relations, func(i, j int) bool {
		if relations[i].Route != relations[j].Route {
			return relations[i].Route < relations[j].Route
		}
		return relations[i].Handler.ID < relations[j].Handler.ID
	})
	return relations
}

var pythonAsViewClassNameRe = regexp.MustCompile(`^\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)\.as_view\s*\(`)

func pythonRouterTargetFiles(importingPath, target string, importsByName map[string][]pythonImportBinding, knownFiles map[string]bool) []pythonRouterTarget {
	seen := map[string]bool{importingPath: true}
	files := []pythonRouterTarget{{File: importingPath, Receiver: target}}
	for _, binding := range importsByName[target] {
		resolved, ok := resolveLocalImport(importingPath, binding.Module, knownFiles)
		if !ok || seen[resolved] {
			continue
		}
		seen[resolved] = true
		receiver := strings.TrimSpace(binding.Imported)
		if receiver == "" {
			receiver = target
		}
		files = append(files, pythonRouterTarget{File: resolved, Receiver: receiver})
	}
	return files
}

func importedPythonBindings(content string) map[string][]pythonImportBinding {
	imports := map[string][]pythonImportBinding{}
	add := func(local, module, imported string) {
		local = strings.TrimSpace(local)
		module = strings.TrimSpace(module)
		if local == "" || module == "" {
			return
		}
		imports[local] = append(imports[local], pythonImportBinding{
			Module:   module,
			Imported: strings.TrimSpace(imported),
		})
	}
	fromByLine := map[int]pythonFromImportStatement{}
	for _, statement := range pythonFromImportStatements(content) {
		fromByLine[statement.line] = statement
	}
	for lineNumber, text := range strings.Split(content, "\n") {
		if statement, ok := fromByLine[lineNumber]; ok {
			for _, item := range statement.items {
				name, alias := parsePythonImportItem(item)
				if name == "" || name == "*" {
					continue
				}
				local := alias
				if local == "" {
					local = name
				}
				add(local, statement.module, name)
			}
			continue
		}
		line := strings.TrimSpace(text)
		if strings.HasPrefix(line, "#") {
			continue
		}
		if matches := importedPythonNamesAndFormsImportRe.FindStringSubmatch(pythonDirectImportStatement(line)); len(matches) == 2 {
			for _, item := range strings.Split(matches[1], ",") {
				module, alias := parsePythonImportItem(item)
				if module == "" {
					continue
				}
				local := alias
				if local == "" {
					local = strings.Split(module, ".")[0]
				}
				add(local, module, "")
			}
			continue
		}
	}
	return imports
}

var (
	pythonRouterMountsIncludeRouterRe = regexp.MustCompile(`\.include_router\s*\(\s*([A-Za-z_][A-Za-z0-9_]*)`)
	pythonRouterMountsBlueprintRe     = regexp.MustCompile(`\.register_blueprint\s*\(\s*([A-Za-z_][A-Za-z0-9_]*)`)
	pythonRouterMountsPrefixRe        = regexp.MustCompile(`\bprefix\s*=\s*["']([^"']+)["']`)
	pythonRouterMountsUrlPrefixRe     = regexp.MustCompile(`\burl_prefix\s*=\s*["']([^"']+)["']`)
)

func pythonRouterMounts(content string) []pythonRouterMount {
	var mounts []pythonRouterMount
	for _, line := range strings.Split(content, "\n") {
		targetMatch := pythonRouterMountsIncludeRouterRe.FindStringSubmatch(line)
		if len(targetMatch) == 2 {
			prefixMatch := pythonRouterMountsPrefixRe.FindStringSubmatch(line)
			if len(prefixMatch) == 2 && strings.HasPrefix(prefixMatch[1], "/") {
				mounts = append(mounts, pythonRouterMount{Prefix: prefixMatch[1], Target: targetMatch[1]})
			}
		}
		targetMatch = pythonRouterMountsBlueprintRe.FindStringSubmatch(line)
		if len(targetMatch) == 2 {
			prefix := "/"
			if prefixMatch := pythonRouterMountsUrlPrefixRe.FindStringSubmatch(line); len(prefixMatch) == 2 && strings.HasPrefix(prefixMatch[1], "/") {
				prefix = prefixMatch[1]
			}
			mounts = append(mounts, pythonRouterMount{Prefix: prefix, Target: targetMatch[1]})
		}
	}
	return mounts
}

func pythonRouterRoutes(content string, symbols []SymbolRecord) []pythonRouterRoute {
	var routes []pythonRouterRoute
	for _, symbol := range symbols {
		if typeLikeKind(symbol.Kind) {
			continue
		}
		for _, decorator := range pythonRouteDecoratorsNearSymbol(content, symbol) {
			routes = append(routes, pythonRouterRoute{
				Receiver: decorator.Receiver,
				Route:    decorator.Route,
				Handler:  symbol,
			})
		}
	}
	sort.Slice(routes, func(i, j int) bool {
		if routes[i].Route != routes[j].Route {
			return routes[i].Route < routes[j].Route
		}
		return routes[i].Handler.ID < routes[j].Handler.ID
	})
	return routes
}

type pythonRouteDecorator struct {
	Receiver string
	Route    string
}

var pythonRouteDecoratorsNearSymbolRouteDecoratorRe = regexp.MustCompile(`^@([A-Za-z_][A-Za-z0-9_]*)\.(?:get|post|put|patch|delete|head|options|route)\s*\(\s*["']([^"']+)["']`)

func pythonRouteDecoratorsNearSymbol(content string, symbol SymbolRecord) []pythonRouteDecorator {
	if symbol.StartLine <= 0 {
		return nil
	}
	// The scan walks up from the declaration's own line, below every decorator.
	lines, index := splitLineWindow(content, relationStartLine(symbol)-1, annotationScanLines)
	seen := map[string]bool{}
	var routes []pythonRouteDecorator
	for i := index; i >= 0 && index-i <= annotationScanLines; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "def ") || strings.HasPrefix(line, "async def ") {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			break
		}
		match := pythonRouteDecoratorsNearSymbolRouteDecoratorRe.FindStringSubmatch(line)
		if len(match) != 3 || !strings.HasPrefix(match[2], "/") {
			continue
		}
		route := normalizeRouteParamSyntax(match[2])
		key := match[1] + "\x00" + route
		if seen[key] {
			continue
		}
		seen[key] = true
		routes = append(routes, pythonRouteDecorator{Receiver: match[1], Route: route})
	}
	sort.Slice(routes, func(i, j int) bool {
		if routes[i].Route != routes[j].Route {
			return routes[i].Route < routes[j].Route
		}
		return routes[i].Receiver < routes[j].Receiver
	})
	return routes
}

func pythonDecoratorRouteLiterals(content string, symbol SymbolRecord) []string {
	return annotationRouteLiteralsNearSymbol(content, symbol, false)
}

var (
	csharpMinimalAPIRouteRegistrationsMapRouteRe          = regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*)\s*\.\s*Map(?i:Get|Post|Put|Patch|Delete|Head|Options)\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)\b`)
	csharpMinimalAPIRouteRegistrationsChainedGroupRouteRe = regexp.MustCompile(`\b[A-Za-z_][A-Za-z0-9_]*\s*\.\s*MapGroup\s*\(\s*([^,\n)]+)\s*\)\s*\.\s*Map(?i:Get|Post|Put|Patch|Delete|Head|Options)\s*\(\s*([^,\n]+)\s*,\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)\b`)
)

var csharpMinimalAPIGroupPrefixesGroupRe = regexp.MustCompile(`\b(?:var|[A-Za-z_][A-Za-z0-9_<>,.?]*)\s+([A-Za-z_][A-Za-z0-9_]*)\s*=\s*([A-Za-z_][A-Za-z0-9_]*)\s*\.\s*MapGroup\s*\(\s*([^,\n)]+)\s*\)`)

func nestJSMethodRouteLiteralsAroundSymbol(content string, symbol SymbolRecord) []string {
	return nestJSRouteDecoratorLiteralsAroundSymbol(content, symbol, false)
}

// annotationScanLines is how far either side of a symbol's first line the
// decorator, annotation and attribute scans (NestJS, Spring, C#, PHP, Python
// routes) ever look. Every one of their loops is bounded by it.
const annotationScanLines = 8

// splitLineWindow returns the lines of content within radius of line index
// (0-based) and index's position inside that window. It answers exactly what
// strings.Split(content, "\n") would for those lines, including clamping an
// index past the last line to the last line, without materialising the lines
// it does not return.
//
// The annotation scans run once per symbol but only look a few lines either
// side, and each used to split the whole file to do it, so a file with S
// symbols and L lines cost S*L slice entries. Generated declaration files have
// both in the tens of thousands: indexing @cloudflare/workers-types spent
// 24.8 GB of its 38 GB of allocation in two of these splits. Finding the
// window by scanning for newlines instead removed the allocation but kept the
// S*L scan, so line starts are memoized per file content. The memo is bounded
// (8 entries, round-robin), so the saving is amortized rather than exactly once
// per file: eviction, or two workers missing on the same content at the same
// time, recomputes them. Recomputing yields identical offsets, so output is
// unaffected either way.
func splitLineWindow(content string, index, radius int) ([]string, int) {
	if index < 0 {
		return nil, index
	}
	starts := recentLineStarts.lookup(content)
	if index >= len(starts) {
		index = len(starts) - 1
	}
	low := max(index-radius, 0)
	high := min(index+radius, len(starts)-1)
	window := make([]string, 0, high-low+1)
	for line := low; line <= high; line++ {
		end := len(content)
		if line+1 < len(starts) {
			end = starts[line+1] - 1
		}
		window = append(window, content[starts[line]:end])
	}
	return window, index - low
}

// lineStartsMemo remembers the line start offsets of the last few file
// contents it was asked about. Every per-symbol scan of one file passes the
// same content string, so a handful of entries covers the relation workers
// running side by side. Entries hold their content, so an entry can only
// match a string with identical bytes.
//
// All access to entries and next is under mu. The offsets are computed outside
// the lock, so concurrent misses on one content each compute and insert their
// own copy (a wasted scan and a duplicate entry, never a wrong answer). A
// published starts slice is never written again, so callers share it
// read-only without holding the lock.
type lineStartsMemo struct {
	mu      sync.Mutex
	entries [8]lineStartsEntry
	next    int
}

type lineStartsEntry struct {
	content string
	starts  []int
}

var recentLineStarts = &lineStartsMemo{}

func (memo *lineStartsMemo) lookup(content string) []int {
	memo.mu.Lock()
	for _, entry := range memo.entries {
		if entry.starts != nil && len(entry.content) == len(content) && entry.content == content {
			memo.mu.Unlock()
			return entry.starts
		}
	}
	memo.mu.Unlock()
	starts := make([]int, 1, strings.Count(content, "\n")+1)
	for offset := 0; ; {
		next := strings.IndexByte(content[offset:], '\n')
		if next < 0 {
			break
		}
		offset += next + 1
		starts = append(starts, offset)
	}
	memo.mu.Lock()
	memo.entries[memo.next] = lineStartsEntry{content: content, starts: starts}
	memo.next = (memo.next + 1) % len(memo.entries)
	memo.mu.Unlock()
	return starts
}

func nestJSRouteDecoratorLiteralsAroundSymbol(content string, symbol SymbolRecord, controllerOnly bool) []string {
	lines, index := splitLineWindow(content, symbol.StartLine-1, annotationScanLines)
	seen := map[string]struct{}{}
	collect := func(line string) {
		for _, route := range nestJSRouteDecoratorLiterals(line, controllerOnly) {
			seen[route] = struct{}{}
		}
	}
	if index >= 0 && index < len(lines) && strings.HasPrefix(strings.TrimSpace(lines[index]), "@") {
		for i := index; i < len(lines) && i-index <= annotationScanLines; i++ {
			line := strings.TrimSpace(lines[i])
			if line == "" {
				continue
			}
			if !strings.HasPrefix(line, "@") {
				break
			}
			collect(line)
		}
	}
	for i := index - 1; i >= 0 && index-i <= annotationScanLines; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			break
		}
		collect(line)
	}
	return sortedKeys(seen)
}

var nestJSRouteDecoratorLiteralsDecoratorRe = regexp.MustCompile("(?i)@(?:[A-Za-z_$][A-Za-z0-9_$]*\\.)?(Controller|Get|Post|Put|Patch|Delete|Head|Options|All)\\s*(?:\\((.*)\\))?")

var (
	nestJSRouteDecoratorStringRe       = regexp.MustCompile(`^\s*(?:"([^"]*)"|'([^']*)'|` + "`" + `([^` + "`" + `]*)` + "`" + `)`)
	nestJSRouteDecoratorPathPropertyRe = regexp.MustCompile(`(?i)\bpath\s*:\s*(?:"([^"]*)"|'([^']*)'|` + "`" + `([^` + "`" + `]*)` + "`" + `)`)
)

func nestJSRouteDecoratorLiterals(line string, controllerOnly bool) []string {
	stringRe := nestJSRouteDecoratorStringRe
	pathPropertyRe := nestJSRouteDecoratorPathPropertyRe
	var routes []string
	for _, match := range nestJSRouteDecoratorLiteralsDecoratorRe.FindAllStringSubmatch(line, -1) {
		if len(match) != 3 {
			continue
		}
		name := strings.ToLower(match[1])
		if controllerOnly && name != "controller" {
			continue
		}
		if !controllerOnly && name == "controller" {
			continue
		}
		arg := strings.TrimSpace(match[2])
		route := ""
		if parts := stringRe.FindStringSubmatch(arg); len(parts) == 4 {
			route = firstNonEmpty(parts[1], parts[2], parts[3])
		} else if parts := pathPropertyRe.FindStringSubmatch(arg); len(parts) == 4 {
			route = firstNonEmpty(parts[1], parts[2], parts[3])
		}
		if normalized := normalizeSlashRoute(route); normalized != "" {
			routes = append(routes, normalized)
			continue
		}
		if name != "controller" {
			routes = append(routes, "/")
		}
	}
	sort.Strings(routes)
	return routes
}

var (
	nestMessagePatternRe     = regexp.MustCompile("(?i)@(?:[A-Za-z_$][A-Za-z0-9_$]*\\.)?(MessagePattern|EventPattern)\\s*\\((.*)\\)")
	nestMessageStringRe      = regexp.MustCompile(`^\s*(?:"([^"]*)"|'([^']*)'|` + "`" + `([^` + "`" + `]*)` + "`" + `)`)
	nestMessageCmdPropertyRe = regexp.MustCompile(`(?i)\bcmd\s*:\s*(?:"([^"]*)"|'([^']*)'|` + "`" + `([^` + "`" + `]*)` + "`" + `)`)
)

// nestJSMessagePatternChannelsAroundSymbol finds the transport channels a NestJS
// microservice handler listens on: methods decorated with @MessagePattern(...) or
// @EventPattern(...) immediately above (or at) the symbol. Both a bare string
// literal (`@MessagePattern('sum')`) and the object command form
// (`@MessagePattern({ cmd: 'sum' })`) are recognized. Non-literal patterns
// (identifiers/enums) are skipped since they cannot be resolved statically.
func nestJSMessagePatternChannelsAroundSymbol(content string, symbol SymbolRecord) []string {
	lines, index := splitLineWindow(content, symbol.StartLine-1, annotationScanLines)
	seen := map[string]struct{}{}
	collect := func(line string) {
		for _, channel := range nestJSMessagePatternChannels(line) {
			seen[channel] = struct{}{}
		}
	}
	if index >= 0 && index < len(lines) && strings.HasPrefix(strings.TrimSpace(lines[index]), "@") {
		for i := index; i < len(lines) && i-index <= annotationScanLines; i++ {
			line := strings.TrimSpace(lines[i])
			if line == "" {
				continue
			}
			if !strings.HasPrefix(line, "@") {
				break
			}
			collect(line)
		}
	}
	for i := index - 1; i >= 0 && index-i <= annotationScanLines; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			break
		}
		collect(line)
	}
	return sortedKeys(seen)
}

func nestJSMessagePatternChannels(line string) []string {
	var channels []string
	for _, match := range nestMessagePatternRe.FindAllStringSubmatch(line, -1) {
		if len(match) != 3 {
			continue
		}
		arg := strings.TrimSpace(match[2])
		channel := ""
		if parts := nestMessageStringRe.FindStringSubmatch(arg); len(parts) == 4 {
			channel = firstNonEmpty(parts[1], parts[2], parts[3])
		} else if parts := nestMessageCmdPropertyRe.FindStringSubmatch(arg); len(parts) == 4 {
			channel = firstNonEmpty(parts[1], parts[2], parts[3])
		}
		if channel != "" {
			channels = append(channels, channel)
		}
	}
	sort.Strings(channels)
	return channels
}

func firstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}

func annotationRouteLiteralsNearSymbol(content string, symbol SymbolRecord, springOnly bool) []string {
	if symbol.StartLine <= 0 {
		return nil
	}
	if springOnly {
		return springAnnotationRouteLiteralsAroundSymbol(content, symbol)
	}
	// The scan walks up from the declaration's own line, below every decorator.
	lines, index := splitLineWindow(content, relationStartLine(symbol)-1, annotationScanLines)
	seen := map[string]struct{}{}
	for i := index; i >= 0 && index-i <= annotationScanLines; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if strings.HasPrefix(line, "def ") || strings.HasPrefix(line, "async def ") {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			break
		}
		for _, route := range routeLiterals(line) {
			seen[route] = struct{}{}
		}
	}
	return sortedKeys(seen)
}

func springAnnotationRouteLiteralsAroundSymbol(content string, symbol SymbolRecord) []string {
	lines, index := splitLineWindow(content, symbol.StartLine-1, annotationScanLines)
	seen := map[string]struct{}{}
	collect := func(block string) {
		if !springRouteAnnotationLine(block) {
			return
		}
		for _, route := range springRouteAnnotationLiterals(block) {
			seen[route] = struct{}{}
		}
	}
	current := ""
	if index >= 0 && index < len(lines) {
		current = strings.TrimSpace(lines[index])
	}
	if strings.HasPrefix(current, "@") {
		collect(springAnnotationBlock(lines, index, minInt(len(lines)-1, index+annotationScanLines)))
		for i := index + 1; i < len(lines) && i-index <= annotationScanLines; i++ {
			line := strings.TrimSpace(lines[i])
			if line == "" {
				continue
			}
			if !strings.HasPrefix(line, "@") {
				break
			}
			collect(springAnnotationBlock(lines, i, minInt(len(lines)-1, index+annotationScanLines)))
		}
	}
	for i := index - 1; i >= 0 && index-i <= annotationScanLines; i-- {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if !strings.HasPrefix(line, "@") {
			if springAnnotationContinuationLine(line) {
				continue
			}
			break
		}
		collect(springAnnotationBlock(lines, i, index-1))
	}
	return sortedKeys(seen)
}

func springAnnotationBlock(lines []string, start, maxEnd int) string {
	if start < 0 || start >= len(lines) {
		return ""
	}
	if maxEnd >= len(lines) {
		maxEnd = len(lines) - 1
	}
	var block []string
	depth := 0
	for i := start; i <= maxEnd; i++ {
		line := strings.TrimSpace(lines[i])
		if line == "" {
			continue
		}
		if i > start && strings.HasPrefix(line, "@") && depth <= 0 {
			break
		}
		block = append(block, line)
		depth += strings.Count(line, "(")
		depth -= strings.Count(line, ")")
		if i > start && depth <= 0 {
			break
		}
		if i == start && !strings.Contains(line, "(") {
			break
		}
	}
	return strings.Join(block, " ")
}

func springAnnotationContinuationLine(line string) bool {
	line = strings.TrimSpace(line)
	return line == ")" || line == "})" || strings.HasPrefix(line, "{") || strings.HasPrefix(line, "}") || strings.HasPrefix(line, `"`) || strings.HasPrefix(line, `'`)
}

func springRouteAnnotationLiterals(block string) []string {
	if !springRouteAnnotationLine(block) {
		return nil
	}
	seen := map[string]struct{}{}
	for _, match := range routeLiteralRe.FindAllStringSubmatch(block, -1) {
		if len(match) == 2 && strings.HasPrefix(match[1], "/") {
			seen[normalizeRouteParamSyntax(match[1])] = struct{}{}
		}
	}
	return sortedKeys(seen)
}

func springRouteAnnotationLine(line string) bool {
	lower := strings.ToLower(line)
	for _, marker := range []string{
		"@requestmapping",
		"@getmapping",
		"@postmapping",
		"@putmapping",
		"@deletemapping",
		"@patchmapping",
	} {
		if strings.Contains(lower, marker) {
			return true
		}
	}
	return false
}

var csharpRouteAnnotationLiteralsAttributeRe = regexp.MustCompile(`\[(?i:(Route|HttpGet|HttpPost|HttpPut|HttpPatch|HttpDelete|HttpHead|HttpOptions))\s*(?:\(\s*(?:"([^"]*)"|'([^']*)'))?`)

var phpRouteAttributeLiteralsAttributeRe = regexp.MustCompile(`(?i)#\[\s*(?:[A-Za-z_\\][A-Za-z0-9_\\]*\\)?Route\s*\(\s*(?:"([^"]*)"|'([^']*)')`)

func normalizeSlashRoute(route string) string {
	route = strings.TrimSpace(route)
	if route == "" {
		return ""
	}
	if !strings.HasPrefix(route, "/") {
		route = "/" + route
	}
	return route
}

func joinRoutePaths(prefix, route string) string {
	if prefix == "" || prefix == "/" {
		if route == "" {
			return "/"
		}
		if strings.HasPrefix(route, "/") {
			return route
		}
		return "/" + route
	}
	if route == "" || route == "/" {
		if strings.HasPrefix(prefix, "/") {
			return prefix
		}
		return "/" + prefix
	}
	left := strings.TrimRight(prefix, "/")
	right := strings.TrimLeft(route, "/")
	if !strings.HasPrefix(left, "/") {
		left = "/" + left
	}
	return left + "/" + right
}

func webRouteBoundary(path string) string {
	if route := nextRouteBoundary(path); route != "" {
		return route
	}
	if route := svelteKitRouteBoundary(path); route != "" {
		return route
	}
	if route := remixRouteBoundary(path); route != "" {
		return route
	}
	return ""
}

func nextRouteBoundary(path string) string {
	slashPath := filepath.ToSlash(path)
	const rootMarker = "src/app/"
	const nestedMarker = "/src/app/"
	var relative string
	switch {
	case strings.HasPrefix(slashPath, rootMarker):
		relative = strings.TrimPrefix(slashPath, rootMarker)
	case strings.Contains(slashPath, nestedMarker):
		index := strings.Index(slashPath, nestedMarker)
		relative = slashPath[index+len(nestedMarker):]
	default:
		return ""
	}
	switch {
	case strings.HasSuffix(relative, "/route.ts"):
		relative = strings.TrimSuffix(relative, "/route.ts")
	case strings.HasSuffix(relative, "/route.tsx"):
		relative = strings.TrimSuffix(relative, "/route.tsx")
	case strings.HasSuffix(relative, "/page.ts"):
		relative = strings.TrimSuffix(relative, "/page.ts")
	case strings.HasSuffix(relative, "/page.tsx"):
		relative = strings.TrimSuffix(relative, "/page.tsx")
	default:
		return ""
	}
	var segments []string
	for _, segment := range strings.Split(relative, "/") {
		segment = strings.TrimSpace(segment)
		if segment == "" || strings.HasPrefix(segment, "(") && strings.HasSuffix(segment, ")") {
			continue
		}
		if strings.HasPrefix(segment, "@") {
			continue
		}
		segments = append(segments, nextRouteSegment(segment))
	}
	if len(segments) == 0 {
		return "/"
	}
	return "/" + strings.Join(segments, "/")
}

func svelteKitRouteBoundary(path string) string {
	slashPath := filepath.ToSlash(path)
	const rootMarker = "src/routes/"
	const nestedMarker = "/src/routes/"
	var relative string
	switch {
	case strings.HasPrefix(slashPath, rootMarker):
		relative = strings.TrimPrefix(slashPath, rootMarker)
	case strings.Contains(slashPath, nestedMarker):
		index := strings.Index(slashPath, nestedMarker)
		relative = slashPath[index+len(nestedMarker):]
	default:
		return ""
	}
	for _, suffix := range []string{
		"/+server.ts",
		"/+server.js",
		"/+server.tsx",
		"/+server.jsx",
		"/+page.svelte",
		"/+page.ts",
		"/+page.js",
		"/+page.tsx",
		"/+page.jsx",
	} {
		if strings.HasSuffix(relative, suffix) {
			relative = strings.TrimSuffix(relative, suffix)
			return svelteKitRouteFromRelative(relative)
		}
	}
	return ""
}

func svelteKitRouteFromRelative(relative string) string {
	var segments []string
	for _, segment := range strings.Split(relative, "/") {
		segment = strings.TrimSpace(segment)
		if segment == "" || strings.HasPrefix(segment, "(") && strings.HasSuffix(segment, ")") {
			continue
		}
		if strings.HasPrefix(segment, "@") {
			continue
		}
		if strings.HasPrefix(segment, "[[") && strings.HasSuffix(segment, "]]") {
			segment = strings.TrimSuffix(strings.TrimPrefix(segment, "[["), "]]")
			if strings.HasPrefix(segment, "...") {
				segment = "{..." + strings.TrimPrefix(segment, "...") + "}"
			} else {
				segment = "{" + segment + "}"
			}
		} else {
			segment = nextRouteSegment(segment)
		}
		segments = append(segments, segment)
	}
	if len(segments) == 0 {
		return "/"
	}
	return "/" + strings.Join(segments, "/")
}

func remixRouteBoundary(path string) string {
	slashPath := filepath.ToSlash(path)
	const rootMarker = "app/routes/"
	const nestedMarker = "/app/routes/"
	var relative string
	switch {
	case strings.HasPrefix(slashPath, rootMarker):
		relative = strings.TrimPrefix(slashPath, rootMarker)
	case strings.Contains(slashPath, nestedMarker):
		index := strings.Index(slashPath, nestedMarker)
		relative = slashPath[index+len(nestedMarker):]
	default:
		return ""
	}
	for _, suffix := range []string{".tsx", ".ts", ".jsx", ".js"} {
		if strings.HasSuffix(relative, suffix) {
			relative = strings.TrimSuffix(relative, suffix)
			return remixRouteFromRelative(relative)
		}
	}
	return ""
}

func remixRouteFromRelative(relative string) string {
	relative = strings.Trim(relative, "/")
	if relative == "" || relative == "root" {
		return ""
	}
	relative = strings.TrimSuffix(relative, "/route")
	var segments []string
	for _, part := range strings.Split(relative, "/") {
		for _, segment := range strings.Split(part, ".") {
			segment = strings.TrimSpace(segment)
			if segment == "" || segment == "_index" || strings.HasPrefix(segment, "_") {
				continue
			}
			if strings.HasPrefix(segment, "$") {
				name := strings.TrimPrefix(segment, "$")
				if name == "" {
					continue
				}
				if name == "*" {
					segments = append(segments, "{...splat}")
				} else {
					segments = append(segments, "{"+name+"}")
				}
				continue
			}
			segments = append(segments, segment)
		}
	}
	if len(segments) == 0 {
		return "/"
	}
	return "/" + strings.Join(segments, "/")
}

func nextRouteSegment(segment string) string {
	if strings.HasPrefix(segment, "[[...") && strings.HasSuffix(segment, "]]") {
		return "{..." + strings.TrimSuffix(strings.TrimPrefix(segment, "[[..."), "]]") + "}"
	}
	if strings.HasPrefix(segment, "[...") && strings.HasSuffix(segment, "]") {
		return "{..." + strings.TrimSuffix(strings.TrimPrefix(segment, "[..."), "]") + "}"
	}
	if strings.HasPrefix(segment, "[") && strings.HasSuffix(segment, "]") {
		return "{" + strings.TrimSuffix(strings.TrimPrefix(segment, "["), "]") + "}"
	}
	return segment
}

func routeBoundarySourceID(repoKey string, file FileRecord, symbols []SymbolRecord) string {
	for _, method := range []string{"GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"} {
		for _, symbol := range symbols {
			if symbol.Name == method || symbol.QualifiedName == method {
				return symbol.ID
			}
		}
	}
	for _, symbol := range symbols {
		if symbol.Kind == "function" || symbol.Kind == "method" {
			return symbol.ID
		}
	}
	return fileID(repoKey, file.Path)
}

func applicationWorkflowBoundary(path string) string {
	route := nextRouteBoundary(path)
	if !strings.HasPrefix(route, "/api/internal/") {
		return ""
	}
	switch {
	case route == "/api/internal/feed-crawler/tick":
		return "feed-crawler"
	case route == "/api/internal/post-transcription/tick":
		return "post-transcription"
	case route == "/api/internal/jobs/recover":
		return "transcription-recovery"
	case strings.HasSuffix(route, "/attribute-speakers"):
		return "speaker-attribution"
	case strings.HasSuffix(route, "/chunk"):
		return "transcript-chunking"
	case strings.HasSuffix(route, "/classify-ads"):
		return "ad-classification"
	case strings.HasSuffix(route, "/insights"):
		return "transcript-insights"
	default:
		return ""
	}
}

func symbolBlock(content string, symbol SymbolRecord) string {
	return symbolBlockFromLines(strings.Split(content, "\n"), symbol)
}

func exactSymbolSource(content string, symbol SymbolRecord) (string, bool) {
	if symbol.sourceStartByte < 0 || symbol.sourceEndByte <= symbol.sourceStartByte || symbol.sourceEndByte > len(content) {
		return "", false
	}
	return content[symbol.sourceStartByte:symbol.sourceEndByte], true
}

func symbolBlockFromLines(lines []string, symbol SymbolRecord) string {
	return lineBlock(lines, symbol.StartLine, symbol.EndLine)
}

// relationBlockFromLines is the part of symbol's block that relation scans read: from
// relationStartLine, so the decorators or template heads at the top of its span are left out.
func relationBlockFromLines(lines []string, symbol SymbolRecord) string {
	return lineBlock(lines, relationStartLine(symbol), symbol.EndLine)
}

// lineBlock joins the 1-based lines first..last, clamped to lines.
func lineBlock(lines []string, first, last int) string {
	start := first - 1
	if start < 0 {
		start = 0
	}
	end := last
	if end > len(lines) {
		end = len(lines)
	}
	if end <= start {
		return ""
	}
	return strings.Join(lines[start:end], "\n")
}

// intentionalSkipFailureCodes are partial-failure codes that mean the graph
// deliberately chose NOT to parse a file (it still emits a file record) rather
// than tried and failed. Exceeding the parser-input cap or detecting a minified
// blob is a policy skip, not an inability to understand parseable code, so a
// handful of them — typically vendored or generated sources — should not drag an
// otherwise-complete graph to "degraded". The parsed-file ratio and zero-symbol
// guards in completenessLevel still catch a repo that is genuinely mostly
// unparsed, and the skips remain visible in PartialFailures for transparency.
// E_PARSE_DEPTH_EXCEEDED is deliberately NOT in this map. A depth-truncated walk
// is a PARTIAL RESULT, not a skip: the graph did attempt the file, did parse it,
// and did drop declarations it could not reach, so the graph really is
// incomplete for that file and completeness must say so. The distinction that
// earns a place in this map is whether the parser looked at the file at all —
// E_FILE_TOO_LARGE and E_MINIFIED never open it, so there is no gap in
// understanding to report. Excluding depth truncation as well would let a repo
// whose files each carry a shallow symbol above deeply nested declarations
// report "ok" while systematically missing those declarations.
// E_TEMPLATE belongs here for the same reason: a YAML template, such as a Helm
// chart template, is not YAML until rendered, and the graph does not render it,
// so there is nothing in it to understand.
var intentionalSkipFailureCodes = map[string]bool{
	"E_FILE_TOO_LARGE": true,
	"E_MINIFIED":       true,
	"E_BINARY":         true,
	"E_TEMPLATE":       true,
}

// completenessLevel takes unique flagged source files and eligible source files.
// It also serves the recorded-file safeguards with a zero failure count.
func completenessLevel(failures, files, parsedFiles, symbols int) string {
	level, _ := completenessDecision(failures, files, parsedFiles, symbols)
	return level
}

// completenessRule names the case of completenessDecision that set a level, so
// the reason a report gives (GraphHealthReason) comes from the same decision.
type completenessRule int

const (
	completenessRuleNone completenessRule = iota
	completenessRuleMostUnparsed
	completenessRuleNoSymbols
	completenessRuleQuarterFailed
	completenessRuleQuarterUnparsed
	completenessRuleThreshold
)

// completenessDecision is completenessLevel with the rule that decided it.
func completenessDecision(failures, files, parsedFiles, symbols int) (string, completenessRule) {
	switch {
	case files == 0:
		// Genuinely empty repo/scope — nothing to parse, so "ok" (not "unsafe":
		// there is no missing coverage to warn about).
		return "ok", completenessRuleNone
	case parsedFiles*2 < files:
		// A majority of the discovered files were never parsed — likely an
		// unsupported-language or mis-scoped run; the graph is missing most of
		// the repo. Loud "unsafe" so the caller does not trust a partial graph.
		return "unsafe", completenessRuleMostUnparsed
	case parsedFiles > 0 && symbols == 0:
		// Files were parsed but zero symbols came out — the graph is empty and
		// unusable even though no hard parse failure occurred.
		return "degraded", completenessRuleNoSymbols
	case failures*4 > files:
		return "unsafe", completenessRuleQuarterFailed
	case parsedFiles*4 < files*3:
		// More than a quarter of the RECORDED files were never parsed. Only an
		// intentional skip can land here — every other unparsed file leaves no
		// file record at all — so this is the backstop intentionalSkipFailureCodes
		// promises above. Its exclusion is deliberate and must stay (one vendored
		// bundle among five hundred sources is not a degraded graph), but the
		// ratio guard it names only fires past a strict MAJORITY, so a repository
		// whose whole dist/ tree was skipped — 200 of 500 files never opened —
		// reported "ok" with no stderr banner while every trust gate keyed on this
		// level stayed quiet about 40% of the code. It sits AFTER the failure
		// ratio so it can never soften an "unsafe".
		return "degraded", completenessRuleQuarterUnparsed
	case failures*100 >= files*DegradationThresholdPercent:
		return "degraded", completenessRuleThreshold
	default:
		return "ok", completenessRuleNone
	}
}

// dataFlowEvidenceLimit caps how many flows one DATA_FLOWS edge carries. A
// forwarding call site rarely has more than a handful; the tail is long and
// repetitive (a struct's fields interned one by one), so the cap bounds output
// on the outliers. A truncated record is tagged evidenceTruncatedWarning.
const dataFlowEvidenceLimit = 8

// evidenceTruncatedWarning marks a relation whose evidence array was cut off at
// a limit, so a consumer reading evidence to explain the edge knows the list is
// partial rather than exhaustive.
const evidenceTruncatedWarning = "EVIDENCE_TRUNCATED"

func writeJSONLine(out io.Writer, value any) error {
	encoded, err := json.Marshal(value)
	if err != nil {
		return err
	}
	_, err = fmt.Fprintln(out, string(encoded))
	return err
}

func symbolID(repoKey, language, path, kind, qualifiedName string) string {
	return strings.Join([]string{repoKey, language, path, kind, qualifiedName}, ":")
}

func fileID(repoKey, path string) string {
	return repoKey + ":file:" + path
}

func externalID(kind, value string) string {
	return "external:" + kind + ":" + value
}

// RepoKey is the exported form of the provider repo_key rule. It is the
// symbol-ID namespace stamped into every record of a snapshot, and it is
// derived from the repository ALONE so that any process holding the repo path
// can reproduce it. Remote URLs use the provider's established compatibility
// order: the last configured origin URL, then non-origin URLs in Git config
// order. The first supported github.com URL yields gh/<owner>/<name>; a
// repository with no such URL yields local/<basename>.
//
// It is a published contract, not an internal detail: `graph doctor --json`
// reports it and TestRepoKeyContractGoldenVectors pins the vectors that
// entire-brain asserts on its side. A consumer predicts it to check the seam
// BEFORE paying for a snapshot, and to reject a snapshot built by a binary
// whose rule has drifted from its own.
//
// IT IS A NAMESPACE, NOT A REPOSITORY IDENTITY, AND ONLY THE gh/ HALF IS
// GLOBALLY UNIQUE. `local/<basename>` is derived from the directory name, so
// every repository named `tools` with no supported GitHub remote — different
// owners on gitlab, two unrelated checkouts — publishes the same key. Two
// colliding snapshots are byte-distinguishable only by
// `repo_root`, `commit` and `tree`. A consumer must therefore treat repo_key
// as a necessary and not a sufficient identity test: `repo_key` mismatch
// proves a foreign snapshot, `repo_key` match does not prove a native one.
// TestRepoKeyLocalIsNotGloballyUnique pins that boundary.
//
// The discriminator every side already carries is the absolute repository
// path. The persistent caches are deliberately path-free (searchSnapshotKey,
// providerRecordsKey): an entry is content-addressed by the tree (search) or
// commit (records), so two colliding repositories at an identical tree DO share
// one, and the loaders restamp repo_root to the checkout being served —
// TestCollidingRepoKeysShareEntriesUnderTheirOwnRoot. `doctor --json` reports
// `repo_root` beside `repo_key` for the same reason: it is what makes the pair
// unique.
func RepoKey(ctx context.Context, repo string) string {
	return repoKey(ctx, repo)
}

func repoKey(ctx context.Context, repo string) string {
	// Normalise the caller's SPELLING of the repository before deriving anything
	// from it. The local/ half of the rule is the LAST PATH ELEMENT, so an
	// unnormalised spelling degrades it into a namespace no checkout owns: "."
	// yields local/., ".." yields local/.., "<repo>/." yields local/. again — one
	// key shared by every repository on the machine, and never the key the
	// snapshot itself will carry.
	//
	// Every in-process caller already passes the absolute path the provider
	// derived (sourceContext, searchSnapshotKey, providerRecordsKey), for which
	// this is a no-op. The exported RepoKey has no such guarantee: `graph doctor`
	// publishes it for a repository resolved from ENTIRE_REPO_ROOT, --repo or the
	// working directory, any of which may arrive relative. Normalising here rather
	// than at that one call site keeps the published rule reproducible from a path
	// alone, which is the whole contract.
	repo = absoluteRepoPath(repo)
	if gitMetadataSafeForSubprocessContext(ctx, repo) {
		for _, remoteURL := range githubRemoteURLs(ctx, repo) {
			if key, ok := githubRepoKey(remoteURL); ok {
				return key
			}
		}
	}
	return "local/" + filepath.Base(repo)
}

// absoluteRepoPath is filepath.Abs with the caller's spelling kept as the
// fallback: Abs fails only when the working directory cannot be read, and a
// degraded key is a better outcome there than a panic or an empty one.
func absoluteRepoPath(repo string) string {
	absolute, err := filepath.Abs(repo)
	if err != nil {
		return repo
	}
	return absolute
}

// repoKeyStrict is repoKey for a caller that keeps the answer it keys: metadata git may not run on,
// or a failed remote lookup, is an error rather than the local/<basename> fallback. A repository
// with no remote configured is not a failure and keys as local/<basename>, as in repoKey.
func repoKeyStrict(ctx context.Context, repo string) (string, error) {
	repo = absoluteRepoPath(repo)
	if !gitMetadataSafeForSubprocessContext(ctx, repo) {
		return "", gitMetadataRefusalError(repo)
	}
	urls, err := gitutil.RemoteURLsStrict(ctx, repo)
	if err != nil {
		return "", err
	}
	for _, remoteURL := range urls {
		if key, ok := githubRepoKey(remoteURL); ok {
			return key, nil
		}
	}
	return "local/" + filepath.Base(repo), nil
}

func githubRemoteURLs(ctx context.Context, repo string) []string {
	urls, err := gitutil.RemoteURLs(ctx, repo)
	if err != nil {
		return nil
	}
	return urls
}

var (
	githubRepoKeyRe  = regexp.MustCompile(`^git@github\.com:([^/]+)/(.+)$`)
	githubRepoKeyRe2 = regexp.MustCompile(`^https://github\.com/([^/]+)/(.+)$`)
	githubRepoKeyRe3 = regexp.MustCompile(`^http://github\.com/([^/]+)/(.+)$`)
	githubRepoKeyRe4 = regexp.MustCompile(`^ssh://git@github\.com/([^/]+)/(.+)$`)
)

func githubRepoKey(remoteURL string) (string, bool) {
	remoteURL = strings.TrimSpace(remoteURL)
	remoteURL = strings.TrimRight(remoteURL, "/")
	remoteURL = strings.TrimSuffix(remoteURL, ".git")
	patterns := []*regexp.Regexp{
		githubRepoKeyRe,
		githubRepoKeyRe2,
		githubRepoKeyRe3,
		githubRepoKeyRe4,
	}
	for _, pattern := range patterns {
		matches := pattern.FindStringSubmatch(remoteURL)
		if len(matches) != 3 {
			continue
		}
		owner := strings.TrimSpace(matches[1])
		name := strings.TrimSpace(matches[2])
		if owner == "" || name == "" || strings.Contains(name, "/") {
			continue
		}
		return "gh/" + owner + "/" + name, true
	}
	return "", false
}

func containerName(qualifiedName string) string {
	index := strings.LastIndex(qualifiedName, ".")
	if index < 0 {
		return ""
	}
	return qualifiedName[:index]
}

func contentHash(content []byte) string {
	sum := sha256.Sum256(content)
	return hex.EncodeToString(sum[:])
}

func sortedKeys(set map[string]struct{}) []string {
	out := make([]string, 0, len(set))
	for key := range set {
		out = append(out, key)
	}
	sort.Strings(out)
	return out
}

// sortedKeysOf returns a map's string keys in sorted order, so iterating them
// yields a deterministic stream order regardless of Go's randomized map order.
func sortedKeysOf[V any](m map[string]V) []string {
	out := make([]string, 0, len(m))
	for key := range m {
		out = append(out, key)
	}
	sort.Strings(out)
	return out
}

func unsupportedLanguageHint(path string) string {
	switch strings.ToLower(filepath.Ext(path)) {
	case ".f90", ".for", ".fsharp":
		return "unsupported source extension " + filepath.Ext(path)
	default:
		return ""
	}
}

func absInt(x int) int {
	if x < 0 {
		return -x
	}
	return x
}

var errRelationScanStopped = errors.New("relation scan stopped")
