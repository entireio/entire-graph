package sem

import (
	"bufio"
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	stdhash "hash"
	"io"
	"net/url"
	"slices"
	"sort"
	"strconv"
	"strings"

	scippb "github.com/scip-code/scip/bindings/go/scip"
	"google.golang.org/protobuf/proto"
)

// CompactSnapshotFormatVersion is the fixed wire version for compact snapshots.
const CompactSnapshotFormatVersion = 1

// CompactSnapshotEncoder writes the compact, line-delimited snapshot format.
// The dictionary is intentionally emitted as soon as a record needs its strings:
// this keeps the writer streaming while preserving byte-for-byte determinism.
type CompactSnapshotEncoder struct {
	encoder         *json.Encoder
	out             io.Writer
	strings         map[string]int
	dictionary      []string
	dictionaryBytes int64
	wroteHeader     bool
	wroteSummary    bool
	// summaryLineLimit overrides compactSnapshotSummaryLineCeiling. It exists so
	// the ceiling can be exercised without materializing half a gigabyte, and is
	// zero (meaning the ceiling) everywhere else.
	summaryLineLimit int
}

func NewCompactSnapshotEncoder(out io.Writer) *CompactSnapshotEncoder {
	encoder := json.NewEncoder(out)
	encoder.SetEscapeHTML(false)
	return &CompactSnapshotEncoder{encoder: encoder, out: out, strings: map[string]int{"": 0}, dictionary: []string{""}}
}

// Encode accepts exactly the public snapshot record types. Header is first and
// summary is last; all other records are dictionary-backed positional arrays.
func (encoder *CompactSnapshotEncoder) Encode(record any) error {
	if encoder.wroteSummary {
		return errors.New("compact snapshot summary must be last")
	}
	switch typed := record.(type) {
	case SnapshotHeader:
		if encoder.wroteHeader {
			return errors.New("compact snapshot has more than one header")
		}
		encoder.wroteHeader = true
		return encoder.writeLine([]any{"h", CompactSnapshotFormatVersion, typed})
	case SnapshotSummary:
		if !encoder.wroteHeader {
			return errors.New("compact snapshot header must be first")
		}
		encoder.wroteSummary = true
		return encoder.writeSummaryLine([]any{"m", typed})
	case FileRecord:
		if !encoder.wroteHeader {
			return errors.New("compact snapshot header must be first")
		}
		return encoder.encodeData(encoder.fileRow(typed))
	case ExternalRecord:
		if !encoder.wroteHeader {
			return errors.New("compact snapshot header must be first")
		}
		return encoder.encodeData(encoder.externalRow(typed))
	case SymbolRecord:
		if !encoder.wroteHeader {
			return errors.New("compact snapshot header must be first")
		}
		return encoder.encodeData(encoder.symbolRow(typed))
	case RelationRecord:
		if !encoder.wroteHeader {
			return errors.New("compact snapshot header must be first")
		}
		return encoder.encodeData(encoder.relationRow(typed))
	default:
		return fmt.Errorf("unsupported compact snapshot record %T", record)
	}
}

func (encoder *CompactSnapshotEncoder) DictionaryBytes() int64 { return encoder.dictionaryBytes }

func (encoder *CompactSnapshotEncoder) encodeData(row compactDataRow) error {
	return encoder.writeData(row.row, row.base)
}

// writeData writes dictionary additions immediately before the positional row.
func (encoder *CompactSnapshotEncoder) writeData(row []any, base int) error {
	if len(encoder.dictionary) > base {
		line, err := compactJSONLine([]any{"d", base, encoder.dictionary[base:]})
		if err != nil {
			return err
		}
		if _, err := encoder.out.Write(line); err != nil {
			return err
		}
		encoder.dictionaryBytes += int64(len(line))
	}
	return encoder.writeLine(row)
}

func (encoder *CompactSnapshotEncoder) writeLine(value any) error {
	return encoder.encoder.Encode(value)
}

// writeSummaryLine writes the summary and refuses to emit one past the ceiling
// the decoder reads back.
//
// The summary is the one line whose length is not a property of the format, so
// the two sides have to agree on a number somewhere. Agreeing here makes the
// ceiling an INVARIANT of the artifact rather than a decoder policy: a snapshot
// this build writes is a snapshot this build reads, whatever listing cap either
// side was configured with. Refusing at encode time is also the failure a caller
// can act on — the alternative is a file written successfully and unreadable
// later, which is the defect this whole area exists to remove.
//
// The limit is enforced by the writer rather than by measuring a copy first, so
// the summary is never held twice.
func (encoder *CompactSnapshotEncoder) writeSummaryLine(value any) error {
	limit := encoder.summaryLineLimit
	if limit <= 0 {
		limit = compactSnapshotSummaryLineCeiling
	}
	bounded := &boundedSummaryWriter{out: encoder.out, limit: limit}
	lineEncoder := json.NewEncoder(bounded)
	lineEncoder.SetEscapeHTML(false)
	return lineEncoder.Encode(value)
}

// boundedSummaryWriter passes writes through until they would take the summary
// past limit, and refuses the write that would.
type boundedSummaryWriter struct {
	out     io.Writer
	limit   int
	written int
}

func (writer *boundedSummaryWriter) Write(payload []byte) (int, error) {
	if writer.written+len(payload) > writer.limit {
		return 0, fmt.Errorf(
			"compact snapshot summary is %d bytes, past the %d-byte limit the decoder reads back",
			writer.written+len(payload), writer.limit,
		)
	}
	written, err := writer.out.Write(payload)
	writer.written += written
	if err == nil && written != len(payload) {
		// An io.Writer may report a short write with no error. The summary
		// closes the artifact, so a truncated one is a snapshot no reader can
		// finish.
		return written, io.ErrShortWrite
	}
	return written, err
}

func compactJSONLine(value any) ([]byte, error) {
	var out bytes.Buffer
	encoder := json.NewEncoder(&out)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(value); err != nil {
		return nil, err
	}
	return out.Bytes(), nil
}

func (encoder *CompactSnapshotEncoder) intern(value string) int {
	if index, ok := encoder.strings[value]; ok {
		return index
	}
	index := len(encoder.dictionary)
	encoder.strings[value] = index
	encoder.dictionary = append(encoder.dictionary, value)
	return index
}

// Released schema 1.x readers refuse a file row that is not six fields long,
// but ignore a dictionary string that no row names. A file's dialect is such a
// string, in the update right before its row. It starts with a NUL, which no
// path, name or parsed source text holds, and names the file by its ID's index.
const compactDialectPrefix = "\x00dialect:"

func compactDialect(id int, dialect string) string {
	return compactDialectPrefix + strconv.Itoa(id) + ":" + dialect
}

func decodeCompactDialect(value string) (id int, dialect string, ok bool) {
	rest, ok := strings.CutPrefix(value, compactDialectPrefix)
	if !ok {
		return 0, "", false
	}
	index, dialect, ok := strings.Cut(rest, ":")
	id, err := strconv.Atoi(index)
	return id, dialect, ok && err == nil && dialect != ""
}

func (encoder *CompactSnapshotEncoder) fileRow(record FileRecord) compactDataRow {
	base := len(encoder.dictionary)
	id := encoder.intern(record.ID)
	row := []any{"f", id, encoder.intern(record.Path), encoder.intern(record.Blob), encoder.intern(record.Language), record.Bytes}
	if record.Dialect != "" {
		encoder.intern(compactDialect(id, record.Dialect))
	}
	return encoder.dataRow(row, base)
}

func (encoder *CompactSnapshotEncoder) externalRow(record ExternalRecord) compactDataRow {
	base := len(encoder.dictionary)
	row := []any{"x", encoder.intern(record.ID), encoder.intern(record.Kind), encoder.intern(record.Value), encoder.intern(record.FilePath), record.StartLine, record.EndLine, encoder.intern(record.Signature), encoder.intern(record.Language), record.External, encoder.intern(record.SourceSymbol), encoder.intern(record.SourceDetails)}
	return encoder.dataRow(row, base)
}

func (encoder *CompactSnapshotEncoder) symbolRow(record SymbolRecord) compactDataRow {
	base := len(encoder.dictionary)
	id := encoder.intern(record.ID)
	stableIDVersion := encoder.intern(record.StableIDVersion)
	kind := encoder.intern(record.Kind)
	name := encoder.intern(record.Name)
	qualifiedName := encoder.intern(record.QualifiedName)
	filePath := encoder.intern(record.FilePath)
	signature := encoder.intern(record.Signature)
	bodyHash := encoder.intern(record.BodyHash)
	language := encoder.intern(record.Language)
	containerID := encoder.intern(record.ContainerID)
	aliases := make([]int, len(record.Aliases))
	for i, alias := range record.Aliases {
		aliases[i] = encoder.intern(alias)
	}
	row := []any{"s", id, stableIDVersion, kind, name, qualifiedName, filePath, record.StartLine, record.EndLine, signature, bodyHash, language, containerID, aliases}
	if record.Recovered {
		row = append(row, true)
	}
	return encoder.dataRow(row, base)
}

