package sem

import "io"

// moduleKind labels a synthetic entity that represents file/module scope: code
// that lives outside any named symbol (top-level statements, imports, comments).
// Changes attributed to it keep module-scope edits visible in the diff instead
// of being dropped as null.
const moduleKind = "module"

type Entity struct {
	Kind        string `json:"kind"`
	Name        string `json:"name"`
	Signature   string `json:"signature"`
	StartLine   int    `json:"start_line"`
	EndLine     int    `json:"end_line"`
	BodyHash    string `json:"body_hash"`
	Fingerprint string `json:"fingerprint"`
	// similaritySource preserves body evidence when Signature is shortened for
	// display and type analysis (currently Julia declaration headers). Rename
	// and move fallback matching use it only when exact hashes do not match.
	// Private parse metadata keeps full definitions out of the frozen schema.
	similaritySource string
	// Local marks a callable defined inside another function (a nested/closure
	// def). It is still a real symbol, but it is only callable from within its
	// enclosing function, so call resolution must not name-match it across scopes.
	Local bool `json:"-"`
	// bodyless marks a declaration that declares a callable without defining it:
	// a TypeScript overload signature or an ambient `declare function`. It is a
	// real symbol (the declared types live only there), but it is NOT a second
	// definition of the name — the implementation right below it is. Two rules
	// depend on the distinction: the implementation must keep the bare
	// compound-v1 symbol ID no matter how many signatures precede it, and a call
	// that lands on an overload set must resolve to the implementation instead of
	// being downgraded as ambiguous. Private, like the other parse metadata, so
	// the frozen schema is unchanged.
	bodyless bool
	// cPlusPlusOwners are the declaration's legal lexical C++ owner spellings,
	// including bounded aliases produced by omitting inline namespaces. The
	// rollback parser keeps immediate-container qualification. The Rust
	// parser includes named namespaces in QualifiedName.
	cPlusPlusOwners         []string
	cPlusPlusDefinitionName string
	// cLinkage marks a declaration that sits inside an `extern "C" { ... }`
	// block (see declaredWithCLinkage). It is the only per-declaration record of
	// which half of a dual-use C++-labelled header a C translation unit may
	// name. Private, like the other parse metadata, so the frozen schema and the
	// compound-v1 IDs are unchanged.
	cLinkage bool
	vue      *vueDeclaration
	// sourceStartByte/sourceEndByte are the exact tree-sitter declaration range.
	// They are internal parse metadata: public schema and stable symbol identity
	// intentionally remain line based. A zero start is valid when end > start.
	sourceStartByte int
	sourceEndByte   int
	// Enclosing lexical block of a nested JS/TS declaration. The symbol
	// container alone cannot distinguish siblings in different blocks.
	jsBlock jsBlockScope
	// Byte offset of a direct JS object method’s variable declarator.
	// The declaration keyword precedes the binding, so zero means absent.
	jsObjectOwner uint32
	// nameLine is the 1-based line of the token that NAMES the declaration in the parse tree (the
	// grammar's `name` field, or the identifier leaf spelled like the name outside comments,
	// literals and annotations), 0 when the extractor had no parse node for it. It is what renderers
	// anchor on instead of guessing the naming line from text: an annotation argument, a doc
	// comment, a raw string or a type spelled like the name is never the name node. Private parse
	// metadata, like the byte range, so the frozen schema is unchanged.
	nameLine int
	// declarationLine is the 1-based first line of the declaration node itself when StartLine was
	// moved up to a wrapper around it (a Python decorator, a C++ template head; see
	// extendEntityToDeclarationWrapper), 0 otherwise. The relation scans start reading here, so
	// a wrapper changes the symbol's span but none of its relations. Private parse metadata.
	declarationLine int
	// parameterNames holds JS/TS parameter identifiers read from the
	// declaration's formal_parameters AST node (internal parse metadata, like
	// the byte range). Signature-string parsing cannot recover these reliably:
	// generic clauses may themselves contain parenthesized function types.
	parameterNames      []string
	parameterNamesKnown bool
	// paramTypeText/returnTypeText hold the callable's declared types as the
	// parse tree delimits them, so the type passes do not have to re-guess
	// where a signature's parameter list ends. signatureTypesKnown separates
	// "the grammar says this callable declares no return type" from "no parser
	// metadata"; both stay private to preserve the frozen schema.
	paramTypeText       string
	returnTypeText      string
	signatureTypesKnown bool
	// changeSignature, changeBody and changeDecoration are the Rust change
	// worker's keys for this declaration: hashes of its header, its whole
	// declaration with each nested declaration reduced to a placeholder, and
	// its attributes, decorators, annotations and doc comments. Comments and
	// the whitespace between tokens are left out of all three. changeKeyed
	// marks them present; the diff uses them only when both sides have them.
	changeSignature  string
	changeBody       string
	changeDecoration string
	// writtenSignature is the change worker's digest of the signature as
	// written when Signature redacts values (secrets in defaults), empty
	// otherwise: signatureKey compares it, so an edited redacted value is a
	// signature change even without change keys.
	writtenSignature string
	changeKeyed      bool
}

