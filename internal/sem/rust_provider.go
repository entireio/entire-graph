package sem

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"sync/atomic"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/membudget"
)

// One companion per snapshot. Only the host opens the repository and pins
// revisions. The request is a JSON header, file headers followed by exactly
// size raw bytes each, then null. Responses are ordered by input file.
// No source bytes survive in the Go queue, and edges are consumed one at a
// time. A failed sink or cancellation must reap the child even mid-frame.
type rustProvider struct {
	header           []int
	extraction       *indexExtraction
	cmd              *membudget.Command
	decoder          interface{ Decode(any) error }
	output           io.Reader
	pending          []providerFileResult
	count            int
	reused           int
	full             bool
	captureFacts     bool
	flowBufferBudget int
	scip             *scipSiteSink
}

type rustSource struct {
	ResolutionSize  int             `json:"resolution_size,omitempty"`
	Facts           json.RawMessage `json:"facts,omitempty"`
	Path            string          `json:"path"`
	ID              string          `json:"id"`
	Language        string          `json:"language"`
	ImportExtension string          `json:"import_extension,omitempty"`
	Size            int             `json:"size"`
	Skip            bool            `json:"skip"`
	Cached          *int            `json:"cached,omitempty"`
	// Decided marks a .m file whose language the repository or folder
	// decided: the companion applies no content rule to it.
	Decided bool `json:"decided,omitempty"`
	// SQL is set for a SQL file of a request that holds part of a tree.
	SQL *rustSQLSurroundings `json:"sql,omitempty"`
}

func (p *rustProvider) close() {
	if p.cmd.Raw.ProcessState == nil {
		_ = p.cmd.Raw.Process.Kill()
		_ = p.cmd.Wait()
	}
}

func startRustProvider(ctx context.Context, engine string, sc sourceContext, spec profileSpec, maxBytes, workers int, scip *scipSiteSink) (*rustProvider, error) {
	cmd := rustCommand(ctx, engine, rustProviderMode)
	in, err := cmd.Raw.StdinPipe()
	if err != nil {
		cmd.Stop()
		return nil, err
	}
	out, err := cmd.Raw.StdoutPipe()
	if err != nil {
		in.Close()
		cmd.Stop()
		return nil, err
	}
	commandlimit.CloseOnCancel(cmd.Raw, in, out)
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	p := &rustProvider{extraction: sc.extraction, cmd: cmd, full: spec.name == ProfileFull, decoder: json.NewDecoder(out), flowBufferBudget: spec.flowBufferBudget}
	if p.full {
		p.scip = scip
		if scip != nil {
			// SCIP needs fresh source positions, which cached relations omit.
			p.extraction = nil
		}
	}
	// Compact rows use the existing index reader even for a fresh routed
	// snapshot. SCIP interleaves reference frames and stays on JSON.
	if p.scip == nil && (p.full && p.extraction != nil || nextRequested()) {
		p.output = out
	}
	if err := p.sendRequest(ctx, in, sc, spec, maxBytes, workers); err != nil {
		p.close()
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, fmt.Errorf("Rust provider input: %w", err)
	}
	return p, nil
}

func (p *rustProvider) sendRequest(ctx context.Context, in io.WriteCloser, sc sourceContext, spec profileSpec, maxBytes, workers int) error {
	cmd := p.cmd
	var drained chan error
	if p.extraction != nil && p.extraction.partial != nil {
		drained = make(chan error, 1)
		go func() {
			err := p.checkpoints(ctx)
			if err != nil {
				_ = cmd.Raw.Process.Kill()
			}
			drained <- err
		}()
	}
	err := p.send(ctx, bufio.NewWriterSize(in, 128<<10), sc, spec, maxBytes, workers)
	closeErr := in.Close()
	if drained != nil {
		// A failed checkpoint read can close stdin while send is writing.
		// Prefer that failure to a secondary pipe error. For other send
		// failures keep the original error and interrupt the reader.
		if providerPipeBroken(err) || errors.Is(err, os.ErrClosed) {
			timer := time.AfterFunc(time.Second, func() { _ = cmd.Raw.Process.Kill() })
			readErr := <-drained
			if timer.Stop() && readErr != nil {
				err = readErr
			}
		} else {
			if err != nil {
				_ = cmd.Raw.Process.Kill()
			}
			if readErr := <-drained; err == nil {
				err = readErr
			}
		}
	}
	if err == nil {
		err = closeErr
	}
	if drained == nil && providerPipeBroken(err) {
		return p.exchangeError(ctx, err)
	}
	return err
}