func (encoder *CompactSnapshotEncoder) relationRow(record RelationRecord) compactDataRow {
	base := len(encoder.dictionary)
	fromID := encoder.intern(record.FromID)
	toID := encoder.intern(record.ToID)
	relationType := encoder.intern(record.Type)
	reason := encoder.intern(record.Reason)
	relationScope := encoder.intern(record.RelationScope)
	resolution := encoder.intern(record.Resolution)
	targetKind := encoder.intern(record.TargetKind)
	evidence := make([][]any, len(record.Evidence))
	for i, item := range record.Evidence {
		evidence[i] = []any{encoder.intern(item.Kind), encoder.intern(item.FilePath), item.StartLine, item.EndLine, encoder.intern(item.Detail)}
	}
	var warnings []int
	if record.WarningCodes != nil {
		warnings = make([]int, len(record.WarningCodes))
		for i, code := range record.WarningCodes {
			warnings[i] = encoder.intern(code)
		}
	}
	row := []any{"r", fromID, toID, relationType, record.Confidence, reason, relationScope, resolution, targetKind, evidence, warnings}
	// Optional trailing field. Emitted only when something was actually dropped,
	// so the row stays byte-identical for the overwhelming majority of relations.
	// Compact v1 readers accept either the original 11 fields or this 12th field.
	if record.EvidenceDropped > 0 {
		row = append(row, record.EvidenceDropped)
	}
	return encoder.dataRow(row, base)
}

// dataRow returns a sentinel row wrapper which lets Encode emit the dictionary
// update before its data row without giving callers access to codec internals.
func (encoder *CompactSnapshotEncoder) dataRow(row []any, base int) compactDataRow {
	return compactDataRow{row: row, base: base}
}

type compactDataRow struct {
	row  []any
	base int
}

// SCIPOmissionNote is the deterministic stderr companion for the experimental
// SCIP export. It names relation facts that cannot be represented as SCIP
// definition/reference occurrences.
type SCIPOmissionNote struct {
	RecordType                string         `json:"record_type"`
	Version                   string         `json:"version"`
	Format                    string         `json:"format"`
	UnsupportedRelationCounts map[string]int `json:"unsupported_relation_counts"`
	MissingTargetRelations    int            `json:"missing_target_relations"`
	MissingEvidenceRelations  int            `json:"missing_evidence_relations"`
	EmittedDefinitions        int            `json:"emitted_definitions"`
	EmittedReferences         int            `json:"emitted_references"`
	// Only full Rust exports carry private, measured identifier ranges.
	ReferenceSites *SCIPSiteReport `json:"reference_sites,omitempty"`
	// MissingSourceRelations counts relations whose resolved target needs a
	// local source symbol to carry the SCIP relationship, but has none.
	MissingSourceRelations int    `json:"missing_source_relations,omitempty"`
	WorktreeSnapshot       bool   `json:"worktree_snapshot,omitempty"`
	PartialSnapshot        bool   `json:"partial_snapshot,omitempty"`
	CompletenessLevel      string `json:"completeness_level,omitempty"`
	WarningCount           int    `json:"warning_count,omitempty"`
	PartialFailureCount    int    `json:"partial_failure_count,omitempty"`
	// UnidentifiedRecords counts records the encoder could not key and
	// therefore did not carry into the index: a file with no path, or a symbol
	// or external endpoint with no id. Such a record is a provider bug rather
	// than an expected input, but dropping one silently would make the index
	// quietly incomplete, which this format's whole point is to avoid.
	UnidentifiedRecords int `json:"unidentified_records,omitempty"`
	// UnlocatedSymbols counts symbols with no file path. They are emitted, so
	// they can still be referenced, but they land in a synthetic document and
	// carry no navigable definition location.
	UnlocatedSymbols int `json:"unlocated_symbols,omitempty"`
	// EmittedImplementations counts relationships emitted for the inheritance
	// family, which SCIP answers "Find Implementations" from.
	EmittedImplementations int `json:"emitted_implementations,omitempty"`
	// LanguageTiers classifies each language in the snapshot as "semantic" or
	// "inventory-only", carried through from the summary.
	//
	// SCIP has no way to express the difference: every discovered file becomes a
	// Document, so an inventory-only file -- discovered and listed, but never
	// parsed for symbols or relations -- is indistinguishable from a
	// semantically extracted one. A consumer deciding per language whether to
	// trust this feed cannot make that decision from the protobuf alone, and
	// this is the field that lets it.
	LanguageTiers map[string]string `json:"language_tiers,omitempty"`
	// Commit and Tree are the revision this index describes.
	//
	// They used to ride inside every symbol as the SCIP package version, which
	// gave a symbol a new identity on every commit. Removing them from the
	// moniker was right, but they then survived nowhere: SCIP Metadata carries
	// ToolInfo, ProjectRoot and an encoding and has no revision field, so two
	// committed exports of the same repository at the same project version were
	// indistinguishable from the artifacts alone. They belong here -- once per
	// index, where they identify the export without touching symbol identity.
	// Empty for a worktree export, which describes no commit; worktree_snapshot
	// says so.
	Commit string `json:"commit,omitempty"`
	Tree   string `json:"tree,omitempty"`
	// PartialFailures carries the summary's failure records, not just their
	// count. A count says something was skipped; only the records say which path
	// and why, which is what the provider contract requires unparseable input to
	// surface as. PartialFailureCount stays for consumers that only need the
	// number.
	PartialFailures []PartialFailure `json:"partial_failures,omitempty"`
}

// SCIPSnapshotEncoder writes an experimental SCIP Index protobuf for complete
// snapshots. The native provider stream is still the semantic authority; this
// encoder projects definition and reference-like facts into SCIP's navigation
// model and reports omitted relation families separately.
type SCIPSnapshotEncoder struct {
	out       io.Writer
	header    *SnapshotHeader
	summary   *SnapshotSummary
	files     map[string]FileRecord
	fileEnds  map[string]scippb.Position
	utf8Files int
	externals map[string]ExternalRecord
	symbols   map[string]SymbolRecord
	relations []RelationRecord
	sites     map[scipEdge]*scipSites
	// projectVersion is the SCIP package version: the project's own declared
	// version, never the commit. A commit here would give every symbol a new
	// identity on every commit, which defeats the cross-index linking the field
	// exists for. Commit provenance lives in Metadata and the omission note.
	projectVersion string
	wroteHeader    bool
	wroteSummary   bool
	note           SCIPOmissionNote
}

// NewSCIPSnapshotEncoder returns an encoder for one complete snapshot stream.
func NewSCIPSnapshotEncoder(out io.Writer, projectVersion string) *SCIPSnapshotEncoder {
	// Normalized through the same gate as SetProjectVersion. Bounding only the
	// setter left this constructor accepting an unbounded repository-controlled
	// version that is then copied into every symbol -- the same amplification the
	// bound exists to stop, reachable through a different door.
	projectVersion = normalizeSCIPProjectVersion(projectVersion, ScipProjectVersionUnknown)
	// SetProjectVersion may replace this before the summary; see its comment.
	return &SCIPSnapshotEncoder{
		out:            out,
		projectVersion: projectVersion,
		files:          map[string]FileRecord{},
		externals:      map[string]ExternalRecord{},
		symbols:        map[string]SymbolRecord{},
		note: SCIPOmissionNote{
			RecordType:                "scip_omissions",
			Version:                   "entire-graph-scip-omissions/v1",
			Format:                    "scip",
			UnsupportedRelationCounts: map[string]int{},
		},
	}
}

func (encoder *SCIPSnapshotEncoder) Encode(record any) error {
	if encoder.wroteSummary {
		return errors.New("scip snapshot summary must be last")
	}
	switch typed := record.(type) {
	case SnapshotHeader:
		if encoder.wroteHeader {
			return errors.New("scip snapshot has more than one header")
		}
		encoder.wroteHeader = true
		header := typed
		encoder.header = &header
		return nil
	case SnapshotSummary:
		if !encoder.wroteHeader {
			return errors.New("scip snapshot header must be first")
		}
		encoder.wroteSummary = true
		summary := typed
		encoder.summary = &summary
		payload, err := encoder.marshalIndex()
		if err != nil {
			return err
		}
		var written int
		written, err = encoder.out.Write(payload)
		if err == nil && written != len(payload) {
			err = io.ErrShortWrite
		}
		return err
	case FileRecord:
		if !encoder.wroteHeader {
			return errors.New("scip snapshot header must be first")
		}
		if typed.Path == "" {
			encoder.note.UnidentifiedRecords++
			return nil
		}
		encoder.files[typed.Path] = typed
		return nil
	case ExternalRecord:
		if !encoder.wroteHeader {
			return errors.New("scip snapshot header must be first")
		}
		if typed.ID == "" {
			encoder.note.UnidentifiedRecords++
			return nil
		}
		encoder.externals[typed.ID] = typed
		return nil
	case SymbolRecord:
		if !encoder.wroteHeader {
			return errors.New("scip snapshot header must be first")
		}
		if typed.ID == "" {
			encoder.note.UnidentifiedRecords++
			return nil
		}
		encoder.symbols[typed.ID] = typed
		return nil
	case RelationRecord:
		if !encoder.wroteHeader {
			return errors.New("scip snapshot header must be first")
		}
		encoder.relations = append(encoder.relations, typed)
		return nil
	default:
		return fmt.Errorf("unsupported scip snapshot record %T", record)
	}
}

