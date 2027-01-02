package sem

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/gitutil"
	"github.com/entireio/entire-graph/internal/membudget"
)

// changeParser is scoped to one pipeline, not one file. Each active worker
// leases a pipe for one round trip. Processes start lazily, then serve later
// files (including later metadata windows) until the ordered reducer joins.
type changeParser struct {
	binary string
	// headerMacros is the file handed to each worker as HeaderMacrosFileEnv:
	// the function-like macros the repository's headers define, one per line.
	headerMacros string
	parent, ctx  context.Context
	cancel       context.CancelFunc
	mu           sync.Mutex
	idle         []*parsePipe
}

func newChangeParser(ctx context.Context, deadline time.Time) (*changeParser, error) {
	binary, err := routedRustEnginePath(ctx)
	if err != nil {
		return nil, err
	}
	p := &changeParser{binary: binary, parent: ctx}
	if binary != "" {
		if deadline.IsZero() {
			p.ctx, p.cancel = context.WithCancel(ctx)
		} else {
			p.ctx, p.cancel = context.WithDeadline(ctx, deadline)
		}
	}
	return p, nil
}

func (p *changeParser) parse(ctx context.Context, path, content string) ([]Entity, string, ParseStatus, error) {
	return p.parseIn(ctx, path, content, nil, nil)
}

// parseIn parses one file of a tree whose .m verdicts are given: a .m file
// its repository or folder decided is read in that language, exactly as a
// snapshot of that tree reads it.
func (p *changeParser) parseIn(ctx context.Context, path, content string, verdicts map[string]mVerdict, sql *sqlContext) ([]Entity, string, ParseStatus, error) {
	if p.binary == "" {
		entities, language, status := (TreeSitterParser{}).ParseWithStatus(path, content)
		return entities, language, status, nil
	}
	// The companion is already selected for this pipeline.
	spec, ok := rawParserLanguageWithEngine(path, content, func() bool { return true })
	if !ok {
		return nil, "", ParseStatus{}, nil
	}
	// A window finishes with its own cancellation, so the process belongs
	// to the longer-lived scan. Only interrupt it if canceled mid-request.
	stop := context.AfterFunc(ctx, p.cancel)
	defer stop()
	var pipe *parsePipe
	p.mu.Lock()
	if n := len(p.idle); n != 0 {
		pipe, p.idle = p.idle[n-1], p.idle[:n-1]
	}
	p.mu.Unlock()
	if pipe == nil {
		var err error
		pipe, err = startParsePipe(p.ctx, p.binary, p.headerMacros)
		if err != nil {
			return nil, "", ParseStatus{}, fmt.Errorf("start Rust change parser: %w", err)
		}
	}
	requested, wire := spec.language, spec.language
	if strings.EqualFold(filepath.Ext(path), ".h") {
		// Let the companion inspect the header after decoding, just as it
		// does for snapshots. The rollback parser sniffs unstripped text.
		requested, wire = "C", "C"
	} else if v, ok := verdicts[path]; ok {
		requested, wire = v.Language, "="+v.Language
	} else if spec.language == "SQL" {
		wire = sql.wire(path)
	}
	entities, language, status, err := pipe.request(path, wire, requested, content)
	p.mu.Lock()
	p.idle = append(p.idle, pipe)
	p.mu.Unlock()
	if err != nil {
		return nil, "", ParseStatus{}, fmt.Errorf("Rust change parser for %q: %w", path, err)
	}
	return entities, language, status, nil
}

// finish is called only after workers join. Check the exit status even when
// the worker wrote a complete response. A budget-expired scan already reports
// partial coverage via its reducer, whereas caller cancellation is an error.
func (p *changeParser) finish() error {
	if p.headerMacros != "" {
		_ = os.Remove(p.headerMacros)
		p.headerMacros = ""
	}
	if p.cancel == nil {
		return nil
	}
	defer p.cancel()
	p.cancel = nil
	var first error
	for _, pipe := range p.idle {
		_ = pipe.stdin.Close()
		if err := pipe.command.Wait(); err != nil && first == nil {
			first = fmt.Errorf("Rust change parser exited: %w", err)
		}
	}
	p.idle = nil
	if p.ctx.Err() != nil {
		return p.parent.Err()
	}
	return first
}

func (p *changeParser) abort() {
	if p.cancel != nil {
		p.cancel()
		_ = p.finish()
	}
}

type parsePipe struct {
	command  *membudget.Command
	stdin    io.WriteCloser
	out      *json.Decoder
	sequence uint64
}

// HeaderMacrosFileEnv names a file that lists, one per line, the
// function-like macros the repository's headers define. The change worker
// keeps argument spacing in a call to one, since it may stringify its
// arguments. Without the file the worker relies on the file's own macros and
// on macro-like spelling.
const HeaderMacrosFileEnv = "ENTIRE_GRAPH_HEADER_MACROS_FILE"