// Bound speculative masking separately from the ordered file window. A
// worker that cannot reserve space leaves the file to the original serial
// path. Waiting here could deadlock behind a later, already prepared file.
type maskWindow struct {
	limit int64
	used  atomic.Int64
}

// Allow for legacy decoding and a second, masked copy. Transient parser
// scratch is separately limited by the number of provider workers.
func maskReservation(raw string) int64 { return int64(len(raw))*6 + 256 }

func (m *maskWindow) prepare(w *searchTextWriter, r *providerFileResult) {
	if m.limit == 0 || w == nil || r.searchContent == nil {
		return
	}
	raw := *r.searchContent
	if len(raw) > defaultMaxParseBytes {
		return
	}
	size := maskReservation(raw)
	if m.used.Add(size) > m.limit {
		m.used.Add(-size)
		return
	}
	r.prepared = w.prepare(r.path, raw)
	if r.prepared == nil {
		m.used.Add(-size)
	}
}

func (m *maskWindow) release(r *providerFileResult) {
	if r.prepared != nil {
		m.used.Add(-maskReservation(*r.searchContent))
		r.prepared = nil
	}
	r.searchContent = nil
}

func (p *rustProvider) send(ctx context.Context, w *bufio.Writer, sc sourceContext, spec profileSpec, maxBytes, workers int) error {
	enc := json.NewEncoder(w)
	header := map[string]any{
		"version": rustProviderProtocol, "key": rustWirePath(sc.key), "profile": spec.name, "workers": workers,
		"scope_timeout_us": max(1, jsScanParseTimeout.Microseconds()), "scope_timeout_label": jsScanParseTimeout.String(),
	}
	if p.extraction != nil && p.extraction.spoolLimit > 0 {
		header["capture_limit"] = p.extraction.spoolLimit
	}
	if p.extraction != nil && p.extraction.partial != nil {
		header["checkpoint_files"] = true
	}
	if p.scip != nil {
		header["scip_sites"] = true
	}
	// Committed symlinks to listed files, so imports through a link resolve to
	// the file it names. Omitted when there are none.
	if len(sc.aliases) > 0 {
		aliases := make(map[string]string, len(sc.aliases))
		for link, target := range sc.aliases {
			aliases[rustWirePath(link)] = rustWirePath(target)
		}
		header["aliases"] = aliases
	}
	// Both relation profiles cache parsed import sites, even for a file
	// without declarations. Only full indexes carry resolution fragments.
	p.captureFacts = p.extraction != nil && spec.name != ProfileSyntaxOnly
	if p.captureFacts {
		header["capture_facts"] = true
	}
	if p.extraction != nil && p.full {
		header["capture_resolution"] = true
	}
	if p.output != nil {
		header["compact_relations"] = true
	}
	if err := enc.Encode(header); err != nil {
		return err
	}
	aliases := configuredAliases(RustEngineEnabled)
	// runIndexedPipeline joins all workers on every exit. No reader of the
	// previous directory can outlive this send.
	if sc.searchText != nil {
		defer sc.searchText.reuse.close()
	}
	var masks maskWindow
	if workers > 1 && sc.searchText != nil && p.extraction != nil && p.extraction.routedProfile != "" {
		masks.limit = 8 << 20
		if growth := membudget.Growth(); growth > 0 {
			masks.limit = min(masks.limit, growth/32)
		}
	}
	err := runProviderFilePipeline(ctx, ctx.Err, sc.paths, workers,
		func(c context.Context, index int, path string) providerFileResult {
			r := readProviderFile(c, sc, spec, maxBytes, index, path, true)
			if c.Err() == nil {
				masks.prepare(sc.searchText, &r)
			}
			return r
		},
		func(r providerFileResult) error {
			src := rustSource{Path: rustWirePath(r.path), Size: len(r.source), Skip: !r.parsed}
			if r.file != nil {
				r.language, src.Decided = mSourceLanguage(r, sc.mVerdicts)
				src.ID, src.Language = rustWirePath(r.file.ID), r.language
				src.SQL = sc.sql.focused(r.path, r.language)
				src.ImportExtension = aliases.importAlias(r.path)
				p.count++
			}
			var frames declarationFrames
			if p.extraction != nil {
				frames, r.reused = p.extraction.lookup(r)
				if j := p.extraction.partial; j != nil && r.parsed && !r.reused && r.file != nil {
					j.keys.Store(src.Path, p.extraction.keys[r.path])
				}
			}
			if r.reused {
				count := len(r.symbols)
				if p.extraction != nil {
					count = bytes.Count(frames.Rows, []byte{'\n'})
					src.Language = frames.Language
					src.Facts = frames.Facts
					if p.full {
						src.ResolutionSize = len(frames.Resolution)
					}
				}
				src.Cached = &count
				p.reused++
			}
			if r.file != nil || src.Size > 0 {
				if err := enc.Encode(src); err != nil {
					return err
				}
				if _, err := w.WriteString(r.source); err != nil {
					return err
				}
			}
			if r.reused && p.extraction != nil {
				if _, err := w.Write(frames.Rows); err != nil {
					return err
				}
				if src.ResolutionSize > 0 {
					if _, err := w.Write(frames.Resolution); err != nil {
						return err
					}
					if err := w.WriteByte('\n'); err != nil {
						return err
					}
				}
			} else if r.reused {
				for _, s := range r.symbols {
					m := rustSymbol{
						Symbol: s, Local: s.Local, Bodyless: s.bodyless, Linkage: s.cLinkage, Test: s.testMarker,
						Start: s.sourceStartByte, End: s.sourceEndByte,
						JSBlock:       [2]uint32{s.jsBlock.start, s.jsBlock.end},
						JSObjectOwner: s.jsObjectOwner,
						Line:          s.nameLine, Declaration: s.declarationLine,
						Owners: s.cPlusPlusOwners, Definition: s.cPlusPlusDefinitionName,
					}
					if s.parameterNamesKnown {
						m.Params = append([]string{}, s.parameterNames...)
					}
					if s.signatureTypesKnown {
						m.Types = &[2]string{s.paramTypeText, s.returnTypeText}
					}
					mapRustSymbolPaths(&m.Symbol, rustWirePath)
					if err := enc.Encode(m); err != nil {
						return err
					}
				}
				r.symbols = nil
			}
			if sc.searchText != nil {
				sc.searchText.add(sc, r)
				masks.release(&r)
			}
			r.source = ""
			if r.file != nil || len(r.failures) > 0 {
				p.pending = append(p.pending, r)
			}
			return nil
		})
	if err != nil {
		return err
	}
	if p.extraction != nil && p.extraction.routedProfile == ProfileFull {
		// All lookups are complete. The next map owns the reused frames.
		// Drop obsolete declarations before the companion starts linking.
		p.extraction.previous = nil
	}
	if spec.name != ProfileSyntaxOnly {
		err := p.manifests(ctx, sc, func(path, source string) error {
			if err := enc.Encode(rustSource{Path: rustWirePath(path), Size: len(source)}); err != nil {
				return err
			}
			_, err := w.WriteString(source)
			return err
		})
		if err != nil {
			return err
		}
	}
	if err := enc.Encode(nil); err != nil {
		return err
	}
	return w.Flush()
}