// SetProjectVersion supplies the SCIP package version after construction.
//
// The version comes from the snapshot build itself, through the provider's
// validated content reader, so it arrives after the encoder exists but before
// the summary that triggers marshalling -- which is the only deadline, since
// nothing is written until then. A blank value leaves the fallback in place.
func (encoder *SCIPSnapshotEncoder) SetProjectVersion(version string) {
	if normalized := normalizeSCIPProjectVersion(version, ""); normalized != "" {
		encoder.projectVersion = normalized
	}
}

// normalizeSCIPProjectVersion trims a version and rejects one too long to be a
// version, returning fallback instead.
//
// One gate for both entry points: the value is repository-controlled and is
// copied into every emitted symbol, so an unbounded one amplifies into the whole
// index. Rejected rather than truncated -- a truncated version silently names a
// different package.
func normalizeSCIPProjectVersion(version, fallback string) string {
	version = strings.TrimSpace(version)
	if version == "" || len(version) > ScipProjectVersionMaxLen {
		return fallback
	}
	return version
}

// OmissionNote returns a copy of the current export accounting.
func (encoder *SCIPSnapshotEncoder) OmissionNote() SCIPOmissionNote {
	note := encoder.note
	note.UnsupportedRelationCounts = map[string]int{}
	for key, value := range encoder.note.UnsupportedRelationCounts {
		note.UnsupportedRelationCounts[key] = value
	}
	if note.ReferenceSites != nil {
		report := *note.ReferenceSites
		report.ByLanguage = make(map[string]map[string]*SCIPReferenceCoverage, len(report.ByLanguage))
		for lang, families := range note.ReferenceSites.ByLanguage {
			report.ByLanguage[lang] = make(map[string]*SCIPReferenceCoverage, len(families))
			for family, coverage := range families {
				counts := *coverage
				report.ByLanguage[lang][family] = &counts
			}
		}
		note.ReferenceSites = &report
	}
	return note
}

func (encoder *SCIPSnapshotEncoder) marshalIndex() ([]byte, error) {
	header := SnapshotHeader{Provider: ProviderName}
	if encoder.header != nil {
		header = *encoder.header
	}
	explicitWorktree := scipSummaryHasWarning(encoder.summary, "W_WORKTREE_SNAPSHOT")
	worktree := explicitWorktree || scipSummaryHasWarning(encoder.summary, "E_NO_GIT_HEAD")
	if worktree {
		header.Commit = ""
		header.Tree = ""
	}
	encoder.note.UnsupportedRelationCounts = map[string]int{}
	encoder.note.MissingTargetRelations = 0
	encoder.note.MissingSourceRelations = 0
	encoder.note.MissingEvidenceRelations = 0
	encoder.note.EmittedDefinitions = 0
	encoder.note.EmittedReferences = 0
	encoder.note.EmittedImplementations = 0
	encoder.note.UnlocatedSymbols = 0
	encoder.note.WorktreeSnapshot = worktree
	// header.Commit/Tree are blanked above for a worktree export, so this
	// carries the revision exactly when there is one.
	encoder.note.Commit = header.Commit
	encoder.note.Tree = header.Tree

	documents := map[string]*scippb.Document{}
	documentFor := func(filePath, language string) *scippb.Document {
		if filePath == "" {
			filePath = "_unknown"
		}
		doc, ok := documents[filePath]
		if !ok {
			doc = &scippb.Document{
				RelativePath:     filePath,
				PositionEncoding: scippb.PositionEncoding_UTF8CodeUnitOffsetFromLineStart,
			}
			documents[filePath] = doc
		}
		if doc.Language == "" {
			if language != "" {
				doc.Language = scipLanguage(language)
			} else if file, ok := encoder.files[filePath]; ok {
				doc.Language = scipLanguage(file.Language)
			}
		}
		return doc
	}

	filePaths := scipSortedKeys(encoder.files)
	for _, filePath := range filePaths {
		file := encoder.files[filePath]
		_ = documentFor(file.Path, file.Language)
	}

	symbolIDs := scipSortedKeys(encoder.symbols)
	symbols := make(map[string]string, len(symbolIDs))
	// Local symbols get an injective per-document counter, not a hash.
	//
	// A callable defined inside another function cannot be referenced outside its
	// document, and SCIP says so with `local <id>`, scoped to the Document. The
	// id only has to be unique within that document, so a counter over the sorted
	// record ids is both deterministic and collision-free by construction. A
	// truncated digest would not be: 12 hex is 48 bits, and a collision merges two
	// unrelated closures' definitions, references and relationships into one
	// symbol -- silently, because both sides remain valid SCIP.
	localCounts := map[string]int{}
	for _, id := range symbolIDs {
		record := encoder.symbols[id]
		if record.Local {
			symbols[id] = "local " + strconv.Itoa(localCounts[record.FilePath])
			localCounts[record.FilePath]++
			continue
		}
		symbols[id] = scipSymbol(header, encoder.projectVersion, record)
	}
	externalIDs := scipSortedKeys(encoder.externals)
	externals := make(map[string]string, len(externalIDs))
	for _, id := range externalIDs {
		externals[id] = scipExternalSymbol(header, encoder.projectVersion, encoder.externals[id])
	}

	infos := make(map[string]*scippb.SymbolInformation, len(symbolIDs))
	for _, id := range symbolIDs {
		record := encoder.symbols[id]
		scipID := symbols[id]
		if record.FilePath == "" {
			encoder.note.UnlocatedSymbols++
		}
		doc := documentFor(record.FilePath, record.Language)
		info := &scippb.SymbolInformation{
			Symbol:      scipID,
			DisplayName: scipFirstNonEmpty(record.Name, record.QualifiedName, record.ID),
			Kind:        scipKind(record.Kind),
		}
		info.SignatureDocumentation = scipSignatureDocumentation(record.Language, record.Signature)
		if record.ContainerID != "" {
			if parent := encoder.symbols[record.ContainerID]; !parent.Local || parent.FilePath == record.FilePath {
				info.EnclosingSymbol = symbols[record.ContainerID]
			}
		}
		if record.QualifiedName != "" && record.QualifiedName != record.Name {
			info.Documentation = append(info.Documentation, record.QualifiedName)
		}
		infos[id] = info
		doc.Symbols = append(doc.Symbols, info)
		if record.StartLine > 0 {
			// The definition occurrence marks the DECLARATION, not the whole
			// body. Spanning declaration-through-body made the definition
			// overlap every call inside it, so a positional lookup anywhere in a
			// multi-line function matched both the definition and whatever
			// reference sat on that line. The full span is what enclosing_range
			// is for.
			occurrence := encoder.occurrenceFromLines(record.FilePath, record.StartLine, record.StartLine, scipID, int32(scippb.SymbolRole_Definition))
			if record.EndLine > record.StartLine {
				occurrence.SetEnclosingSourceRange(encoder.rangeFromLines(record.FilePath, record.StartLine, record.EndLine))
			}
			doc.Occurrences = append(doc.Occurrences, occurrence)
			encoder.note.EmittedDefinitions++
		}
	}

	externalInfos := make([]*scippb.SymbolInformation, 0, len(externalIDs))
	for _, id := range externalIDs {
		record := encoder.externals[id]
		info := &scippb.SymbolInformation{
			Symbol:      externals[id],
			DisplayName: scipFirstNonEmpty(record.Value, record.ID),
			Kind:        scipKind(record.Kind),
		}
		info.SignatureDocumentation = scipSignatureDocumentation(record.Language, record.Signature)
		if record.SourceDetails != "" {
			info.Documentation = append(info.Documentation, record.SourceDetails)
		}
		externalInfos = append(externalInfos, info)
	}

	var measured *scipProjection
	if encoder.sites != nil {
		measured = encoder.newSCIPProjection()
	}
	for _, relation := range encoder.relations {
		relationType := strings.ToUpper(relation.Type)
		if relationType == "DEFINES" || relationType == "CONTAINS" {
			// These are normally redundant: EnclosingSymbol carries CONTAINS,
			// while a symbol's document and definition occurrence carry DEFINES.
			// That only holds when the relation agrees with the corresponding
			// native metadata. Extension members -- a method attached to a
			// receiver declared elsewhere -- produce a CONTAINS whose parent is
			// NOT the symbol's container, and that membership is in no other
			// field, so skipping it silently made the note report a completeness
			// the protobuf did not have.
			// The child is the structural target for both relation families. A
			// missing one cannot be represented by the symbol metadata or a
			// definition occurrence, and must not be misclassified as an
			// unsupported-but-present relation.
			child, ok := encoder.symbols[relation.ToID]
			if !ok {
				encoder.note.MissingTargetRelations++
				continue
			}
			if relationType == "CONTAINS" {
				if parent, ok := encoder.symbols[relation.FromID]; !ok || (parent.Local && parent.FilePath != child.FilePath) {
					encoder.note.MissingSourceRelations++
					continue
				}
				if child.ContainerID != relation.FromID {
					encoder.note.UnsupportedRelationCounts[relationType]++
				}
				continue
			}
			// A native DEFINES source is the repository-scoped file id derived
			// from the child's path. Anything else describes membership that the
			// SCIP definition occurrence does not prove.
			if child.FilePath == "" || relation.FromID != fileID(header.RepoKey, child.FilePath) {
				encoder.note.UnsupportedRelationCounts[relationType]++
			}
			continue
		}
		if !scipReferenceRelation(relationType) {
			encoder.note.UnsupportedRelationCounts[relationType]++
			continue
		}
		var sites *scipSites
		if measured != nil {
			sites = encoder.sites[scipEdge{relation.FromID, relation.ToID, relation.Type}]
			if sites != nil {
				// A retained edge consumes its merged site batch exactly once.
				if !measured.pending[sites] {
					continue
				}
				delete(measured.pending, sites)
			}
		}
		target := symbols[relation.ToID]
		record, internal := encoder.symbols[relation.ToID]
		targetKind := record.Kind
		if !internal {
			target = externals[relation.ToID]
			targetKind = encoder.externals[relation.ToID].Kind
		}
		// A heuristic edge can point into a closure in another file. Its
		// "local N" would resolve to nothing or, worse, an unrelated symbol
		// with the same counter in the source document.
		if target == "" || (record.Local && !encoder.sourceInDocument(relation.FromID, record.FilePath)) {
			encoder.note.MissingTargetRelations++
			if measured != nil {
				measured.project(encoder, relation, "", sites, documents)
			}
			continue
		}
		if scipImplementationRelation(relationType) {
			// SCIP answers "Find Implementations" from SymbolInformation
			// relationships, not from occurrences. Emitting these only as
			// reference occurrences meant the navigation they exist for
			// returned nothing, and because the types count as supported the
			// loss was not reported either.
			source, sourceExists := encoder.symbols[relation.FromID]
			if info := infos[relation.FromID]; sourceExists && info != nil {
				// is_reference is not "this is a reference"; it tells a consumer
				// to MERGE the related symbol's references into this one's. That
				// is right for a member override -- Find References on the base
				// method should reach the override's callers -- and wrong for a
				// type relationship, where it makes Find References on a base
				// type report every subtype's definition as a reference to it. Both
				// endpoints must be members; an unknown or mismatched target kind
				// fails closed.
				memberLevel := methodLikeSCIPKind(source.Kind) && methodLikeSCIPKind(targetKind)
				info.Relationships = append(info.Relationships, &scippb.Relationship{
					Symbol:           target,
					IsImplementation: true,
					IsReference:      memberLevel,
				})
				encoder.note.EmittedImplementations++
			} else {
				encoder.note.MissingSourceRelations++
			}
		}
		if measured != nil {
			measured.project(encoder, relation, target, sites, documents)
			continue
		}
		emitted := false
		for _, evidence := range relation.Evidence {
			if evidence.FilePath == "" || evidence.StartLine <= 0 || (record.Local && evidence.FilePath != record.FilePath) {
				continue
			}
			doc := documentFor(evidence.FilePath, "")
			doc.Occurrences = append(doc.Occurrences, encoder.occurrenceFromLines(evidence.FilePath, evidence.StartLine, evidence.EndLine, target, scipRoles(relationType)))
			encoder.note.EmittedReferences++
			emitted = true
		}
		if !emitted {
			encoder.note.MissingEvidenceRelations++
		}
	}

	if measured != nil {
		// A resolver can report sites before a later pass filters its edge.
		// Account for those sites without inventing an occurrence or relation.
		for batch := range measured.pending {
			encoder.note.ReferenceSites.OmittedSites += len(batch.ranges)
		}
	}
	index := &scippb.Index{Metadata: scipMetadata(header, explicitWorktree)}
	// A configured snapshot checks disk bytes independently of the
	// decoded UTF-8 positions. An oversized file can have a document
	// without a complete read, and synthetic documents have no source.
	if encoder.fileEnds != nil && encoder.utf8Files != len(documents) {
		index.Metadata.TextDocumentEncoding = scippb.TextEncoding_UnspecifiedTextEncoding
	}
	for _, info := range infos {
		if len(info.Relationships) > 0 {
			info.Relationships = scippb.CanonicalizeRelationships(info.Relationships)
		}
	}
	for _, docPath := range scipSortedKeys(documents) {
		doc := documents[docPath]
		sortSCIPDocument(doc)
		if measured == nil {
			// Legacy evidence can give several edges the same whole-line
			// occurrence. They all had evidence, but SCIP emits it only once.
			before := len(doc.Occurrences)
			doc.Occurrences = slices.CompactFunc(doc.Occurrences, func(a, b *scippb.Occurrence) bool {
				return !scippb.SymbolRole_Definition.Matches(a) && a.SymbolRoles == b.SymbolRoles && a.Compare(b) == 0
			})
			encoder.note.EmittedReferences -= before - len(doc.Occurrences)
		}
		index.Documents = append(index.Documents, doc)
	}
	sort.Slice(externalInfos, func(i, j int) bool { return externalInfos[i].Symbol < externalInfos[j].Symbol })
	index.ExternalSymbols = externalInfos
	return proto.MarshalOptions{Deterministic: true}.Marshal(index)
}

