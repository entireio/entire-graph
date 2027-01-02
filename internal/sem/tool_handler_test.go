package sem

import (
	"slices"
	"testing"
)

// A function whose BODY says "tool" and "schema" (here, in a vocabulary list
// and a comment) is not a tool handler, and must not get a second, synthetic
// kind=tool definition of its own name: that duplicate made every def,
// neighbors and impact lookup of the name ambiguous. The MCP tools/call
// dispatcher in the same file is one, and keeps its tool boundary and its
// HANDLES_TOOL edge.
func TestToolBoundaryComesFromIdentifiersNotBodyText(t *testing.T) {
	t.Parallel()
	repo := t.TempDir()
	writeFile(t, repo, "go.mod", "module example.com/brain\n\ngo 1.22\n")
	writeFile(t, repo, "mcp.go", `package brain

import "strings"

// historyTerms picks domain vocabulary out of text. A tool handler schema
// would execute elsewhere; this only matches words.
func historyTerms(text string) []string {
	candidates := []string{"decision", "schema", "tool", "handler", "execute"}
	var terms []string
	for _, candidate := range candidates {
		if strings.Contains(text, candidate) {
			terms = append(terms, candidate)
		}
	}
	return terms
}

type mcpToolCallParams struct {
	Name string
}

func handleMCPToolCall(params mcpToolCallParams) []string {
	return historyTerms(params.Name)
}
`)
	snapshot, err := BuildProviderSnapshot(t.Context(), repo, "test-version")
	if err != nil {
		t.Fatal(err)
	}
	var historyDefinitions []string
	for _, symbol := range snapshot.Symbols {
		if symbol.Name == "historyTerms" {
			historyDefinitions = append(historyDefinitions, symbol.Kind)
		}
	}
	if !slices.Equal(historyDefinitions, []string{"function"}) {
		t.Fatalf("historyTerms definitions = %v, want exactly [function]: its body text fabricated a tool boundary", historyDefinitions)
	}
	tool := symbolByKindAndName(snapshot.Symbols, "tool", "handleMCPToolCall")
	if tool.ID == "" {
		t.Fatalf("the MCP tools/call dispatcher lost its tool boundary: %v", toolSymbolNames(snapshot.Symbols))
	}
	handler := symbolByKindAndName(snapshot.Symbols, "function", "handleMCPToolCall")
	handled := false
	for _, relation := range relationsOfType(snapshot.Relations, "HANDLES_TOOL") {
		if relation.FromID == handler.ID && relation.ToID == tool.ID {
			handled = true
		}
	}
	if !handled {
		t.Fatalf("missing HANDLES_TOOL %s -> %s in %#v", handler.ID, tool.ID, relationsOfType(snapshot.Relations, "HANDLES_TOOL"))
	}
	if got := toolSymbolNames(snapshot.Symbols); !slices.Equal(got, []string{"handleMCPToolCall"}) {
		t.Fatalf("tool boundaries = %v, want only handleMCPToolCall", got)
	}
}

// Verify the boundaries from declarations, including the negative controls
// for predicates, fields, headings, data types and misleading method names.
func TestLooksLikeToolHandler(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "handlers.go", `package handlers
func handleMCPToolCall() {}
func searchToolHandler() {}
func handleSearch(ctx context.Context, request mcp.CallToolRequest) (*mcp.CallToolResult,error) {return nil,nil}
func historyTerms() {}
func looksLikeToolHandler() {}
func TestMCPToolHandlerRejectsUnknownTool() {}
type Server struct{ ToolHandler string }
type ToolCall string
func mcpToolDefinitions() {}
func decode(raw json.RawMessage) (CallToolRequestEnvelope,error){panic("unused")}
`)
	writeFile(t, repo, "handlers.py", `class AuthService:
    def execute_tool_handler(self): pass
class SearchTool:
    def execute(self): pass
    def handleHealth(self): pass
class ToolExecutor: pass
class ToolServer:
    def handle(self): pass
    def handleHealth(self): pass
`)
	writeFile(t, repo, "handlers.md", "# Tool handlers\n")
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"ToolExecutor", "execute", "execute_tool_handler", "handleMCPToolCall", "handleSearch", "searchToolHandler"}
	if got := toolSymbolNames(snap.Symbols); !slices.Equal(got, want) {
		t.Fatalf("tool boundaries = %v, want %v", got, want)
	}
}

func toolSymbolNames(symbols []SymbolRecord) []string {
	var names []string
	for _, symbol := range symbols {
		if symbol.Kind == "tool" {
			names = append(names, symbol.Name)
		}
	}
	slices.Sort(names)
	return names
}