// The private fields below are consumed by search, SCIP and SQLite caches.
// They must never become part of the public SymbolRecord serialization.
type rustSymbol struct {
	Vue                           json.RawMessage `json:"Vue,omitempty"`
	Symbol                        SymbolRecord
	Local, Bodyless, Linkage      bool
	Test                          bool `json:",omitempty"`
	Start, End, Line, Declaration int
	JSBlock                       [2]uint32 `json:"js_block"`
	JSObjectOwner                 uint32    `json:"js_object_owner,omitempty"`
	Params, Owners                []string
	Types                         *[2]string
	Definition                    string
}

func (m rustSymbol) record() SymbolRecord {
	s := m.Symbol
	s.declarationLine = m.Declaration
	s.Local, s.bodyless, s.cLinkage, s.testMarker = m.Local, m.Bodyless, m.Linkage, m.Test
	s.sourceStartByte, s.sourceEndByte, s.nameLine = m.Start, m.End, m.Line
	s.jsBlock = jsBlockScope{m.JSBlock[0], m.JSBlock[1]}
	s.jsObjectOwner = m.JSObjectOwner
	s.cPlusPlusOwners, s.cPlusPlusDefinitionName = m.Owners, m.Definition
	// Cache restoration and Go's parser both canonicalize empty slices to
	// nil. Preserve the independent flag for a known empty parameter list.
	if len(m.Owners) == 0 {
		s.cPlusPlusOwners = nil
	}
	s.parameterNamesKnown = m.Params != nil
	if len(m.Params) > 0 {
		s.parameterNames = m.Params
	}
	if m.Types != nil {
		s.paramTypeText, s.returnTypeText, s.signatureTypesKnown = m.Types[0], m.Types[1], true
	}
	return s
}