func (encoder *SCIPSnapshotEncoder) sourceInDocument(id, path string) bool {
	if id == "" || path == "" {
		return false
	}
	// Both file and symbol IDs can be sources of native relations.
	return encoder.files[path].ID == id || encoder.symbols[id].FilePath == path
}

func scipSummaryHasWarning(summary *SnapshotSummary, code string) bool {
	if summary == nil {
		return false
	}
	for _, warning := range summary.Warnings {
		if warning.Code == code {
			return true
		}
	}
	return false
}

func scipMetadata(header SnapshotHeader, worktree bool) *scippb.Metadata {
	arguments := []string{"snapshot", "--format", "scip"}
	if worktree {
		arguments = append(arguments, "--worktree")
	}
	return &scippb.Metadata{
		ToolInfo: &scippb.ToolInfo{
			Name:      ProviderName,
			Version:   header.ProviderVersion,
			Arguments: arguments,
		},
		ProjectRoot:          scipProjectRoot(header.RepoRoot),
		TextDocumentEncoding: scippb.TextEncoding_UTF8,
	}
}

func sortSCIPDocument(doc *scippb.Document) {
	sort.Slice(doc.Occurrences, func(i, j int) bool {
		left, right := doc.Occurrences[i], doc.Occurrences[j]
		if compare := left.Compare(right); compare != 0 {
			return compare < 0
		}
		return left.SymbolRoles < right.SymbolRoles
	})
	sort.Slice(doc.Symbols, func(i, j int) bool {
		left, right := doc.Symbols[i], doc.Symbols[j]
		if left.Symbol != right.Symbol {
			return left.Symbol < right.Symbol
		}
		if left.Kind != right.Kind {
			return left.Kind < right.Kind
		}
		return left.DisplayName < right.DisplayName
	})
}

func scipSignatureDocumentation(language, signature string) *scippb.Signature {
	if signature == "" {
		return nil
	}
	return &scippb.Signature{Language: scipLanguage(language), Text: signature}
}

func (encoder *SCIPSnapshotEncoder) occurrenceFromLines(path string, startLine, endLine int, symbol string, roles int32) *scippb.Occurrence {
	occurrence := &scippb.Occurrence{Symbol: symbol, SymbolRoles: roles}
	occurrence.SetSourceRange(encoder.rangeFromLines(path, startLine, endLine))
	return occurrence
}

func (encoder *SCIPSnapshotEncoder) rangeFromLines(path string, startLine, endLine int) scippb.Range {
	if startLine < 1 {
		startLine = 1
	}
	if endLine < startLine {
		endLine = startLine
	}
	start := scippb.Position{Line: int32(startLine - 1)}
	// A whole-line range normally ends at the start of the following line.
	// Empty files and unterminated lines have no such position. Some file
	// scopes also count the empty line after a trailing LF.
	end := scippb.Position{Line: int32(endLine)}
	if eof, ok := encoder.fileEnds[path]; ok && end.Line > eof.Line {
		end = eof
		if start.Line > eof.Line {
			start = eof
		}
	}
	return scippb.Range{Start: start, End: end}
}

