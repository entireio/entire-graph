package cli

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"path"
	"sort"
	"strings"

	"github.com/entireio/entire-graph/internal/sem"
	"github.com/entireio/entire-graph/internal/termsafe"
)

// `file` answers "what does this file define and import" from the graph's own
// records: the symbols whose file it is, the IMPORTS relations leaving the file
// or a symbol in it, and the files whose IMPORTS reach it.

const defaultFileCardLimit = 50

type fileCardFlags struct {
	graphLookupFlags
	Paths []string
}

type fileCardSymbol struct {
	neighborEndpoint
	// Depth is how many containers in the same file enclose the symbol; 0 is
	// top level.
	Depth int `json:"depth"`
	// Container is the qualified name of the enclosing symbol, if any.
	Container string `json:"container,omitempty"`
}

type fileCardImport struct {
	Target     neighborEndpoint `json:"target"`
	Confidence float64          `json:"confidence"`
	Resolution string           `json:"resolution,omitempty"`
	Reason     string           `json:"reason,omitempty"`
	// Spelling is the import as written, when the relation's evidence keeps it.
	Spelling string `json:"spelling,omitempty"`
}

type fileCardResponse struct {
	Query           string                  `json:"query"`
	Found           bool                    `json:"found"`
	Path            string                  `json:"path,omitempty"`
	Language        string                  `json:"language,omitempty"`
	Bytes           int                     `json:"bytes,omitempty"`
	Symbols         []fileCardSymbol        `json:"symbols"`
	SymbolsTotal    int                     `json:"symbols_total"`
	Imports         []fileCardImport        `json:"imports"`
	ImportsTotal    int                     `json:"imports_total"`
	ImportedBy      []neighborEndpoint      `json:"imported_by"`
	ImportedByTotal int                     `json:"imported_by_total"`
	Candidates      []string                `json:"candidates,omitempty"`
	PartialFailures []sem.PartialFailure    `json:"partial_failures"`
	Warnings        []sem.ProviderWarning   `json:"warnings,omitempty"`
	Completeness    *sem.CompletenessReport `json:"completeness,omitempty"`
	NextSteps       []nextStep              `json:"next_steps,omitempty"`
}

func parseFileCardFlags(args []string) (fileCardFlags, error) {
	flags := fileCardFlags{graphLookupFlags: newGraphLookupFlags(defaultFileCardLimit)}
	for index := 0; index < len(args); index++ {
		if args[index] == "--" {
			// Everything after the separator is a path, even one that
			// starts with a dash.
			flags.Paths = append(flags.Paths, args[index+1:]...)
			break
		}
		next, ok, err := flags.parseShared("file", args, index)
		if err != nil {
			return flags, err
		}
		if ok {
			index = next
			continue
		}
		arg := args[index]
		switch {
		case arg == "--path":
			if index+1 >= len(args) {
				return flags, errors.New("--path requires a value")
			}
			index++
			flags.Paths = append(flags.Paths, args[index])
		case strings.HasPrefix(arg, "-") && arg != "-":
			return flags, fmt.Errorf("file received unexpected argument %q", arg)
		default:
			flags.Paths = append(flags.Paths, arg)
		}
	}
	if len(flags.Paths) == 0 {
		return flags, errors.New("file requires a path")
	}
	return flags, flags.validateFormat("file")
}

func runFileCard(ctx context.Context, opts Options, args []string) error {
	flags, err := parseFileCardFlags(args)
	if err != nil {
		return err
	}
	snapshot, ctx, err := loadGraphLookupSnapshot(ctx, opts, flags.graphLookupFlags)
	if err != nil {
		return err
	}
	endpoints := graphEndpoints(snapshot)
	var outcome error
	for position, query := range flags.Paths {
		response := buildFileCard(snapshot, endpoints, query, flags.Limit)
		response.Completeness = walkCompleteness(snapshot)
		response.Warnings = lookupWarnings(snapshot)
		if response.Found {
			response.Warnings = withHeadDriftWarnings(ctx, snapshot.Header.RepoRoot, committedTree(snapshot), response.Warnings, func() []string { return []string{response.Path} })
			response.NextSteps = fileCardNextSteps(response, flags.graphLookupFlags)
		} else if outcome == nil {
			outcome = noMatchError("file", "no indexed file %q", query)
		}
		if flags.Format == "json" {
			err = writeLookupJSON(opts.Stdout, response)
		} else {
			var section bytes.Buffer
			if position > 0 {
				section.WriteByte('\n')
			}
			if len(flags.Paths) > 1 {
				fmt.Fprintf(&section, "== %s ==\n", termsafe.Line(query))
			}
			writeFileCardText(&section, response)
			_, err = termsafe.NewWriter(opts.Stdout).Write(section.Bytes())
		}
		if err != nil {
			return err
		}
	}
	return outcome
}

