package sem

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os/exec"
	"path/filepath"
)

// One companion per snapshot. Only the host opens the repository and pins
// revisions. The request is a JSON header, file headers followed by exactly
// size raw bytes each, then null. Responses are ordered by input file.
// No source bytes survive in the Go queue, and edges are consumed one at a
// time. A failed sink or cancellation must reap the child even mid-frame.
type rustProvider struct {
	cmd     *exec.Cmd
	decoder *json.Decoder
	pending []providerFileResult
	count   int
	full    bool
}

type rustSource struct {
	Path     string `json:"path"`
	ID       string `json:"id"`
	Language string `json:"language"`
	Size     int    `json:"size"`
	Skip     bool   `json:"skip"`
}

func (p *rustProvider) close() {
	if p.cmd.ProcessState == nil {
		_ = p.cmd.Process.Kill()
		_ = p.cmd.Wait()
	}
}

func startRustProvider(ctx context.Context, engine string, sc sourceContext, spec profileSpec, maxBytes, workers int) (*rustProvider, error) {
	cmd := rustCommand(ctx, engine, false)
	in, err := cmd.StdinPipe()
	if err != nil {
		return nil, err
	}
	out, err := cmd.StdoutPipe()
	if err != nil {
		in.Close()
		return nil, err
	}
	if err = cmd.Start(); err != nil {
		return nil, err
	}
	p := &rustProvider{cmd: cmd, full: spec.name == ProfileFull, decoder: json.NewDecoder(out)}
	err = p.send(ctx, bufio.NewWriterSize(in, 128<<10), sc, spec, maxBytes, workers)
	closeErr := in.Close()
	if err == nil {
		err = closeErr
	}
	if err != nil {
		p.close()
		if ctx.Err() != nil {
			return nil, ctx.Err()
		}
		return nil, fmt.Errorf("Rust provider input: %w", err)
	}
	return p, nil
}

func (p *rustProvider) send(ctx context.Context, w *bufio.Writer, sc sourceContext, spec profileSpec, maxBytes, workers int) error {
	enc := json.NewEncoder(w)
	if err := enc.Encode(map[string]any{
		"version": 2, "key": sc.key, "profile": spec.name, "workers": boundedProviderWorkerCount(workers),
		"scope_timeout_us": max(1, jsScanParseTimeout.Microseconds()), "scope_timeout_label": jsScanParseTimeout.String(),
	}); err != nil {
		return err
	}
	err := runProviderFilePipeline(ctx, ctx.Err, sc.paths, workers,
		func(c context.Context, index int, path string) providerFileResult {
			return readProviderFile(c, sc, spec, maxBytes, index, path, true)
		},
		func(r providerFileResult) error {
			src := rustSource{Path: r.path, Size: len(r.source), Skip: !r.parsed}
			if r.file != nil {
				src.ID, src.Language = r.file.ID, r.language
				p.count++
			}
			if r.file != nil || src.Size > 0 {
				if err := enc.Encode(src); err != nil {
					return err
				}
				if _, err := w.WriteString(r.source); err != nil {
					return err
				}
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
	if spec.name != ProfileSyntaxOnly {
		err := p.manifests(ctx, sc, func(path, source string) error {
			if err := enc.Encode(rustSource{Path: path, Size: len(source)}); err != nil {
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
	Symbol                        SymbolRecord
	Local, Bodyless, Linkage      bool
	Start, End, Line, Declaration int
	Params, Owners                []string
	Types                         *[2]string
	Definition                    string
}

func (m rustSymbol) record() SymbolRecord {
	s := m.Symbol
	s.declarationLine = m.Declaration
	s.Local, s.bodyless, s.cLinkage = m.Local, m.Bodyless, m.Linkage
	s.sourceStartByte, s.sourceEndByte, s.nameLine = m.Start, m.End, m.Line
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

func (p *rustProvider) decode(ctx context.Context, v any) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	if err := p.decoder.Decode(v); err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("Rust provider response: %w", err)
	}
	return nil
}

func (p *rustProvider) files(ctx context.Context, reduce func(providerFileResult) error) error {
	var header []int
	if err := p.decode(ctx, &header); err != nil {
		return err
	}
	if len(header) != 2 || header[0] != 2 || header[1] != p.count {
		return fmt.Errorf("invalid Rust provider header %v", header)
	}
	for _, r := range p.pending {
		if err := ctx.Err(); err != nil {
			return err
		}
		if r.file != nil {
			var f struct {
				ID, Language string
				Count        *int
			}
			if err := p.decode(ctx, &f); err != nil {
				return err
			}
			if f.ID != r.file.ID || f.Language == "" || f.Count == nil || *f.Count < 0 || (!r.parsed && *f.Count != 0) {
				return fmt.Errorf("unexpected Rust provider file for %q", r.path)
			}
			r.file.Language, r.language = f.Language, f.Language
			for i := 0; i < *f.Count; i++ {
				var m rustSymbol
				if err := p.decode(ctx, &m); err != nil {
					return err
				}
				if m.Symbol.RecordType != "symbol" || m.Symbol.ID == "" || m.Symbol.FilePath != r.path {
					return fmt.Errorf("unexpected Rust provider symbol for %q", r.path)
				}
				r.symbols = append(r.symbols, m.record())
			}
		}
		if err := reduce(r); err != nil {
			return err
		}
	}
	p.pending = nil
	return nil
}

type rustDiagnostics struct {
	Failures []PartialFailure
	Warnings []ProviderWarning
}

func (p *rustProvider) relations(ctx context.Context, emit func(RelationRecord) error) (result rustDiagnostics, err error) {
	// Rust resolves each flow and reports the later endpoint's file.
	// Use the same ordered, spillable reducer as the native producer.
	pending := dataFlowBuffer{budget: dataFlowBufferBudget}
	defer func() {
		if closeErr := pending.close(); closeErr != nil {
			err = errors.Join(err, fmt.Errorf("clean up pending data flows: %w", closeErr))
		}
	}()
	finished := 0
	for {
		var row struct {
			RelationRecord
			rustDiagnostics
			FlowFile int `json:"flow_file"`
		}
		if err := p.decode(ctx, &row); err != nil {
			return rustDiagnostics{}, err
		}
		switch row.RecordType {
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
	var goPaths, rustPaths []string
	for _, r := range p.pending {
		if r.file == nil {
			continue
		}
		switch r.language {
		case "Go":
			goPaths = append(goPaths, r.path)
		case "Rust":
			rustPaths = append(rustPaths, r.path)
		}
		switch filepath.Ext(r.path) {
		case ".json", ".toml", ".xml", ".kts", ".gradle", ".cfg":
			selected[r.path] = true
		}
	}
	paths := append([]string{}, manifestImportFiles...)
	paths = append(paths, "import-map.json", "importmap.json", "settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts")
	paths = append(paths, inferGoModulesFromGoPaths(goPaths, read)...)
	paths = append(paths, inferCargoManifestsFromRustPaths(rustPaths, read)...)
	seen := map[string]bool{}
	for path := "tsconfig.json"; !seen[path]; {
		seen[path] = true
		source, ok := read(path)
		if !ok {
			break
		}
		if !selected[path] {
			if err := send(path, source); err != nil {
				return err
			}
		}
		path, ok = resolveTSConfigExtendsPath(path, parseTSConfigExtends(source))
		if !ok {
			break
		}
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