func scipReferenceRelation(relationType string) bool {
	switch relationType {
	case "IMPORTS", "CALLS", "CONSTRUCTS", "ASYNC_CALLS", "EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES", "USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "READS_FIELD", "WRITES_FIELD", "ACCESSES", goValueReference:
		return true
	default:
		return false
	}
}

// scipImplementationRelation reports whether a relation is the kind SCIP
// expresses as a SymbolInformation relationship rather than only as an
// occurrence.
func scipImplementationRelation(relationType string) bool {
	switch relationType {
	case "IMPLEMENTS", "INHERITS", "EXTENDS", "OVERRIDES":
		return true
	}
	return false
}

func scipRoles(relationType string) int32 {
	switch relationType {
	case "IMPORTS":
		return int32(scippb.SymbolRole_Import)
	case "WRITES_FIELD":
		return int32(scippb.SymbolRole_WriteAccess)
	case "READS_FIELD":
		return int32(scippb.SymbolRole_ReadAccess)
	default:
		return 0
	}
}

func scipKind(kind string) scippb.SymbolInformation_Kind {
	switch strings.ToLower(kind) {
	case "method":
		return scippb.SymbolInformation_Method
	case "function", "func":
		return scippb.SymbolInformation_Function
	case "constructor":
		return scippb.SymbolInformation_Constructor
	case "class":
		return scippb.SymbolInformation_Class
	case "interface":
		return scippb.SymbolInformation_Interface
	case "struct":
		return scippb.SymbolInformation_Struct
	case "enum":
		return scippb.SymbolInformation_Enum
	case "macro":
		return scippb.SymbolInformation_Macro
	case "message":
		return scippb.SymbolInformation_Message
	case "rpc":
		return scippb.SymbolInformation_Method
	case "service":
		return scippb.SymbolInformation_Interface
	case "trait":
		return scippb.SymbolInformation_Trait
	case "union":
		return scippb.SymbolInformation_Union
	case "field":
		return scippb.SymbolInformation_Field
	case "property":
		return scippb.SymbolInformation_Property
	case "constant":
		return scippb.SymbolInformation_Constant
	case "variable":
		return scippb.SymbolInformation_Variable
	case "module":
		return scippb.SymbolInformation_Module
	case "namespace":
		return scippb.SymbolInformation_Namespace
	case "package":
		return scippb.SymbolInformation_Package
	case "type":
		return scippb.SymbolInformation_Type
	case "type_alias":
		return scippb.SymbolInformation_TypeAlias
	default:
		return 0
	}
}

func scipSymbol(header SnapshotHeader, projectVersion string, record SymbolRecord) string {
	name := scipFirstNonEmpty(record.Name, record.QualifiedName, "symbol")
	return scipSymbolPrefix(header, projectVersion, record.FilePath) + scipDescriptor(name, record.Kind, shortDigest(record.ID))
}

func scipDescriptor(name, kind, short string) string {
	if methodLikeSCIPKind(kind) {
		return scipIdentifier(name) + "(s" + short + ")."
	}
	descriptorName := name
	if !strings.Contains(descriptorName, short) {
		descriptorName += "$" + short
	}
	suffix := "."
	switch strings.ToLower(kind) {
	case "class", "interface", "struct", "enum", "message", "service", "trait", "type", "type_alias", "union", "annotation":
		suffix = "#"
	case "module", "namespace", "package":
		suffix = "/"
	case "macro":
		suffix = "!"
	}
	return scipIdentifier(descriptorName) + suffix
}

func methodLikeSCIPKind(kind string) bool {
	switch strings.ToLower(kind) {
	case "constructor", "func", "function", "method", "rpc":
		return true
	default:
		return false
	}
}

func scipExternalSymbol(header SnapshotHeader, projectVersion string, record ExternalRecord) string {
	name := scipFirstNonEmpty(record.Value, record.ID, "external")
	return scipSymbolPackage(header, projectVersion) + "external/" + scipDescriptor(name, record.Kind, shortDigest(record.ID))
}

func scipSymbolPrefix(header SnapshotHeader, projectVersion, filePath string) string {
	prefix := scipSymbolPackage(header, projectVersion)
	if filePath != "" {
		prefix += scipIdentifier(filePath) + "/"
	}
	return prefix
}

func scipSymbolPackage(header SnapshotHeader, projectVersion string) string {
	packageName := scipFirstNonEmpty(header.RepoKey, "repository")
	// The version is the project's own, from its root manifest, and NOT the
	// commit. Using the commit made every symbol's identity change on every
	// commit: two indexes of the same repository one unrelated commit apart
	// shared no symbol at all, so nothing downstream could match a symbol
	// across commits. Commit and tree provenance are carried by Metadata, the
	// feed's own addressing, and the omission note's worktree_snapshot flag.
	version := scipFirstNonEmpty(projectVersion, ScipProjectVersionUnknown)
	return "entire-graph . " + scipPackageComponent(packageName) + " " + scipPackageComponent(version) + " "
}

func scipPackageComponent(value string) string {
	if value == "" {
		return "."
	}
	return strings.ReplaceAll(value, " ", "  ")
}

func scipIdentifier(value string) string {
	if value == "" {
		return "."
	}
	simple := true
	for _, r := range value {
		if !(r == '_' || r == '+' || r == '-' || r == '$' || r >= 'a' && r <= 'z' || r >= 'A' && r <= 'Z' || r >= '0' && r <= '9') {
			simple = false
			break
		}
	}
	if simple {
		return value
	}
	return "`" + strings.ReplaceAll(value, "`", "``") + "`"
}

func scipLanguage(language string) string {
	language = strings.TrimSpace(language)
	switch language {
	case "Bash", "Zsh":
		return "ShellScript"
	case "C++":
		return "CPP"
	case "C#":
		return "CSharp"
	case "CoffeeScript":
		return "Coffeescript"
	case "Common Lisp":
		return "CommonLisp"
	case "F#":
		return "FSharp"
	case "INI":
		return "Ini"
	case "Just":
		return "Justfile"
	case "Make":
		return "Makefile"
	case "MATLAB":
		return "Matlab"
	case "Objective-C":
		return "Objective_C"
	case "Objective-C++":
		return "Objective_CPP"
	case "Protocol Buffers":
		return "Protobuf"
	case "reStructuredText":
		return "ReST"
	case "Starlark":
		return "Skylark"
	case "Visual Basic .NET":
		return "VisualBasic"
	default:
		// Provider names that already match the SCIP enum need no translation.
		// Unknown languages remain truthful instead of acquiring an invented ID.
		return language
	}
}

func scipProjectRoot(root string) string {
	if root == "" {
		return ""
	}
	// Normalize before building the URI. url.URL takes Path verbatim, so a
	// Windows path went out malformed: "C:\\repo" became "file://C:%5Crepo",
	// with the drive read as an authority and the separators percent-escaped,
	// which no SCIP consumer can resolve back to a directory.
	path := strings.ReplaceAll(root, "\\", "/")
	// Extended-length and device prefixes ("\\\\?\\C:\\repo",
	// "\\\\.\\C:\\repo") normalize to "//?/C:/repo", which the UNC branch below
	// would otherwise read as a host of "?". Strip the prefix first and let the
	// drive-letter branch handle what is left.
	for _, prefix := range []string{"//?/UNC/", "//?/", "//./"} {
		if strings.HasPrefix(path, prefix) {
			rest := strings.TrimPrefix(path, prefix)
			if prefix == "//?/UNC/" {
				path = "//" + rest
			} else {
				path = rest
			}
			break
		}
	}
	if host, share, ok := scipUNCParts(path); ok {
		// A UNC path's server is the URI authority: \\server\share\dir is
		// file://server/share/dir.
		return (&url.URL{Scheme: "file", Host: host, Path: share}).String()
	}
	if scipHasDriveLetter(path) {
		// A drive letter is part of the path, not an authority, so it needs the
		// leading slash that makes the authority empty: file:///C:/repo.
		path = "/" + path
	}
	return (&url.URL{Scheme: "file", Path: path}).String()
}

// scipHasDriveLetter reports whether path begins with a Windows drive
// specifier such as "C:".
func scipHasDriveLetter(path string) bool {
	if len(path) < 2 || path[1] != ':' {
		return false
	}
	letter := path[0]
	return (letter >= 'a' && letter <= 'z') || (letter >= 'A' && letter <= 'Z')
}

// scipUNCParts splits a slash-normalized UNC path into its server and the
// remainder. It requires a non-empty server and share, so "//" alone is not a
// UNC path.
func scipUNCParts(path string) (string, string, bool) {
	if !strings.HasPrefix(path, "//") {
		return "", "", false
	}
	rest := strings.TrimPrefix(path, "//")
	host, remainder, found := strings.Cut(rest, "/")
	if host == "" || !found || remainder == "" {
		return "", "", false
	}
	return host, "/" + remainder, true
}