// fileCardFile finds the file a query names: an exact or normalised path, or a
// unique path suffix (matchSnapshotFilePath).
func fileCardFile(snapshot sem.ProviderSnapshot, query string) (sem.FileRecord, bool) {
	normalized := normalizeSymbolRefFile(query, snapshot.Header.RepoRoot)
	resolved, ok := matchSnapshotFilePath(normalized, snapshotFilePaths(snapshot))
	if !ok {
		return sem.FileRecord{}, false
	}
	for _, file := range snapshot.Files {
		if file.Path == resolved {
			return file, true
		}
	}
	return sem.FileRecord{}, false
}

func buildFileCard(snapshot sem.ProviderSnapshot, endpoints map[string]neighborEndpoint, query string, limit int) fileCardResponse {
	response := fileCardResponse{Query: query, Symbols: []fileCardSymbol{}, Imports: []fileCardImport{}, ImportedBy: []neighborEndpoint{}, PartialFailures: []sem.PartialFailure{}}
	file, ok := fileCardFile(snapshot, query)
	if !ok {
		response.Candidates = fileCardCandidates(snapshot, query, 5)
		return response
	}
	response.Found = true
	response.Path, response.Language, response.Bytes = file.Path, file.Language, file.Bytes

	inFile := map[string]sem.SymbolRecord{}
	for _, symbol := range snapshot.Symbols {
		if symbol.FilePath == file.Path {
			inFile[symbol.ID] = symbol
		}
	}
	symbols := make([]fileCardSymbol, 0, len(inFile))
	for _, symbol := range inFile {
		entry := fileCardSymbol{neighborEndpoint: endpointForSymbol(symbol)}
		seen := map[string]bool{symbol.ID: true}
		for parent, ok := inFile[symbol.ContainerID]; ok && !seen[parent.ID]; parent, ok = inFile[parent.ContainerID] {
			seen[parent.ID] = true
			if entry.Depth == 0 {
				entry.Container = parent.QualifiedName
			}
			entry.Depth++
		}
		symbols = append(symbols, entry)
	}
	sort.SliceStable(symbols, func(left, right int) bool {
		a, b := symbols[left], symbols[right]
		if a.StartLine != b.StartLine {
			return a.StartLine < b.StartLine
		}
		if a.Depth != b.Depth {
			return a.Depth < b.Depth
		}
		return a.ID < b.ID
	})
	response.SymbolsTotal = len(symbols)
	response.Symbols = symbols[:min(len(symbols), limit)]

	sources := map[string]bool{file.ID: true}
	for id := range inFile {
		sources[id] = true
	}
	seenImport := map[string]bool{}
	importers := map[string]neighborEndpoint{}
	for _, relation := range snapshot.Relations {
		if relation.Type != "IMPORTS" {
			continue
		}
		if sources[relation.FromID] && !seenImport[relation.ToID] {
			seenImport[relation.ToID] = true
			response.Imports = append(response.Imports, fileCardImport{
				Target:     endpointOrID(endpoints, relation.ToID),
				Confidence: relation.Confidence,
				Resolution: relation.Resolution,
				Reason:     relation.Reason,
				Spelling:   relationDetail(relation),
			})
		}
		if sources[relation.ToID] && !sources[relation.FromID] {
			importer := endpointOrID(endpoints, relation.FromID)
			if importer.FilePath != "" && importer.FilePath != file.Path {
				// One row per importing file: a file that imports this one
				// from two of its symbols is still one importer.
				if _, ok := importers[importer.FilePath]; !ok {
					importers[importer.FilePath] = neighborEndpoint{ID: importer.ID, Name: path.Base(importer.FilePath), Kind: "file", FilePath: importer.FilePath, Language: importer.Language}
				}
			}
		}
	}
	sort.SliceStable(response.Imports, func(left, right int) bool {
		a, b := response.Imports[left], response.Imports[right]
		if a.Target.External != b.Target.External {
			return !a.Target.External
		}
		return endpointDisplayName(a.Target) < endpointDisplayName(b.Target)
	})
	response.ImportsTotal = len(response.Imports)
	response.Imports = response.Imports[:min(len(response.Imports), limit)]
	for _, importer := range importers {
		response.ImportedBy = append(response.ImportedBy, importer)
	}
	sortEndpoints(response.ImportedBy)
	response.ImportedByTotal = len(response.ImportedBy)
	response.ImportedBy = response.ImportedBy[:min(len(response.ImportedBy), limit)]
	for _, failure := range snapshot.Header.PartialFailures {
		if failure.FilePath == file.Path {
			response.PartialFailures = append(response.PartialFailures, failure)
		}
	}
	return response
}