// On a broken exchange, collect the exit status before close can discard it.
// A companion that closed its pipe but kept running must not hang the host
// or have our own cleanup signal reported as the cause of the failure.
func (p *rustProvider) exchangeError(ctx context.Context, cause error) error {
	if p.cmd == nil {
		return cause
	}
	timer := time.AfterFunc(time.Second, func() { _ = p.cmd.Raw.Process.Kill() })
	err := p.cmd.Wait()
	if timer.Stop() && err != nil {
		cause = err
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	return cause
}

func (p *rustProvider) decode(ctx context.Context, v any) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := p.decoder.Decode(v); err != nil {
		if errors.Is(err, io.EOF) || errors.Is(err, io.ErrUnexpectedEOF) {
			err = p.exchangeError(ctx, err)
		}
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("Rust provider response: %w", err)
	}
	return nil
}

// The companion classifies ambiguous sources it parses and also inspects
// skipped Pascal includes (only a prefix is available for oversized files).
func (r *providerFileResult) mayBeUnclassified() bool {
	return pascalInclude(r.path, r.language) || (r.parsed && rustMayDeclineSource(r.path, r.language))
}

func (p *rustProvider) files(ctx context.Context, reduce func(providerFileResult) error) error {
	header := p.header
	if header == nil {
		if err := p.decode(ctx, &header); err != nil {
			return err
		}
	}
	// A companion must explicitly confirm reuse. Older binaries can still
	// serve a fresh request after the host discards the overlay.
	if p.scip != nil {
		// Older companions ignore unknown request fields. Never interpret
		// their whole-declaration evidence as measured references.
		if len(header) != 4 || header[0] != 2 || header[1] != p.count || header[2] != p.reused || header[3] != 1 {
			return fmt.Errorf("Rust companion did not acknowledge SCIP reference positions (header %v)", header)
		}
		p.scip.begin()
	} else if (p.reused == 0 && len(header) != 2) || (p.reused > 0 && (len(header) != 3 || header[2] != p.reused)) || header[0] != 2 || header[1] != p.count {
		return fmt.Errorf("invalid Rust provider header %v", header)
	}
	for _, r := range p.pending {
		if err := ctx.Err(); err != nil {
			return err
		}
		if r.file != nil {
			var f struct {
				ID, Language string
				VueMetadata  bool `json:"vue_metadata"`
				Skipped      bool
				Unclassified bool
				Dialect      string
				Reread       bool
				Count        *int
			}
			if err := p.decode(ctx, &f); err != nil {
				return err
			}
			if f.Unclassified {
				if rustHostPath(f.ID) != r.file.ID || !r.mayBeUnclassified() || r.reused || f.Language != "" || f.Count == nil || *f.Count != 0 {
					return fmt.Errorf("unexpected unclassified Rust source %q", r.path)
				}
				// Flow ordinals cover only the files retained for resolution.
				p.count--
				continue
			}
			if f.Skipped {
				r.parsed = false
			}
			if rustHostPath(f.ID) != r.file.ID || f.Language == "" || f.Count == nil || *f.Count < 0 || (!r.parsed && *f.Count != 0) {
				return fmt.Errorf("unexpected Rust provider file for %q", r.path)
			}
			r.file.Language, r.language = f.Language, f.Language
			r.file.Dialect = f.Dialect
			if f.Reread && r.reused {
				// What surrounds the file changed how it is read.
				r.reused = false
				if p.extraction != nil {
					p.extraction.reread(r.path)
				}
			}
			var rows bytes.Buffer
			encoder := json.NewEncoder(&rows)
			cacheable := p.extraction != nil && r.parsed && !r.reused
			if cacheable && !f.VueMetadata && (f.Language == "Vue" || f.Language == "JavaScript" || f.Language == "TypeScript") {
				p.extraction.exclude(r.path, "companion lacks Vue metadata")
				cacheable = false
			}
			for i := 0; i < *f.Count; i++ {
				var m rustSymbol
				if err := p.decode(ctx, &m); err != nil {
					return err
				}
				// Registration aliases depend on other files.
				if cacheable {
					if len(m.Symbol.Aliases) > 0 {
						p.extraction.exclude(r.path, "aliases depend on other files")
						cacheable = false
					} else if encoder.Encode(m) != nil {
						p.extraction.exclude(r.path, "metadata encoding failed")
						cacheable = false
					}
				}
				mapRustSymbolPaths(&m.Symbol, rustHostPath)
				if m.Symbol.RecordType != "symbol" || m.Symbol.ID == "" || m.Symbol.FilePath != r.path {
					return fmt.Errorf("unexpected Rust provider symbol for %q", r.path)
				}
				r.symbols = append(r.symbols, m.record())
			}
			if cacheable {
				p.extraction.capture(r, &rows)
			}
		}
		if err := reduce(r); err != nil {
			return err
		}
	}
	p.pending = nil
	if p.output != nil {
		// Switch at the end of the declaration stream. The JSON decoder
		// may have read into the next frame, including the final newline.
		src := io.MultiReader(p.decoder.(*json.Decoder).Buffered(), p.output)
		reader := bufio.NewReaderSize(src, 128<<10)
		b, err := reader.ReadByte()
		if err != nil {
			return fmt.Errorf("missing Rust frame delimiter: %w", p.exchangeError(ctx, err))
		}
		if b != '\n' {
			return errors.New("missing Rust frame delimiter")
		}
		p.decoder = &indexDecoder{reader}
	}
	return nil
}