func scipSortedKeys[V any](values map[string]V) []string {
	keys := make([]string, 0, len(values))
	for key := range values {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	return keys
}

func scipFirstNonEmpty(values ...string) string {
	for _, value := range values {
		if value != "" {
			return value
		}
	}
	return ""
}

func shortDigest(value string) string {
	sum := sha256.Sum256([]byte(value))
	return hex.EncodeToString(sum[:])[:12]
}

var compactSnapshotUTF8BOM = []byte{0xef, 0xbb, 0xbf}

// compactSnapshotWideEncodings are the byte-order marks of the encodings a
// compact snapshot is never written in. The documented save-then-query flow
// goes through a shell redirect, and in Windows PowerShell 5.1 -- still the
// "Windows PowerShell" on a stock Windows 11 -- `>` and Out-File without
// -Encoding save UTF-16LE. The decoder met that file as
// `invalid character '\xff' looking for beginning of value`, a complaint
// about one byte that names neither the encoding nor a way out.
//
// The four-byte UTF-32 marks are listed first because the UTF-32LE mark
// BEGINS with the UTF-16LE mark, so the shorter one would otherwise claim it.
var compactSnapshotWideEncodings = []struct {
	bom  []byte
	name string
}{
	{[]byte{0xff, 0xfe, 0x00, 0x00}, "UTF-32LE"},
	{[]byte{0x00, 0x00, 0xfe, 0xff}, "UTF-32BE"},
	{[]byte{0xff, 0xfe}, "UTF-16LE"},
	{[]byte{0xfe, 0xff}, "UTF-16BE"},
}

// compactSnapshotWideEncoding names the non-UTF-8 encoding a leading
// byte-order mark declares, if any. It consumes nothing: a stream with no mark
// is left exactly as it was found, for the UTF-8 BOM skip and the decoder.
//
// A UTF-16 file saved without its mark is not detectable here and still fails
// as malformed JSON, which is the behaviour it already had.
func compactSnapshotWideEncoding(reader *bufio.Reader) (string, bool) {
	// Peek returns the bytes it does have together with io.EOF on a stream
	// shorter than the request, and a stream too short to hold a mark cannot
	// carry one, so the error is not a failure here.
	head, _ := reader.Peek(4)
	for _, candidate := range compactSnapshotWideEncodings {
		if bytes.HasPrefix(head, candidate.bom) {
			return candidate.name, true
		}
	}
	return "", false
}

// DecodeCompactSnapshot validates and decodes records incrementally. It retains
// only the string dictionary; callers that need materialization use the loader.
// DecodeCompactSnapshot streams a compact snapshot, calling emit for each
// record, and RETURNS the ADR 0001 tolerant-reader warnings rather than
// discarding them.
//
// The newer-minor signal used to be computed here and thrown away, so every
// caller that needed it had to re-derive it by calling
// CheckReadableSchemaVersion on the header a second time — which
// LoadCompactSnapshot did, and which a direct caller could simply forget, with
// nothing to remind it. Clause 3 of the ADR makes that warning mandatory for a
// reader, so a decoder that computes it and drops it is handing every caller
// the same bug to rediscover.
//
// The warnings are returned rather than emitted through the record stream on
// purpose: emit feeds SnapshotSemanticHasher and the preflight's public
// projection, both of which type-switch over the record kinds, so a warning
// pushed through that channel would change the canonical semantic hash and
// break the projection comparison. A warning is metadata ABOUT the stream, not
// a record in it.
func DecodeCompactSnapshot(in io.Reader, emit func(any) error) ([]ProviderWarning, error) {
	var warnings []ProviderWarning
	reader := bufio.NewReaderSize(in, 64*1024)
	// A UTF-16 or UTF-32 file is refused by name before anything tries to read
	// JSON out of it. It cannot be decoded here -- the whole artifact is in
	// that encoding, not just its first bytes -- and the generic refusal it
	// used to get named neither the encoding nor anything the caller could do.
	if encoding, ok := compactSnapshotWideEncoding(reader); ok {
		return warnings, fmt.Errorf("compact snapshot is %s, not the UTF-8 it must be: a redirect through Windows PowerShell 5.1 (`snapshot --format compact-ndjson > file`) saves UTF-16LE. Write the file with `entire graph snapshot --format compact-ndjson --output <file>`, which never meets a shell, or re-save this one as UTF-8", encoding)
	}
	// One leading UTF-8 byte-order mark is a save artifact, not content:
	// Windows PowerShell 5.1 writes one for Out-File/Set-Content -Encoding
	// utf8, so `snapshot > file` then `snapshot-query --input file` failed on
	// the first byte. Only the very first bytes are forgiven; a BOM anywhere
	// else still fails as malformed JSON.
	if head, err := reader.Peek(len(compactSnapshotUTF8BOM)); err == nil && bytes.Equal(head, compactSnapshotUTF8BOM) {
		if _, err := reader.Discard(len(compactSnapshotUTF8BOM)); err != nil {
			return warnings, fmt.Errorf("compact snapshot scan: %w", err)
		}
	}
	dictionary := []string{""}
	known := map[string]bool{"": true}
	dialects := map[string]string{} // by file ID
	seenHeader, seenSummary := false, false
	tolerateSchemaAdditions := false
	lineNumber := 0
	for {
		// The summary is the one record that grows with the corpus, so it is the
		// one record read straight off the stream rather than materialized as a
		// line first: decodeCompactSummaryLine never holds the raw bytes beside
		// the struct it builds, and never pays an append's doubling on the way.
		// The tag is the first thing on a line, so peeking it routes the record
		// before a byte is consumed — but the prefix comes from the artifact, so
		// take that route only where a summary is legal at all: after a validated
		// header, and before any summary.
		if seenHeader && !seenSummary {
			if compactSnapshotLineIsSummary(reader) {
				summary, err := decodeCompactSummaryLine(reader, compactSnapshotSummaryLineCeiling)
				if err != nil {
					return warnings, err
				}
				lineNumber++
				seenSummary = true
				if err := emit(summary); err != nil {
					return warnings, err
				}
				continue
			}
		}
		line, readErr := readCompactSnapshotLine(reader, compactSnapshotRecordLineBytes)
		if readErr != nil {
			if errors.Is(readErr, io.EOF) {
				break
			}
			return warnings, fmt.Errorf("compact snapshot scan: %w", readErr)
		}
		lineNumber++
		if len(line) == 0 {
			return warnings, fmt.Errorf("compact snapshot line %d is blank", lineNumber)
		}
		if seenSummary {
			return warnings, fmt.Errorf("compact snapshot has record after summary at line %d", lineNumber)
		}
		var fields []json.RawMessage
		if err := json.Unmarshal(line, &fields); err != nil {
			return warnings, fmt.Errorf("compact snapshot line %d: %w", lineNumber, err)
		}
		if len(fields) == 0 {
			return warnings, fmt.Errorf("compact snapshot line %d has no tag", lineNumber)
		}
		var tag string
		if err := json.Unmarshal(fields[0], &tag); err != nil {
			return warnings, fmt.Errorf("compact snapshot line %d tag: %w", lineNumber, err)
		}
		switch tag {
		case "h":
			if seenHeader || lineNumber != 1 || len(fields) != 3 {
				return warnings, fmt.Errorf("compact snapshot header must be first and have arity 3")
			}
			var version int
			if err := json.Unmarshal(fields[1], &version); err != nil {
				return warnings, fmt.Errorf("compact snapshot header version: %w", err)
			}
			if version != CompactSnapshotFormatVersion {
				return warnings, fmt.Errorf("unsupported compact snapshot version %d", version)
			}
			var header SnapshotHeader
			if err := json.Unmarshal(fields[2], &header); err != nil {
				return warnings, fmt.Errorf("compact snapshot header: %w", err)
			}
			// The envelope version above pins the ARRAY ENCODING; the header's
			// schema_version pins the RECORD SHAPE, and the two move
			// independently. ADR 0001 makes the major the compatibility
			// boundary, so an artifact from another major — or one that does not
			// declare a placeable version at all — is refused here rather than
			// decoded into this build's structs, where every field the other
			// major named differently would silently arrive as a zero value.
			newerMinor, err := CheckReadableSchemaVersion(header.SchemaVersion)
			if err != nil {
				return warnings, fmt.Errorf("compact snapshot header: %w", err)
			}
			if newerMinor {
				warnings = append(warnings, newerSchemaMinorWarning(header.SchemaVersion))
			}
			tolerateSchemaAdditions = newerMinor
			seenHeader = true
			if err := emit(header); err != nil {
				return warnings, err
			}
		case "d":
			if !seenHeader || seenSummary || len(fields) != 3 {
				return warnings, fmt.Errorf("compact snapshot dictionary has invalid placement or arity")
			}
			var base int
			var stringsToAdd []string
			if err := json.Unmarshal(fields[1], &base); err != nil {
				return warnings, fmt.Errorf("compact snapshot dictionary base: %w", err)
			}
			if err := json.Unmarshal(fields[2], &stringsToAdd); err != nil {
				return warnings, fmt.Errorf("compact snapshot dictionary values: %w", err)
			}
			if base != len(dictionary) {
				return warnings, fmt.Errorf("compact snapshot dictionary base %d does not equal %d", base, len(dictionary))
			}
			if len(stringsToAdd) == 0 {
				return warnings, errors.New("compact snapshot dictionary update is empty")
			}
			for _, value := range stringsToAdd {
				if value == "" {
					return warnings, errors.New("compact snapshot dictionary repeats empty string")
				}
				if known[value] {
					return warnings, fmt.Errorf("compact snapshot dictionary duplicates %q", value)
				}
				known[value] = true
				dictionary = append(dictionary, value)
				if id, dialect, ok := decodeCompactDialect(value); ok && id > 0 && id < len(dictionary) {
					dialects[dictionary[id]] = dialect
				}
			}
		case "f", "x", "s", "r":
			if !seenHeader {
				return warnings, errors.New("compact snapshot data requires header")
			}
			record, err := decodeCompactData(tag, fields, dictionary, tolerateSchemaAdditions)
			if err != nil {
				return warnings, fmt.Errorf("compact snapshot line %d: %w", lineNumber, err)
			}
			if file, ok := record.(FileRecord); ok {
				file.Dialect = dialects[file.ID]
				delete(dialects, file.ID)
				record = file
			}
			if err := emit(record); err != nil {
				return warnings, err
			}
		case "m":
			if !seenHeader || len(fields) != 2 {
				return warnings, fmt.Errorf("compact snapshot summary has invalid placement or arity")
			}
			var summary SnapshotSummary
			if err := json.Unmarshal(fields[1], &summary); err != nil {
				return warnings, fmt.Errorf("compact snapshot summary: %w", err)
			}
			seenSummary = true
			if err := emit(summary); err != nil {
				return warnings, err
			}
		default:
			if seenHeader && tolerateSchemaAdditions && tag != "" {
				// ADR 0001 permits a newer minor to add optional record kinds.
				// Their compact tags are not meaningful to this build, so skip
				// the whole row while retaining the mandatory newer-minor warning.
				continue
			}
			return warnings, fmt.Errorf("unknown compact snapshot tag %q", tag)
		}
	}
	if !seenHeader {
		return warnings, errors.New("compact snapshot is missing header")
	}
	if !seenSummary {
		return warnings, errors.New("compact snapshot is missing summary")
	}
	return warnings, nil
}

// compactSnapshotRecordLineBytes bounds every compact line;
// compactSnapshotSummaryLineCeiling is the larger allowance the summary gets,
// and compactSnapshotSummaryLinePrefix is how the summary is recognised before
// its line is read.
//
// The summary is the ONE line whose length is not a property of the format. The
// encoder writes it as a single JSON value carrying an entry per partial
// failure, so it grows with the corpus while every other line — a header, a
// dictionary update, a file, an external, a symbol, a relation — is one record
// and does not. A 16 MiB cap on the summary left about 80 bytes per entry at the
// default listing cap, below the encoder's own floor, which is why
// snapshot-query failed with "bufio.Scanner: token too long" on snapshots this
// build had just written.
//
// The ceiling is enforced on BOTH sides — writeSummaryLine refuses to emit past
// it — so it is an invariant of the artifact rather than a decoder policy. A
// decoder-side bound derived from configuration cannot be: the process that
// reads a snapshot need not share the listing cap of the process that wrote it,
// so the same artifact would be readable on one machine and not another.
//
// Measured: 90,000 partial failures encode to 24.4 MB, about 270 bytes an entry,
// so the ceiling holds roughly two million of them — an order of magnitude past
// what a repository at the default listing cap can produce even if every file
// fails. Past that the encoder fails loudly, which is a caller's error to act on
// rather than a file that writes successfully and cannot be read back.
//
// The allowance is reachable only after a validated header, at a position where
// a summary is legal, once per decode: the prefix that selects it comes from the
// artifact, so it must not be the only thing in front of the larger buffer.
const (
	compactSnapshotRecordLineBytes    = 16 * 1024 * 1024
	compactSnapshotSummaryLineCeiling = 128 * 1024 * 1024
	// compactSnapshotTagPeekBytes is how far compactSnapshotLineIsSummary looks
	// for the record tag. The encoder writes it at offset one; the window is
	// generous enough for any whitespace a reformatter might insert ahead of it.
	compactSnapshotTagPeekBytes = 4096
)

// compactSnapshotLineIsSummary reports whether the next line's record tag is the
// summary's, WITHOUT consuming anything.
//
// It reads the tag rather than matching a byte prefix. The encoder emits no
// whitespace, but the format is JSON and `[ "m" , {…}]` is the same record; a
// prefix match sent such a line down the ordinary path and refused a valid
// summary over the record cap.
func compactSnapshotLineIsSummary(reader *bufio.Reader) bool {
	head, _ := reader.Peek(compactSnapshotTagPeekBytes)
	index := 0
	skipBlanks := func() {
		for index < len(head) && (head[index] == ' ' || head[index] == '\t') {
			index++
		}
	}
	skipBlanks()
	if index >= len(head) || head[index] != '[' {
		return false
	}
	index++
	skipBlanks()
	if index+2 >= len(head) || head[index] != '"' || head[index+1] != 'm' || head[index+2] != '"' {
		return false
	}
	index += 3
	skipBlanks()
	return index < len(head) && head[index] == ','
}

// decodeCompactSummaryLine decodes the summary record directly from the stream.
//
// It is the answer to the one line whose length is not a property of the format:
// materializing it first meant holding the raw bytes AND the struct they build,
// with an append's doubling on top. Decoding through encoding/json's streaming
// decoder holds only what it is parsing, and limit — enforced by an
// io.LimitedReader, so nothing past it is ever read — bounds even that.
//
// The summary closes the artifact, so anything after it is a record after the
// summary, which compactSnapshotTrailingIsEmpty reports without buffering it.
func decodeCompactSummaryLine(reader *bufio.Reader, limit int) (SnapshotSummary, error) {
	var summary SnapshotSummary
	decoder := json.NewDecoder(io.LimitReader(reader, int64(limit)))
	token, err := decoder.Token()
	if err != nil {
		return summary, compactSummaryStreamError(err, limit)
	}
	if delimiter, ok := token.(json.Delim); !ok || delimiter != '[' {
		return summary, errors.New("compact snapshot summary has invalid placement or arity")
	}
	var tag string
	if err := decoder.Decode(&tag); err != nil {
		return summary, compactSummaryStreamError(err, limit)
	}
	if tag != "m" {
		return summary, fmt.Errorf("compact snapshot summary tag %q", tag)
	}
	if err := decoder.Decode(&summary); err != nil {
		return summary, compactSummaryStreamError(err, limit)
	}
	token, err = decoder.Token()
	if err != nil {
		return summary, compactSummaryStreamError(err, limit)
	}
	if delimiter, ok := token.(json.Delim); !ok || delimiter != ']' {
		return summary, errors.New("compact snapshot summary has invalid placement or arity")
	}
	if err := compactSnapshotTrailingIsEmpty(io.MultiReader(decoder.Buffered(), reader)); err != nil {
		return summary, err
	}
	return summary, nil
}

// compactSummaryStreamError names the two ways the stream can end early: a
// truncated artifact, and one whose summary is past the limit, which the
// LimitedReader presents the same way.
func compactSummaryStreamError(err error, limit int) error {
	if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
		return fmt.Errorf("compact snapshot summary is truncated or exceeds %d bytes: %w", limit, err)
	}
	return fmt.Errorf("compact snapshot summary: %w", err)
}