// fileCardCandidates lists indexed files sharing the query's base name.
func fileCardCandidates(snapshot sem.ProviderSnapshot, query string, limit int) []string {
	base := strings.ToLower(path.Base(strings.ReplaceAll(strings.TrimSpace(query), `\`, "/")))
	var candidates []string
	for _, file := range snapshot.Files {
		if strings.ToLower(path.Base(file.Path)) == base {
			candidates = append(candidates, file.Path)
		}
	}
	sort.Strings(candidates)
	return candidates[:min(len(candidates), limit)]
}

func fileCardNextSteps(response fileCardResponse, flags graphLookupFlags) []nextStep {
	var steps []nextStep
	for _, symbol := range response.Symbols {
		if symbol.Depth != 0 {
			continue
		}
		steps = append(steps, suggest("blast radius of the file's first top-level symbol", "impact", symbol.neighborEndpoint, flags.view()))
		break
	}
	return steps
}

func writeFileCardText(out io.Writer, response fileCardResponse) {
	defer appendLookupWarnings(out, response.Warnings)
	if !response.Found {
		fmt.Fprintf(out, "No indexed file %s.\n", response.Query)
		if len(response.Candidates) > 0 {
			fmt.Fprintln(out, "Files with the same name:")
			for _, candidate := range response.Candidates {
				fmt.Fprintf(out, "- %s\n", candidate)
			}
		}
		return
	}
	language := response.Language
	if language == "" {
		language = "unknown language"
	}
	fmt.Fprintf(out, "%s — %s, %d bytes\n", response.Path, language, response.Bytes)
	fmt.Fprintf(out, "\nDefines (%d):\n", response.SymbolsTotal)
	if response.SymbolsTotal == 0 {
		fmt.Fprintln(out, "- nothing the graph records")
	}
	for _, symbol := range response.Symbols {
		fmt.Fprintf(out, "%s- %s %s (%d-%d)\n", strings.Repeat("  ", symbol.Depth), symbol.Kind, endpointDisplayName(symbol.neighborEndpoint), symbol.StartLine, symbol.EndLine)
	}
	writeTruncationLine(out, len(response.Symbols), response.SymbolsTotal)
	fmt.Fprintf(out, "\nImports (%d):\n", response.ImportsTotal)
	if response.ImportsTotal == 0 {
		fmt.Fprintln(out, "- none recorded")
	}
	for _, item := range response.Imports {
		target := endpointDisplayName(item.Target)
		switch {
		case item.Target.External || item.Target.FilePath == "":
		case item.Target.Kind == "file":
			target = item.Target.FilePath
		default:
			// A symbol target, such as a manifest's dependency record.
			target = fmt.Sprintf("%s %s (%s)", item.Target.Kind, target, endpointFileLine(item.Target))
		}
		scope := "internal"
		if item.Target.External {
			scope = "external"
		}
		spelling := ""
		if item.Spelling != "" && item.Spelling != target {
			spelling = fmt.Sprintf(" as %q", item.Spelling)
		}
		fmt.Fprintf(out, "- %s%s (%s, %s %.2f)\n", target, spelling, scope, item.Resolution, item.Confidence)
	}
	writeTruncationLine(out, len(response.Imports), response.ImportsTotal)
	fmt.Fprintf(out, "\nImported by (%d):\n", response.ImportedByTotal)
	if response.ImportedByTotal == 0 {
		fmt.Fprintln(out, "- no importing file recorded")
	}
	for _, importer := range response.ImportedBy {
		fmt.Fprintf(out, "- %s\n", importer.FilePath)
	}
	writeTruncationLine(out, len(response.ImportedBy), response.ImportedByTotal)
	for _, failure := range response.PartialFailures {
		fmt.Fprintf(out, "\nPartial: %s %s\n", failure.Code, failure.Detail)
	}
}

func writeTruncationLine(out io.Writer, shown, total int) {
	if total > shown {
		fmt.Fprintf(out, "- ... %d more (raise --limit)\n", total-shown)
	}
}

// appendLookupWarnings writes, after the text answer, the warnings that bear
// on it: run warnings, such as a --head answer's drift, and repository-wide
// ones, such as W_FILE_LIMIT. Per-file diagnostics stay in the JSON answer.
func appendLookupWarnings(out io.Writer, warnings []sem.ProviderWarning) {
	var shown []sem.ProviderWarning
	for _, warning := range warnings {
		// W_WORKTREE_SNAPSHOT only restates the default view the answer read.
		if sem.IsRunWarning(warning.Code) || sem.IsWalkInputWarning(warning.Code) || (warning.FilePath == "" && warning.Code != "W_WORKTREE_SNAPSHOT") {
			shown = append(shown, warning)
		}
	}
	if len(shown) == 0 {
		return
	}
	out.Write(appendWarningLines([]byte{'\n'}, shown))
}
