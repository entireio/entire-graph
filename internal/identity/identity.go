// Package identity reads the parser identity revisions: one per language and
// one core revision, each in its own file under revisions/. These files are
// the only source of truth. The Go host embeds them, and the Rust engine reads
// the same files when it is built (rust/graph-core/build.rs), so no change has
// to edit a shared line and no copy has to be kept equal by hand.
//
// A language revision changes when a correction in that language's extractor
// re-keys its symbols. The core revision changes when shared reading,
// encodings, language routing, resolution shared by several languages or the
// symbol id scheme re-keys symbols. A language without a file of its own is
// covered by the core revision. AGENTS.md states the rule.
//
// Revision is the single opaque identity revision that `graph version --json`,
// the stream header and the diff envelope report. It is derived from every
// value here, so it changes whenever any of them changes.
package identity

import (
	"bufio"
	"bytes"
	"crypto/sha256"
	"embed"
	"encoding/hex"
	"fmt"
	"io/fs"
	"path"
	"sort"
	"strings"
	"sync"
)

//go:embed revisions
var files embed.FS

// Revisions is one set of identity revisions.
type Revisions struct {
	// Core is the core revision, a decimal counter.
	Core string
	// Languages maps a language name, as file records report it, to its revision.
	Languages map[string]string
}

var (
	mu      sync.RWMutex
	current Revisions
	derived string
)

func init() {
	revisions, err := Parse(files)
	if err != nil {
		panic(err)
	}
	set(revisions)
}

func set(r Revisions) {
	mu.Lock()
	defer mu.Unlock()
	current = r.clone()
	derived = r.Derive()
}

func (r Revisions) clone() Revisions {
	languages := make(map[string]string, len(r.Languages))
	for language, revision := range r.Languages {
		languages[language] = revision
	}
	return Revisions{Core: r.Core, Languages: languages}
}

// Current returns a copy of this build's revisions.
func Current() Revisions {
	mu.RLock()
	defer mu.RUnlock()
	return current.clone()
}

// Core returns the core revision.
func Core() string {
	mu.RLock()
	defer mu.RUnlock()
	return current.Core
}

// Language returns the revision of a language and whether it has its own.
// A language without one is covered by the core revision alone.
func Language(language string) (string, bool) {
	mu.RLock()
	defer mu.RUnlock()
	revision, ok := current.Languages[language]
	return revision, ok
}

// Revision returns the opaque identity revision derived from every value.
func Revision() string {
	mu.RLock()
	defer mu.RUnlock()
	return derived
}

// SetForTest replaces this process's revisions until the returned function
// restores them. Tests use it to bump one revision without a rebuild.
// Production code never calls it.
func SetForTest(r Revisions) (restore func()) {
	previous := Current()
	set(r)
	return func() { set(previous) }
}

// Derive returns the opaque identity revision: the core revision, a dash and
// 16 hex digits of a SHA-256 over the core revision and every language name
// and revision in byte order of the names. The Rust engine derives the same
// string (rust/graph-core/src/identity.rs); testdata/derive.txt holds a
// vector both sides check.
func (r Revisions) Derive() string {
	h := sha256.New()
	fmt.Fprintf(h, "core\x00%s\n", r.Core)
	names := make([]string, 0, len(r.Languages))
	for name := range r.Languages {
		names = append(names, name)
	}
	sort.Strings(names)
	for _, name := range names {
		fmt.Fprintf(h, "%s\x00%s\n", name, r.Languages[name])
	}
	return r.Core + "-" + hex.EncodeToString(h.Sum(nil))[:16]
}

// Parse reads revisions/core and revisions/languages/* from fsys.
func Parse(fsys fs.FS) (Revisions, error) {
	core, err := fs.ReadFile(fsys, "revisions/core")
	if err != nil {
		return Revisions{}, err
	}
	fields, err := parseFile("revisions/core", core)
	if err != nil {
		return Revisions{}, err
	}
	r := Revisions{Core: fields["revision"], Languages: map[string]string{}}
	if err := validRevision("revisions/core", r.Core); err != nil {
		return Revisions{}, err
	}
	entries, err := fs.ReadDir(fsys, "revisions/languages")
	if err != nil {
		return Revisions{}, err
	}
	for _, entry := range entries {
		name := path.Join("revisions/languages", entry.Name())
		if entry.IsDir() {
			return Revisions{}, fmt.Errorf("%s: unexpected directory", name)
		}
		data, err := fs.ReadFile(fsys, name)
		if err != nil {
			return Revisions{}, err
		}
		fields, err := parseFile(name, data)
		if err != nil {
			return Revisions{}, err
		}
		language, revision := fields["language"], fields["revision"]
		if language == "" {
			return Revisions{}, fmt.Errorf("%s: no language", name)
		}
		if Slug(language) != entry.Name() {
			return Revisions{}, fmt.Errorf("%s: file for language %q must be named %q", name, language, Slug(language))
		}
		if err := validRevision(name, revision); err != nil {
			return Revisions{}, err
		}
		if _, ok := r.Languages[language]; ok {
			return Revisions{}, fmt.Errorf("%s: language %q listed twice", name, language)
		}
		r.Languages[language] = revision
	}
	return r, nil
}

// parseFile reads `key: value` lines. Blank lines and lines starting with #
// are ignored. Only the keys language and revision are allowed.
func parseFile(name string, data []byte) (map[string]string, error) {
	fields := map[string]string{}
	scanner := bufio.NewScanner(bytes.NewReader(data))
	for line := 1; scanner.Scan(); line++ {
		text := strings.TrimSpace(scanner.Text())
		if text == "" || strings.HasPrefix(text, "#") {
			continue
		}
		key, value, ok := strings.Cut(text, ":")
		key, value = strings.TrimSpace(key), strings.TrimSpace(value)
		if !ok || (key != "language" && key != "revision") {
			return nil, fmt.Errorf("%s:%d: want `language: <name>` or `revision: <counter>`", name, line)
		}
		if _, ok := fields[key]; ok {
			return nil, fmt.Errorf("%s:%d: %s given twice", name, line, key)
		}
		fields[key] = value
	}
	return fields, scanner.Err()
}

// validRevision accepts a canonical decimal counter from 1 to 999999999:
// cache directory names carry the core revision and are ordered by it.
func validRevision(name, revision string) error {
	if revision == "" || len(revision) > 9 || revision[0] == '0' {
		return fmt.Errorf("%s: revision %q is not a decimal counter", name, revision)
	}
	for i := 0; i < len(revision); i++ {
		if revision[i] < '0' || revision[i] > '9' {
			return fmt.Errorf("%s: revision %q is not a decimal counter", name, revision)
		}
	}
	return nil
}

// Slug is the file name of a language's revision file: the name in lower
// case, with + as p, # as sharp and every other run of characters outside
// a-z and 0-9 as one dash.
func Slug(language string) string {
	var b strings.Builder
	dash := false
	for _, c := range strings.ToLower(language) {
		var part string
		switch {
		case c >= 'a' && c <= 'z', c >= '0' && c <= '9':
			part = string(c)
		case c == '+':
			part = "p"
		case c == '#':
			part = "sharp"
		default:
			dash = b.Len() > 0
			continue
		}
		if dash {
			b.WriteByte('-')
			dash = false
		}
		b.WriteString(part)
	}
	return b.String()
}