// maxHeaderMacrosBytes bounds the listed names. A larger list, like a failed
// lookup, is not sent, so the worker falls back to the spelling rule.
const maxHeaderMacrosBytes = 8 << 20

// setHeaderMacros writes names for the workers this parser starts. A write
// failure leaves the list unset, which selects the spelling rule.
func (p *changeParser) setHeaderMacros(names []string) {
	file, err := os.CreateTemp("", "entire-graph-header-macros-*")
	if err != nil {
		return
	}
	_, writeErr := file.WriteString(strings.Join(names, "\n"))
	if closeErr := file.Close(); writeErr != nil || closeErr != nil {
		_ = os.Remove(file.Name())
		return
	}
	p.headerMacros = file.Name()
}

func startParsePipe(ctx context.Context, binary, headerMacros string) (*parsePipe, error) {
	cmd := rustCommand(ctx, binary, rustParseMode)
	if headerMacros != "" {
		cmd.Raw.Env = append(cmd.Raw.Env, HeaderMacrosFileEnv+"="+headerMacros)
	}
	in, err := cmd.Raw.StdinPipe()
	if err != nil {
		cmd.Stop()
		return nil, err
	}
	out, err := cmd.Raw.StdoutPipe()
	if err != nil {
		_ = in.Close()
		cmd.Stop()
		return nil, err
	}
	commandlimit.CloseOnCancel(cmd.Raw, in, out)
	if err := cmd.Start(); err != nil {
		return nil, err
	}
	return &parsePipe{command: cmd, stdin: in, out: json.NewDecoder(out)}, nil
}

// Private companion protocol. Preserve the parser's non-schema metadata for
// change detection without making it part of the public Entity JSON.
type changeParseResponse struct {
	Sequence     uint64
	Unclassified bool
	Language     string
	Entities     []struct {
		Entity
		Local, Bodyless bool
		DeclarationLine int        `json:"declaration_line"`
		NameLine        int        `json:"name_line"`
		Start           int        `json:"source_start_byte"`
		End             int        `json:"source_end_byte"`
		Parameters      []string   `json:"parameter_names"`
		Types           *[2]string `json:"signature_types"`
		CPP             *struct {
			CLinkage       bool `json:"c_linkage"`
			Owners         []string
			DefinitionName string `json:"definition_name"`
		}
	}
	Failures, Warnings []struct{ Code, Detail string }
	// Written holds, per entity, a digest of the signature as written when
	// the shown one redacts values, empty otherwise.
	Written []string
	// Change holds comment- and whitespace-insensitive keys, one per entity.
	Change *struct {
		Module   string
		Entities []struct{ Signature, Body, Decoration string }
	}
}

// The companion can refine shared .v, .pp, .m, .fs, .gs and .bb suffixes after reading the source,
// and can distinguish C++, Objective-C and C in a .h header.
func rustRefinedLanguage(path, requested, replied string) bool {
	if replied == requested {
		return true
	}
	ext := strings.ToLower(filepath.Ext(path))
	switch requested {
	case "V":
		return ext == ".v" && replied == "Verilog"
	case "Puppet":
		return ext == ".pp" && replied == "Pascal"
	case "Objective-C":
		return ext == ".m" && replied == "MATLAB"
	case "MATLAB":
		// A decided MATLAB file with a decisive Objective-C marker.
		return ext == ".m" && replied == "Objective-C"
	case "F#":
		return ext == ".fs" && (replied == "GLSL" || replied == "Forth")
	case "JavaScript":
		return ext == ".gs" && (replied == "GLSL" || replied == "Gosu" || replied == "Genie")
	case "BitBake":
		return ext == ".bb" && replied == "Clojure"
	case "C":
		return ext == ".h" && (replied == "Objective-C" || replied == "C++")
	default:
		return false
	}
}

