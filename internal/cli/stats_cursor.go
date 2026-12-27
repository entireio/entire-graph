package cli

import (
	"bytes"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"strings"
)

func (r *transcriptRecord) cursorMessage() bool {
	return r.Type == "" && (r.Role == "assistant" || r.Role == "user") &&
		(len(r.Message.Content) > 0 || r.Message.Usage != nil)
}

func (r *transcriptRecord) cursorStream() bool {
	return r.Type == "tool_call" && len(r.ToolCall) > 0 && r.CallID != "" && (r.Subtype == "started" || r.Subtype == "completed")
}

// Reuse the bounded format probe when deciding whether to include siblings.
// Streams can start with an ordinary user message before the first tool call.
func cursorPrefix(prefix []byte) bool {
	for line := range bytes.Lines(prefix) {
		var record transcriptRecord
		if json.Unmarshal(line, &record) == nil && (record.cursorMessage() || record.cursorStream()) {
			return true
		}
	}
	return false
}

// Cursor stores project transcripts either directly in agent-transcripts
// or in one subdirectory per session. Never search the other projects.
func cursorTranscripts(repo string) (string, []transcriptFile) {
	home, err := os.UserHomeDir()
	if err != nil || !filepath.IsAbs(home) || !filepath.IsAbs(repo) || remoteVolume(home) || remoteVolume(repo) {
		return "", nil
	}
	slug := strings.TrimLeft(strings.NewReplacer("/", "-", ":", "").Replace(filepath.ToSlash(filepath.Clean(repo))), "-")
	if !filepath.IsLocal(slug) || slug == "." {
		return "", nil
	}
	dir := home
	for _, part := range []string{".cursor", "projects", slug, "agent-transcripts"} {
		dir = filepath.Join(dir, part)
		if info, err := os.Lstat(dir); err != nil || !info.IsDir() || info.Mode()&os.ModeIrregular != 0 {
			return "", nil
		}
	}
	var files []transcriptFile
	_ = filepath.WalkDir(dir, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || !entry.Type().IsRegular() || !strings.HasSuffix(path, ".jsonl") {
			return nil
		}
		if info, err := entry.Info(); err == nil && info.Mode().IsRegular() {
			files = append(files, transcriptFile{
				path: path, identity: path, session: "cursor\x00" + path,
				size: info.Size(), modTime: info.ModTime(),
			})
		}
		return nil
	})
	return dir, files
}

// Keep command classification, path attribution and delivery order shared
// with the other readers. Never interpret a text message as a tool use.
func normalizeCursorTool(block *contentBlock) {
	switch block.Name {
	case "Shell":
		block.Name = "Bash"
	case "Read":
		if path, ok := block.Input["path"].(string); ok {
			block.Input["file_path"] = path
		}
	}
}

// The streaming form repeats the arguments at completion. The call ID
// makes this one timeline entry, with the result delivered only at completion.
func (s *fileScanner) consumeCursorCall(record transcriptRecord) {
	var calls map[string]struct {
		Args   map[string]any `json:"args"`
		Result struct {
			Success *struct {
				Stdout   string `json:"stdout"`
				Stderr   string `json:"stderr"`
				Content  string `json:"content"`
				ExitCode int    `json:"exitCode"`
			} `json:"success"`
			Error *struct {
				Message string `json:"message"`
			} `json:"error"`
		} `json:"result"`
	}
	if err := json.Unmarshal(record.ToolCall, &calls); err != nil || len(calls) != 1 {
		return
	}
	for kind, call := range calls {
		block := contentBlock{ID: record.CallID, Input: call.Args}
		switch kind {
		case "shellToolCall":
			block.Name = "Shell"
		case "readToolCall":
			block.Name = "Read"
		case "grepToolCall":
			block.Name = "Grep"
		case "globToolCall":
			block.Name = "Glob"
		}
		if call.Args != nil {
			normalizeCursorTool(&block)
			cwd, _ := call.Args["workingDirectory"].(string)
			if cwd == "" {
				cwd = record.Cwd
			}
			s.consumeToolUse(block, cwd)
		}
		if record.Subtype != "completed" {
			return
		}
		if failure := call.Result.Error; failure != nil {
			s.deliverResult(block.ID, failure.Message, true)
		} else if result := call.Result.Success; result != nil {
			text := result.Content
			if kind == "shellToolCall" {
				text = result.Stdout + result.Stderr
			}
			failed := result.ExitCode != 0 && result.ExitCode != ExitNoMatch && result.ExitCode != ExitAmbiguous
			s.deliverResult(block.ID, text, failed)
		}
	}
}