// compactSnapshotTrailingIsEmpty reports whether only whitespace follows, in
// fixed-size reads, so a large trailing blob costs no memory to reject.
func compactSnapshotTrailingIsEmpty(reader io.Reader) error {
	buffer := make([]byte, 32*1024)
	for {
		read, err := reader.Read(buffer)
		for _, character := range buffer[:read] {
			switch character {
			case ' ', '\t', '\n', '\r':
			default:
				return errors.New("compact snapshot has record after summary")
			}
		}
		if err != nil {
			if errors.Is(err, io.EOF) {
				return nil
			}
			return err
		}
	}
}

// readCompactSnapshotLine returns the next line of a compact snapshot with its
// line ending removed, and io.EOF once the reader is exhausted. A line longer
// than limit is refused rather than accumulated; a non-positive limit accepts
// any length.
func readCompactSnapshotLine(reader *bufio.Reader, limit int) ([]byte, error) {
	var line []byte
	for {
		chunk, err := reader.ReadSlice('\n')
		if limit > 0 && len(line)+len(chunk) > limit {
			return nil, fmt.Errorf("compact snapshot line exceeds %d bytes", limit)
		}
		line = append(line, chunk...)
		switch {
		case err == nil:
			return trimCompactSnapshotLineEnding(line), nil
		case errors.Is(err, bufio.ErrBufferFull):
			continue
		case errors.Is(err, io.EOF):
			// A final line with no trailing newline is still a record; only an
			// exhausted reader with nothing buffered ends the stream.
			if len(line) == 0 {
				return nil, io.EOF
			}
			return trimCompactSnapshotLineEnding(line), nil
		default:
			return nil, err
		}
	}
}