func (w *parsePipe) request(path, language, requested, content string) ([]Entity, string, ParseStatus, error) {
	// Source can contain arbitrary bytes. JSON encoding here would silently
	// replace malformed UTF-8 before parsing and invalidate source offsets.
	buf := bufio.NewWriter(w.stdin)
	for _, field := range []string{path, language, content} {
		var size [4]byte
		binary.LittleEndian.PutUint32(size[:], uint32(len(field)))
		if _, err := buf.Write(size[:]); err != nil {
			return nil, "", ParseStatus{}, err
		}
		if _, err := buf.WriteString(field); err != nil {
			return nil, "", ParseStatus{}, err
		}
	}
	if err := buf.Flush(); err != nil {
		return nil, "", ParseStatus{}, err
	}
	var reply changeParseResponse
	if err := w.out.Decode(&reply); err != nil {
		return nil, "", ParseStatus{}, err
	}
	w.sequence++
	if reply.Sequence != w.sequence || !rustRefinedLanguage(path, requested, reply.Language) || reply.Entities == nil ||
		reply.Failures == nil || reply.Warnings == nil || len(reply.Failures)+len(reply.Warnings) > 1 {
		return nil, "", ParseStatus{}, errors.New("invalid --parse-v2 response")
	}
	if reply.Unclassified {
		if !rustMayDeclineSource(path, language) || len(reply.Entities)+len(reply.Failures)+len(reply.Warnings) != 0 {
			return nil, "", ParseStatus{}, errors.New("unexpected unclassified Rust change source")
		}
		return nil, "", ParseStatus{}, nil
	}
	var status ParseStatus
	for _, d := range append(reply.Failures, reply.Warnings...) {
		if d.Code == UndecodedSourceCode {
			// The file was parsed as it is, as before decoding existed; its
			// declarations compare like any complete parse.
			continue
		}
		depth := d.Code == "E_PARSE_DEPTH_EXCEEDED"
		status = ParseStatus{ParseError: true, Code: d.Code, Detail: d.Detail, Partial: depth || d.Code == "E_UNSUPPORTED_LANGUAGE",
			DepthExceeded: depth || strings.Contains(d.Detail, "AST nesting also exceeded"),
			GrammarGap:    d.Code == GoGrammarGapCode}
	}
	// The companion parses a UTF-16 or Windows-1252 source decoded, so its
	// byte offsets index the decoded text (the same rule as DecodeSource).
	decoded := decodeSourceText(content)
	var entities []Entity
	if len(reply.Entities) > 0 {
		entities = make([]Entity, len(reply.Entities))
	}
	for i, item := range reply.Entities {
		e := item.Entity
		e.declarationLine = item.DeclarationLine
		e.Local, e.bodyless = item.Local, item.Bodyless
		e.sourceStartByte, e.sourceEndByte, e.nameLine = item.Start, item.End, item.NameLine
		e.parameterNames, e.parameterNamesKnown = item.Parameters, item.Parameters != nil
		if item.Types != nil {
			e.paramTypeText, e.returnTypeText, e.signatureTypesKnown = item.Types[0], item.Types[1], true
		}
		if cpp := item.CPP; cpp != nil {
			e.cLinkage, e.cPlusPlusOwners, e.cPlusPlusDefinitionName = cpp.CLinkage, cpp.Owners, cpp.DefinitionName
		}
		if language == "Julia" && item.Start >= 0 && item.Start < item.End && item.End <= len(decoded) {
			e.similaritySource = decoded[item.Start:item.End]
		}
		if len(reply.Written) == len(reply.Entities) {
			e.writtenSignature = reply.Written[i]
		}
		if keys := reply.Change; keys != nil && len(keys.Entities) == len(reply.Entities) {
			key := keys.Entities[i]
			e.changeSignature, e.changeBody, e.changeDecoration, e.changeKeyed = key.Signature, key.Body, key.Decoration, true
		}
		entities[i] = e
	}
	if keys := reply.Change; keys != nil && len(keys.Entities) == len(reply.Entities) {
		status.contentKey = keys.Module
	}
	return entities, reply.Language, status, nil
}

// changesCFamily reports whether a diff touches a C, C++ or Objective-C file.
func changesCFamily(files []gitutil.ChangedFile) bool {
	for _, file := range files {
		for _, path := range []string{file.Path, file.OldPath} {
			switch strings.ToLower(filepath.Ext(path)) {
			case ".c", ".h", ".cc", ".cpp", ".cxx", ".c++", ".hh", ".hpp", ".hxx", ".h++",
				".inc", ".inl", ".ipp", ".tcc", ".m", ".mm":
				return true
			}
		}
	}
	return false
}

// repositoryHeaderMacros lists the function-like macros the headers of both
// trees define, within deadline and maxHeaderMacrosBytes; ok is false when
// either lookup fails.
func repositoryHeaderMacros(ctx context.Context, deadline time.Time, repo string, trees ...string) ([]string, bool) {
	if !deadline.IsZero() {
		var cancel context.CancelFunc
		ctx, cancel = context.WithDeadline(ctx, deadline)
		defer cancel()
	}
	seen := map[string]bool{}
	var names []string
	size := 0
	for _, tree := range trees {
		list, err := gitutil.HeaderFunctionMacros(ctx, repo, tree, maxHeaderMacrosBytes)
		if err != nil {
			return nil, false
		}
		for _, name := range list {
			if !seen[name] {
				seen[name] = true
				names = append(names, name)
				size += len(name) + 1
			}
		}
	}
	if size > maxHeaderMacrosBytes {
		return nil, false
	}
	return names, true
}