// The host receives cached grammar warnings in source order. Merge those
// into the companion's file warnings without sorting the companion stream.
// Snapshot warnings stay after the file diagnostics, including the history
// warning that the host adds later when finalizing the summary.
func mergeRustWarnings(cached, companion []ProviderWarning) []ProviderWarning {
	if len(cached) == 0 {
		return companion
	}
	merged := make([]ProviderWarning, 0, len(cached)+len(companion))
	for _, w := range companion {
		for len(cached) > 0 && (w.FilePath == "" || cached[0].FilePath < w.FilePath) {
			merged = append(merged, cached[0])
			cached = cached[1:]
		}
		merged = append(merged, w)
	}
	return append(merged, cached...)
}

// TSConfigParseCode is the partial failure the Rust engine reports for a
// tsconfig or jsconfig that a source depends on but that is not valid JSON
// with comments. Its aliases are lost for every source the config governs.
const TSConfigParseCode = "E_TSCONFIG_PARSE"

// LaravelRouteNotDerivedCode marks a file whose route registrations the
// Rust engine could not derive from a group or an included route file.
const LaravelRouteNotDerivedCode = "E_LARAVEL_ROUTE_NOT_DERIVED"

// RubySelfClassUnboundCode is the partial failure the Rust engine reports
// once per run when a Ruby file was not read in full while another has a
// self.class call: no such call in the repository gets an edge. Its detail
// names the first such file; it has no file path, so health counts and
// selective views treat it as a record about the whole snapshot.
const RubySelfClassUnboundCode = "E_RUBY_SELF_CLASS_UNBOUND"

