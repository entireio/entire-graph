// Package corpus stores the fixture corpus that internal/corpus/corpus_test.go
// replays against the graph provider.
//
// A fixture is a few files that exercise one behaviour of the graph. Storing
// each one as a directory in this repository is not possible: fixtures carry
// their own .gitignore and .graphignore files (which Git and Graph would apply
// to this repository), file names that Windows cannot create, files that are not
// UTF-8, and code that would otherwise turn up in searches of this repository.
// Each fixture is therefore one archive file, read and written by this package.
//
// The archive format is line-oriented and byte-exact:
//
//	fixture-archive v1
//	file "src/app.py" 21
//	def main():
//	    pass
//
//	file "data/latin1.py" 9 base64
//	IyBjYWbpCg==
//
// After the first line, every entry starts with a header line naming a
// Go-quoted, slash-separated relative path and the content's length in bytes.
// Plain content follows as exactly that many bytes plus one newline. Content
// marked base64 follows as standard base64 lines of at most 76 characters and
// ends at the first line containing a space or at the end of the archive. The
// writer chooses base64 for anything that is not plain UTF-8 text without
// carriage returns or NUL bytes, and for private-key markers that secret
// scanners would flag.
package corpus

import (
	"bytes"
	"encoding/base64"
	"fmt"
	"os"
	"path"
	"path/filepath"
	"sort"
	"strconv"
	"strings"
	"unicode/utf8"
)

const archiveMagic = "fixture-archive v1\n"

// File is one file of a fixture: a slash-separated path relative to the
// fixture root, and its exact content.
type File struct {
	Path string
	Data []byte
}

// Parse decodes an archive written by Format.
func Parse(data []byte) ([]File, error) {
	rest, ok := bytes.CutPrefix(data, []byte(archiveMagic))
	if !ok {
		return nil, fmt.Errorf("not a fixture archive: missing %q header", strings.TrimSpace(archiveMagic))
	}
	var files []File
	seen := map[string]bool{}
	for len(rest) > 0 {
		line, after, found := bytes.Cut(rest, []byte("\n"))
		if !found {
			return nil, fmt.Errorf("entry header %q has no newline", line)
		}
		rest = after
		name, size, encoded, err := parseHeader(string(line))
		if err != nil {
			return nil, err
		}
		if seen[name] {
			return nil, fmt.Errorf("duplicate entry %q", name)
		}
		seen[name] = true
		var content []byte
		if encoded {
			var text strings.Builder
			for len(rest) > 0 {
				next, after, _ := bytes.Cut(rest, []byte("\n"))
				if bytes.ContainsRune(next, ' ') {
					break
				}
				text.Write(next)
				rest = after
			}
			content, err = base64.StdEncoding.DecodeString(text.String())
			if err != nil {
				return nil, fmt.Errorf("entry %q: %w", name, err)
			}
			if len(content) != size {
				return nil, fmt.Errorf("entry %q: decoded %d bytes, header says %d", name, len(content), size)
			}
		} else {
			if len(rest) < size+1 || rest[size] != '\n' {
				return nil, fmt.Errorf("entry %q: content shorter than %d bytes or not followed by a newline", name, size)
			}
			content = rest[:size:size]
			rest = rest[size+1:]
		}
		files = append(files, File{Path: name, Data: content})
	}
	return files, nil
}

func parseHeader(line string) (name string, size int, encoded bool, err error) {
	quoted, ok := strings.CutPrefix(line, "file ")
	if !ok {
		return "", 0, false, fmt.Errorf("entry header %q does not start with \"file \"", line)
	}
	prefix, err := strconv.QuotedPrefix(quoted)
	if err != nil {
		return "", 0, false, fmt.Errorf("entry header %q: %w", line, err)
	}
	name, err = strconv.Unquote(prefix)
	if err != nil {
		return "", 0, false, fmt.Errorf("entry header %q: %w", line, err)
	}
	if err := validPath(name); err != nil {
		return "", 0, false, err
	}
	fields := strings.Fields(quoted[len(prefix):])
	if len(fields) == 0 || len(fields) > 2 || (len(fields) == 2 && fields[1] != "base64") {
		return "", 0, false, fmt.Errorf("entry header %q: want a byte count and an optional base64", line)
	}
	size, err = strconv.Atoi(fields[0])
	if err != nil || size < 0 {
		return "", 0, false, fmt.Errorf("entry header %q: bad byte count", line)
	}
	return name, size, len(fields) == 2, nil
}

