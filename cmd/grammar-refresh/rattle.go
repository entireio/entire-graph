package main

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
)

// Check the extension and embedded grammar together. Generated parsers share
// one CLI, and the base grammar must still correspond to the Rust entry.
func rattlePins(dir string, grammars []Grammar) (string, error) {
	var rust, rattle, antt Grammar
	for _, g := range grammars {
		switch g.Language {
		case "rust":
			rust = g
		case "rattle":
			rattle = g
		case "rattle/antt":
			antt = g
		}
	}
	for _, g := range []Grammar{rattle, antt} {
		if g.LocalBuild == nil || g.Revision == "" || g.ABI != maxABI || g.LocalBuild.TreeSitterCLI == "" {
			return "", fmt.Errorf("missing or incompatible Rattle or AnTT grammar pin")
		}
	}
	build := rattle.LocalBuild
	if build.TreeSitterCLI != antt.LocalBuild.TreeSitterCLI {
		return "", fmt.Errorf("Rattle and AnTT must use the same tree-sitter CLI")
	}
	data, err := os.ReadFile(filepath.Join(dir, "rattle", "source", "vendor", "tree-sitter-rust", "grammar.js"))
	if err != nil {
		return "", err
	}
	digest := sha256.Sum256(bytes.ReplaceAll(data, []byte("\r\n"), []byte("\n")))
	if rust.Revision == "" || build.RustRevision != rust.Revision || build.RustGrammarSHA256 != fmt.Sprintf("%x", digest) {
		return "", fmt.Errorf("update Rattle's vendored Rust base to match the Rust pin")
	}
	return build.TreeSitterCLI, nil
}

func matchesRattleCLI(output, version string) bool {
	fields := strings.Fields(output)
	return len(fields) >= 2 && fields[0] == "tree-sitter" && fields[1] == version
}

// Both parsers use the same pinned CLI and vendored grammar sources.
func refreshRattle(dir string, grammars []Grammar) error {
	version, err := rattlePins(dir, grammars)
	if err != nil {
		return err
	}
	if err := findNPX(); err != nil {
		return err
	}
	dir, err = filepath.Abs(dir)
	if err != nil {
		return err
	}
	tmp, err := os.MkdirTemp("", "rattle-grammar-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	v, err := npx(tmp, "tree-sitter-cli@"+version, "--version")
	if err != nil {
		return fmt.Errorf("tree-sitter-cli@%s --version: %w", version, err)
	}
	if !matchesRattleCLI(v, version) {
		return fmt.Errorf("expected tree-sitter %s, got %q", version, v)
	}
	names := []string{"rattle", "rattle/antt"}
	for _, name := range names {
		source := filepath.Join(dir, name, "source", "grammar.js")
		args := append(slices.Clone(defaultGenerateArgs), "--output", filepath.Join(tmp, name), source)
		if err := generate(tmp, version, args); err != nil {
			return fmt.Errorf("%s: %w", name, err)
		}
	}
	for _, name := range names {
		root := filepath.Join(dir, name)
		out := filepath.Join(tmp, name)
		for _, file := range []string{"parser.c", "tree_sitter/alloc.h", "tree_sitter/array.h", "tree_sitter/parser.h"} {
			data, err := os.ReadFile(filepath.Join(out, file))
			if err != nil {
				return err
			}
			dest := filepath.Join(root, file)
			if err := os.MkdirAll(filepath.Dir(dest), 0755); err != nil {
				return err
			}
			if err := os.WriteFile(dest, data, 0644); err != nil {
				return err
			}
		}
	}
	return nil
}