// TSConfigPatternLimitCode is the partial failure the Rust engine reports for
// a tsconfig or jsconfig whose include or exclude patterns exceed the limits;
// the patterns over them are not applied.
const TSConfigPatternLimitCode = "E_TSCONFIG_PATTERN_LIMIT"

// ProtoTypeBudgetCode is the partial failure the Rust engine reports, once per
// file, when Protocol Buffers type resolution skipped a name or ran out of
// budget. A type name, scope or reference over the size limit, or nested too
// deep, loses only its own relation and the rest of the file resolves; when a
// work budget runs out, all of the file's field and rpc type relations are
// omitted.
const ProtoTypeBudgetCode = "E_PROTO_TYPE_BUDGET_EXCEEDED"

type rustDiagnostics struct {
	Failures []PartialFailure
	Warnings []ProviderWarning
}

type rustRelationRow struct {
	RelationRecord
	rustDiagnostics
	ResolutionData  json.RawMessage       `json:"resolution_data"`
	ResolutionStats *IndexResolutionStats `json:"resolution_stats"`
	FlowFile        int                   `json:"flow_file"`
	Path            string                `json:"path"`
	Facts           json.RawMessage       `json:"facts"`
}

func (p *rustProvider) relations(ctx context.Context, emit func(RelationRecord) error) (result rustDiagnostics, err error) {
	// Rust resolves each flow and reports the later endpoint's file.
	// Use the same ordered, spillable reducer as the native producer.
	pending := dataFlowBuffer{budget: p.flowBufferBudget}
	defer func() {
		if closeErr := pending.close(); closeErr != nil {
			err = errors.Join(err, fmt.Errorf("clean up pending data flows: %w", closeErr))
		}
	}()
	finished := 0
	for {
		var row rustRelationRow
		if p.scip != nil {
			if err := p.decodeSCIPRelation(ctx, &row); err != nil {
				return rustDiagnostics{}, err
			}
		} else if err := p.decode(ctx, &row); err != nil {
			return rustDiagnostics{}, err
		}
		row.FromID, row.ToID = rustHostPath(row.FromID), rustHostPath(row.ToID)
		for i := range row.Evidence {
			row.Evidence[i].FilePath = rustHostPath(row.Evidence[i].FilePath)
			row.Evidence[i].Detail = rustHostPath(row.Evidence[i].Detail)
		}
		switch row.RecordType {
		case "resolution":
			if p.extraction == nil || !p.full || finished != p.count || row.Path == "" || len(row.ResolutionData) == 0 {
				return rustDiagnostics{}, fmt.Errorf("unexpected Rust resolution fragment")
			}
			p.extraction.addResolution(row.Path, row.ResolutionData)
		case "facts":
			if !p.captureFacts || (p.full && finished != p.count) {
				return rustDiagnostics{}, fmt.Errorf("unexpected Rust file facts")
			}
			p.extraction.addFacts(row.Path, row.Facts)
		case "flow":
			if !p.full || row.FlowFile <= finished || row.FlowFile > p.count || row.Type != "DATA_FLOWS" || row.FromID == "" || row.ToID == "" || len(row.Evidence) != 1 || row.EvidenceDropped != 0 {
				return rustDiagnostics{}, fmt.Errorf("invalid Rust flow")
			}
			row.RecordType = "relation"
			if err := pending.add(ctx, row.FlowFile, row.RelationRecord); err != nil {
				return rustDiagnostics{}, err
			}
		case "flow_end":
			if !p.full || row.FlowFile != finished+1 || row.FlowFile > p.count {
				return rustDiagnostics{}, fmt.Errorf("invalid Rust flow boundary")
			}
			finished++
			var emitErr error
			err := pending.flush(ctx, finished, func() bool { return emitErr != nil || ctx.Err() != nil }, func(r RelationRecord) { emitErr = emit(r) })
			if emitErr != nil {
				return rustDiagnostics{}, emitErr
			}
			if ctx.Err() != nil {
				return rustDiagnostics{}, ctx.Err()
			}
			if err != nil {
				return rustDiagnostics{}, err
			}
		case "relation":
			if row.Type == "DATA_FLOWS" || row.FromID == "" || row.ToID == "" || row.Type == "" {
				return rustDiagnostics{}, fmt.Errorf("invalid Rust relation")
			}
			if err := emit(row.RelationRecord); err != nil {
				return rustDiagnostics{}, err
			}
		case "done":
			if p.extraction != nil {
				if p.extraction.routedProfile == ProfileFull {
					stats := row.ResolutionStats
					if stats == nil || stats.FilesResolved < 0 || stats.FilesResolved > p.count {
						return rustDiagnostics{}, fmt.Errorf("invalid Rust resolution statistics")
					}
				}
				p.extraction.resolution = row.ResolutionStats
			}
			if (p.full && finished != p.count) || row.Failures == nil || row.Warnings == nil || p.decoder.Decode(new(any)) != io.EOF {
				return rustDiagnostics{}, fmt.Errorf("invalid Rust provider trailer")
			}
			err := p.cmd.Wait()
			if ctx.Err() != nil {
				return rustDiagnostics{}, ctx.Err()
			}
			if err != nil {
				return rustDiagnostics{}, fmt.Errorf("Rust provider exited: %w", err)
			}
			for i := range row.Failures {
				row.Failures[i].FilePath = rustHostPath(row.Failures[i].FilePath)
				row.Failures[i].Detail = rustHostPath(row.Failures[i].Detail)
			}
			for i := range row.Warnings {
				row.Warnings[i].FilePath = rustHostPath(row.Warnings[i].FilePath)
				row.Warnings[i].Detail = rustHostPath(row.Warnings[i].Detail)
			}
			return row.rustDiagnostics, nil
		default:
			return rustDiagnostics{}, fmt.Errorf("unexpected Rust provider record %q", row.RecordType)
		}
	}
}

