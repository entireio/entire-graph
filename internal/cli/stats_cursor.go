package cli

import (
	"bytes"
	"encoding/json"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"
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

// Preserve the exact spelling before trying the punctuation-folded form.
// Cursor omits the drive colon and leading separators. Use one directory
// only, and never follow a link inside the transcript store.
func cursorTranscriptDir(home, repo string) string {
	// A colon inside a Unix path is part of the checkout's identity.
	volume := filepath.VolumeName(repo)
	slugs := sessionSlugCandidates(strings.TrimSuffix(volume, ":") + repo[len(volume):])
candidate:
	for _, slug := range slices.Backward(slugs) {
		slug = strings.TrimLeft(slug, "-")
		if !filepath.IsLocal(slug) || slug == "." {
			continue
		}
		dir := home
		for _, part := range []string{".cursor", "projects", slug, "agent-transcripts"} {
			dir = filepath.Join(dir, part)
			if info, err := os.Lstat(dir); err != nil || !info.IsDir() || info.Mode()&os.ModeIrregular != 0 {
				continue candidate
			}
		}
		return dir
	}
	return ""
}

// Each Cursor file is its own session, so pruning by mtime here needs no
// replay or subagent grouping. Keep old paths for cache retention.
func cursorTranscripts(repo string, cutoff time.Time) (dir string, files, pruned []transcriptFile) {
	home, err := os.UserHomeDir()
	if err != nil || !filepath.IsAbs(home) || !filepath.IsAbs(repo) || remoteVolume(home) || remoteVolume(repo) {
		return "", nil, nil
	}
	repo = filepath.Clean(repo)
	dir = cursorTranscriptDir(home, repo)
	if dir == "" {
		if resolved, err := filepath.EvalSymlinks(repo); err == nil && resolved != repo && !remoteVolume(resolved) {
			dir = cursorTranscriptDir(home, resolved)
		}
	}
	if dir == "" {
		return "", nil, nil
	}
	_ = filepath.WalkDir(dir, func(path string, entry fs.DirEntry, err error) error {
		if err != nil || !entry.Type().IsRegular() || !strings.HasSuffix(path, ".jsonl") {
			return nil
		}
		if info, err := entry.Info(); err == nil && info.Mode().IsRegular() {
			file := transcriptFile{
				path: path, identity: path, session: "cursor\x00" + path,
				size: info.Size(), modTime: info.ModTime(),
			}
			if !cutoff.IsZero() && file.modTime.Before(cutoff) {
				pruned = append(pruned, file)
			} else {
				files = append(files, file)
			}
		}
		return nil
	})
	return dir, files, pruned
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
