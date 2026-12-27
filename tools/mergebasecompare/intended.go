package main

import (
	"bufio"
	"bytes"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"unicode"
)

// intendedDir is the directory of intended removals, relative to the source
// root. Each change adds its own file there, so two changes never edit the
// same one.
const intendedDir = "tools/mergebasecompare/intended-removals"

// entry is one intended removal: a fixture, the profiles it covers, the
// record exactly as the summary prints it, and the reason.
//
//	<fixture> <profile[,profile...]|*> <kind> <key...> # <reason>
//
// For example
//
//	corpus/case-0001 fast,full relation CALLS Python:m.py:function:a -> Python:m.py:function:b # dynamic dispatch, never right
type entry struct {
	File     string // the list the entry came from, by base name
	Line     int
	Text     string // canonical form without the reason
	Fixture  string
	Profiles map[string]bool // nil means every profile
	Record   string
	Reason   string
}

// covers reports whether the entry accepts a removal.
func (e entry) covers(c change) bool {
	return e.Fixture == c.Fixture && e.Record == c.Record && (e.Profiles == nil || e.Profiles[c.Profile])
}

// readEntries reads intended removals from a list, or from every *.txt list
// in a directory in name order; a missing path has none.
func readEntries(path string) ([]entry, error) {
	if path == "" {
		return nil, nil
	}
	info, err := os.Stat(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, nil
	}
	if err != nil {
		return nil, err
	}
	files := []string{path}
	if info.IsDir() {
		if files, err = filepath.Glob(filepath.Join(path, "*.txt")); err != nil {
			return nil, err
		}
		sort.Strings(files)
	}
	var out []entry
	for _, file := range files {
		data, err := os.ReadFile(file)
		if err != nil {
			return nil, err
		}
		entries, err := parseEntries(data)
		if err != nil {
			return nil, fmt.Errorf("%s: %w", file, err)
		}
		for i := range entries {
			entries[i].File = filepath.Base(file)
		}
		out = append(out, entries...)
	}
	return out, nil
}

func parseEntries(data []byte) ([]entry, error) {
	var out []entry
	sc := bufio.NewScanner(bytes.NewReader(data))
	n := 0
	for sc.Scan() {
		n++
		line := strings.TrimSpace(sc.Text())
		if line == "" || strings.HasPrefix(line, "#") {
			continue
		}
		tokens, reason, err := splitEntry(line)
		if err != nil {
			return nil, fmt.Errorf("line %d: %w", n, err)
		}
		if reason == "" {
			return nil, fmt.Errorf("line %d: no reason; end the line with \"# <why this record is meant to go>\"", n)
		}
		if len(tokens) < 4 {
			return nil, fmt.Errorf("line %d: want <fixture> <profiles|*> <kind> <key...> # <reason>", n)
		}
		e := entry{Line: n, Fixture: tokens[0], Reason: reason}
		if tokens[1] != "*" {
			e.Profiles = map[string]bool{}
			for _, p := range strings.Split(tokens[1], ",") {
				if _, ok := profileOrder[p]; !ok {
					return nil, fmt.Errorf("line %d: unknown profile %q (want syntax-only, fast, full or *)", n, p)
				}
				e.Profiles[p] = true
			}
		}
		switch tokens[2] {
		case "symbol", "relation", "file", "external":
		default:
			return nil, fmt.Errorf("line %d: unknown record kind %q", n, tokens[2])
		}
		if tokens[2] == "relation" && (len(tokens) != 7 || tokens[5] != "->") {
			return nil, fmt.Errorf("line %d: a relation reads relation <TYPE> <from> -> <to>", n)
		}
		if tokens[2] != "relation" && len(tokens) != 4 {
			return nil, fmt.Errorf("line %d: a %s reads %s <id>", n, tokens[2], tokens[2])
		}
		quoted := make([]string, 0, len(tokens)-2)
		for i, t := range tokens[2:] {
			if tokens[2] == "relation" && i == 3 {
				quoted = append(quoted, t)
				continue
			}
			quoted = append(quoted, quoteToken(t))
		}
		e.Record = strings.Join(quoted, " ")
		e.Text = quoteToken(e.Fixture) + " " + tokens[1] + " " + e.Record
		out = append(out, e)
	}
	return out, sc.Err()
}

// splitEntry splits a line into tokens, bare or Go-quoted, up to the first
// unquoted "#", after which the rest is the reason.
func splitEntry(line string) ([]string, string, error) {
	var tokens []string
	rest := line
	for {
		rest = strings.TrimLeftFunc(rest, unicode.IsSpace)
		if rest == "" {
			return tokens, "", nil
		}
		switch rest[0] {
		case '#':
			return tokens, strings.TrimSpace(rest[1:]), nil
		case '"':
			q, err := strconv.QuotedPrefix(rest)
			if err != nil {
				return nil, "", fmt.Errorf("bad quoted token at %q", rest)
			}
			s, _ := strconv.Unquote(q)
			tokens = append(tokens, s)
			rest = rest[len(q):]
		default:
			end := strings.IndexFunc(rest, unicode.IsSpace)
			if end < 0 {
				end = len(rest)
			}
			tokens = append(tokens, rest[:end])
			rest = rest[end:]
		}
	}
}

// changeEntries returns the entries the change itself adds: those of the
// head's file that the merge base's file does not hold. Entries the merge
// base already holds were added by earlier changes and accept nothing here,
// so the file never accumulates standing permissions.
func changeEntries(base, head []entry) []entry {
	seen := map[string]int{}
	for _, e := range base {
		seen[e.Text+" # "+e.Reason]++
	}
	var out []entry
	for _, e := range head {
		k := e.Text + " # " + e.Reason
		if seen[k] > 0 {
			seen[k]--
			continue
		}
		out = append(out, e)
	}
	return out
}