type EntityChange struct {
	Type            string `json:"type"`
	Kind            string `json:"kind"`
	Name            string `json:"name"`
	OldName         string `json:"old_name,omitempty"`
	NewName         string `json:"new_name,omitempty"`
	OldSignature    string `json:"old_signature,omitempty"`
	NewSignature    string `json:"new_signature,omitempty"`
	OldPath         string `json:"old_path,omitempty"`
	NewPath         string `json:"new_path,omitempty"`
	BeforeStartLine int    `json:"before_start_line,omitempty"`
	AfterStartLine  int    `json:"after_start_line,omitempty"`
	DependentsCount int    `json:"dependents_count"`
	// DependentsEvidence states how much DependentsCount can be trusted. The scan
	// behind it is always a token-level heuristic (see dependentsEvidenceState in
	// dependents.go) — it can undercount a caller reached only through an alias,
	// reflection, or a generated binding whose text never spells the changed
	// name — so this defaults to "partial" even on a clean scan, and escalates to
	// "requires_verification" when the scan itself hit a limit (a time budget, an
	// unreadable or too-large candidate file, or a parse failure) that means some
	// candidate files were never counted at all.
	DependentsEvidence EvidenceState `json:"dependents_evidence"`
	Similarity         float64       `json:"similarity,omitempty"`
	// Reconciliation carries explicit identity-continuity metadata when a
	// delete+add pair was reconciled to a single change: RENAMED (same file),
	// MOVED (across files), or RECONCILED_FROM. Empty for ordinary changes.
	Reconciliation string `json:"reconciliation,omitempty"`
}

type FileChange struct {
	Path     string         `json:"path"`
	OldPath  string         `json:"old_path,omitempty"`
	Status   string         `json:"status"`
	Language string         `json:"language,omitempty"`
	Changes  []EntityChange `json:"changes"`
}

type Result struct {
	IdentityRevision string            `json:"identity_revision,omitempty"`
	Checkpoint       string            `json:"checkpoint,omitempty"`
	Base             string            `json:"base"`
	Head             string            `json:"head"`
	Files            []FileChange      `json:"files"`
	Warnings         []ProviderWarning `json:"warnings,omitempty"`
	// SchemaVersion pins the shape of this Result so a copy persisted into
	// checkpoint metadata can be read back knowing which schema it was written
	// under. Populated centrally from the package SchemaVersion const at the
	// single place Result is constructed with real content
	// (AnalyzeGitRangeWithOptions) — every caller (diff, analyze, checkpoint)
	// funnels through it.
	SchemaVersion string `json:"schema_version"`
	// ProducerVersion is the entire-graph binary version that produced this
	// Result (build-time version threaded from main.go via Options.Version).
	// Optional/omitted when the caller has no version to attribute.
	ProducerVersion string `json:"producer_version,omitempty"`
}

type Parser interface {
	Parse(path, content string) ([]Entity, string)
}

func WriteText(out io.Writer, result Result) {
	writeText(out, result)
}