// Resolution can depend on manifests outside the selected files, including
// files without a supported extension. Use the same pinned and byte-limited
// reader as buildManifestImportResolver. A manifest never adds a graph node.
func (p *rustProvider) manifests(ctx context.Context, sc sourceContext, send func(string, string) error) error {
	read := cancellableReader(ctx, sc.read)
	selected := make(map[string]bool)
	var goPaths, rustPaths, dartPaths, godotPaths, csharpPaths, phpPaths, jsPaths []string
	for _, r := range p.pending {
		if r.file == nil {
			continue
		}
		if jsImporterExtension(importExtension(r.path)) {
			jsPaths = append(jsPaths, r.path)
		}
		switch r.language {
		case "Go":
			goPaths = append(goPaths, r.path)
		case "Rust":
			rustPaths = append(rustPaths, r.path)
		case "Dart":
			dartPaths = append(dartPaths, r.path)
		case "PHP":
			phpPaths = append(phpPaths, r.path)
		case "GDScript":
			godotPaths = append(godotPaths, r.path)
		case "C#", "MSBuild Project":
			csharpPaths = append(csharpPaths, r.path)
		}
		switch filepath.Ext(r.path) {
		case ".json", ".toml", ".xml", ".kts", ".gradle", ".cfg", ".yaml":
			selected[r.path] = true
		}
	}
	return visitManifestInputs(ctx, goPaths, rustPaths, nil, dartPaths, godotPaths, csharpPaths, phpPaths, jsPaths, selected, read, send)
}