func trimCompactSnapshotLineEnding(line []byte) []byte {
	return bytes.TrimSuffix(bytes.TrimSuffix(line, []byte("\n")), []byte("\r"))
}

func decodeCompactData(tag string, fields []json.RawMessage, dictionary []string, tolerateTrailingFields bool) (any, error) {
	stringAt := func(position int) (string, error) {
		var index int
		if err := json.Unmarshal(fields[position], &index); err != nil {
			return "", err
		}
		if index < 0 || index >= len(dictionary) {
			return "", fmt.Errorf("dictionary index %d is out of range", index)
		}
		return dictionary[index], nil
	}
	integerAt := func(position int) (int, error) { var value int; return value, json.Unmarshal(fields[position], &value) }
	switch tag {
	case "f":
		if len(fields) < 6 || (!tolerateTrailingFields && len(fields) != 6) {
			return nil, fmt.Errorf("file record arity %d, want 6", len(fields))
		}
		id, e1 := stringAt(1)
		path, e2 := stringAt(2)
		blob, e3 := stringAt(3)
		language, e4 := stringAt(4)
		size, e5 := integerAt(5)
		if err := firstCompactError(e1, e2, e3, e4, e5); err != nil {
			return nil, err
		}
		return FileRecord{RecordType: "file", ID: id, Path: path, Blob: blob, Language: language, Bytes: size}, nil
	case "x":
		if len(fields) < 12 || (!tolerateTrailingFields && len(fields) != 12) {
			return nil, fmt.Errorf("external record arity %d, want 12", len(fields))
		}
		values := make([]string, 8)
		for i, position := range []int{1, 2, 3, 4, 7, 8, 10, 11} {
			var err error
			values[i], err = stringAt(position)
			if err != nil {
				return nil, err
			}
		}
		start, e1 := integerAt(5)
		end, e2 := integerAt(6)
		var external bool
		e3 := json.Unmarshal(fields[9], &external)
		if err := firstCompactError(e1, e2, e3); err != nil {
			return nil, err
		}
		return ExternalRecord{RecordType: "external", ID: values[0], Kind: values[1], Value: values[2], FilePath: values[3], StartLine: start, EndLine: end, Signature: values[4], Language: values[5], External: external, SourceSymbol: values[6], SourceDetails: values[7]}, nil
	case "s":
		if len(fields) < 14 || (!tolerateTrailingFields && len(fields) > 15) {
			return nil, fmt.Errorf("symbol record arity %d, want 14 or 15", len(fields))
		}
		values := make([]string, 10)
		for i, position := range []int{1, 2, 3, 4, 5, 6, 9, 10, 11, 12} {
			var err error
			values[i], err = stringAt(position)
			if err != nil {
				return nil, err
			}
		}
		start, e1 := integerAt(7)
		end, e2 := integerAt(8)
		if err := firstCompactError(e1, e2); err != nil {
			return nil, err
		}
		var aliasIndexes []int
		if err := json.Unmarshal(fields[13], &aliasIndexes); err != nil {
			return nil, err
		}
		aliases := make([]string, len(aliasIndexes))
		for i, index := range aliasIndexes {
			if index < 0 || index >= len(dictionary) {
				return nil, fmt.Errorf("dictionary index %d is out of range", index)
			}
			aliases[i] = dictionary[index]
		}
		// Only recovered declarations carry the optional trailing flag.
		recovered := len(fields) > 14 && string(fields[14]) == "true"
		if len(fields) > 14 && !recovered && !tolerateTrailingFields {
			return nil, fmt.Errorf("invalid compact symbol recovery flag")
		}
		return SymbolRecord{RecordType: "symbol", ID: values[0], StableIDVersion: values[1], Kind: values[2], Name: values[3], QualifiedName: values[4], FilePath: values[5], StartLine: start, EndLine: end, Signature: values[6], BodyHash: values[7], Language: values[8], ContainerID: values[9], Aliases: aliases, Recovered: recovered}, nil
	case "r":
		if len(fields) < 11 || (!tolerateTrailingFields && len(fields) != 11 && len(fields) != 12) {
			return nil, fmt.Errorf("relation record arity %d, want 11 or 12", len(fields))
		}
		values := make([]string, 7)
		for i, position := range []int{1, 2, 3, 5, 6, 7, 8} {
			var err error
			values[i], err = stringAt(position)
			if err != nil {
				return nil, err
			}
		}
		var confidence float64
		if err := json.Unmarshal(fields[4], &confidence); err != nil {
			return nil, err
		}
		var rawEvidence [][]json.RawMessage
		if err := json.Unmarshal(fields[9], &rawEvidence); err != nil {
			return nil, err
		}
		evidence := make([]Evidence, len(rawEvidence))
		for i, raw := range rawEvidence {
			if len(raw) < 5 || (!tolerateTrailingFields && len(raw) != 5) {
				return nil, fmt.Errorf("evidence arity %d, want 5", len(raw))
			}
			var err error
			evidence[i].Kind, err = compactRawString(raw[0], dictionary)
			if err != nil {
				return nil, err
			}
			evidence[i].FilePath, err = compactRawString(raw[1], dictionary)
			if err != nil {
				return nil, err
			}
			if err := json.Unmarshal(raw[2], &evidence[i].StartLine); err != nil {
				return nil, err
			}
			if err := json.Unmarshal(raw[3], &evidence[i].EndLine); err != nil {
				return nil, err
			}
			evidence[i].Detail, err = compactRawString(raw[4], dictionary)
			if err != nil {
				return nil, err
			}
		}
		var warningIndexes []int
		if err := json.Unmarshal(fields[10], &warningIndexes); err != nil {
			return nil, err
		}
		var warnings []string
		if warningIndexes != nil {
			warnings = make([]string, len(warningIndexes))
			for i, index := range warningIndexes {
				if index < 0 || index >= len(dictionary) {
					return nil, fmt.Errorf("dictionary index %d is out of range", index)
				}
				warnings[i] = dictionary[index]
			}
		}
		evidenceDropped := 0
		if len(fields) >= 12 {
			if err := json.Unmarshal(fields[11], &evidenceDropped); err != nil {
				return nil, err
			}
			if evidenceDropped < 0 {
				return nil, fmt.Errorf("evidence_dropped %d must be non-negative", evidenceDropped)
			}
		}
		return RelationRecord{RecordType: "relation", FromID: values[0], ToID: values[1], Type: values[2], Confidence: confidence, Reason: values[3], RelationScope: values[4], Resolution: values[5], TargetKind: values[6], Evidence: evidence, WarningCodes: warnings, EvidenceDropped: evidenceDropped}, nil
	}
	return nil, fmt.Errorf("unknown compact data tag %q", tag)
}

func compactRawString(raw json.RawMessage, dictionary []string) (string, error) {
	var index int
	if err := json.Unmarshal(raw, &index); err != nil {
		return "", err
	}
	if index < 0 || index >= len(dictionary) {
		return "", fmt.Errorf("dictionary index %d is out of range", index)
	}
	return dictionary[index], nil
}
func firstCompactError(errs ...error) error {
	for _, err := range errs {
		if err != nil {
			return err
		}
	}
	return nil
}

// SnapshotSemanticHasher hashes the canonical public NDJSON projection rather
// than the compact representation. A different dictionary layout therefore can
// never change the semantic identity of an otherwise identical snapshot.
type SnapshotSemanticHasher struct {
	digest stdhash.Hash
	buffer bytes.Buffer
}

func NewSnapshotSemanticHasher() *SnapshotSemanticHasher {
	return &SnapshotSemanticHasher{digest: sha256.New()}
}
func (hasher *SnapshotSemanticHasher) Add(record any) error {
	public, err := publicSnapshotRecord(record)
	if err != nil {
		return err
	}
	hasher.buffer.Reset()
	encoder := json.NewEncoder(&hasher.buffer)
	encoder.SetEscapeHTML(false)
	if err := encoder.Encode(public); err != nil {
		return err
	}
	_, err = hasher.digest.Write(hasher.buffer.Bytes())
	if err != nil {
		return err
	}
	return nil
}
func (hasher *SnapshotSemanticHasher) SumHex() string {
	return hex.EncodeToString(hasher.digest.Sum(nil))
}

func publicSnapshotRecord(record any) (any, error) {
	switch record.(type) {
	case SnapshotHeader, FileRecord, ExternalRecord, SymbolRecord, RelationRecord, SnapshotSummary:
		return record, nil
	default:
		return nil, fmt.Errorf("unsupported snapshot public record %T", record)
	}
}

func publicSnapshotRecordJSON(record any) ([]byte, error) {
	public, err := publicSnapshotRecord(record)
	if err != nil {
		return nil, err
	}
	return compactJSONLine(public)
}