// validPath refuses any path that could escape the fixture root on
// extraction.
func validPath(name string) error {
	if name == "" || strings.HasPrefix(name, "/") || strings.Contains(name, "\\") || strings.ContainsRune(name, 0) {
		return fmt.Errorf("entry path %q is not a relative slash-separated path", name)
	}
	for _, part := range strings.Split(name, "/") {
		// Case-insensitive file systems would map .GIT onto .git.
		if part == "" || part == "." || part == ".." || strings.EqualFold(part, ".git") {
			return fmt.Errorf("entry path %q has an empty, dot, dot-dot or .git segment", name)
		}
	}
	return nil
}

// Format encodes files as an archive, sorted by path.
func Format(files []File) ([]byte, error) {
	sorted := append([]File(nil), files...)
	sort.Slice(sorted, func(i, j int) bool { return sorted[i].Path < sorted[j].Path })
	var out bytes.Buffer
	out.WriteString(archiveMagic)
	for i, file := range sorted {
		if err := validPath(file.Path); err != nil {
			return nil, err
		}
		if i > 0 && sorted[i-1].Path == file.Path {
			return nil, fmt.Errorf("duplicate entry %q", file.Path)
		}
		fmt.Fprintf(&out, "file %s %d", strconv.Quote(file.Path), len(file.Data))
		if plainText(file.Data) {
			out.WriteByte('\n')
			out.Write(file.Data)
			out.WriteByte('\n')
			continue
		}
		out.WriteString(" base64\n")
		encoded := base64.StdEncoding.EncodeToString(file.Data)
		for len(encoded) > 76 {
			out.WriteString(encoded[:76])
			out.WriteByte('\n')
			encoded = encoded[76:]
		}
		if encoded != "" {
			out.WriteString(encoded)
			out.WriteByte('\n')
		}
	}
	return out.Bytes(), nil
}

func plainText(data []byte) bool {
	return utf8.Valid(data) &&
		!bytes.ContainsAny(data, "\r\x00") &&
		!bytes.Contains(data, []byte("PRIVATE KEY-----"))
}

// ReadDir collects the regular files below dir as archive entries, skipping
// any .git directory.
func ReadDir(dir string) ([]File, error) {
	var files []File
	err := filepath.WalkDir(dir, func(p string, d os.DirEntry, err error) error {
		if err != nil {
			return err
		}
		if d.IsDir() {
			if d.Name() == ".git" {
				return filepath.SkipDir
			}
			return nil
		}
		if !d.Type().IsRegular() {
			return fmt.Errorf("%s is not a regular file", p)
		}
		rel, err := filepath.Rel(dir, p)
		if err != nil {
			return err
		}
		data, err := os.ReadFile(p)
		if err != nil {
			return err
		}
		files = append(files, File{Path: filepath.ToSlash(rel), Data: data})
		return nil
	})
	return files, err
}

// WriteDir materializes files below dir.
func WriteDir(dir string, files []File) error {
	for _, file := range files {
		if err := validPath(file.Path); err != nil {
			return err
		}
		target := filepath.Join(dir, filepath.FromSlash(path.Clean(file.Path)))
		if err := os.MkdirAll(filepath.Dir(target), 0o755); err != nil {
			return err
		}
		if err := os.WriteFile(target, file.Data, 0o644); err != nil {
			return err
		}
	}
	return nil
}
