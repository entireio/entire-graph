package main

import (
	"bytes"
	"crypto/sha256"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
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

// Both parsers are regenerated from local sources without a fetch.
func refreshRattle(dir string, grammars []Grammar) error {
	version, err := rattlePins(dir, grammars)
	if err != nil {
		return err
	}
	v, err := exec.Command("tree-sitter", "--version").Output()
	if err != nil || !matchesRattleCLI(string(v), version) {
		return fmt.Errorf("Rattle requires tree-sitter %s on PATH", version)
	}
	tmp, err := os.MkdirTemp("", "rattle-grammar-")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)
	for _, name := range []string{"rattle", "rattle/antt"} {
		root := filepath.Join(dir, name)
		out := filepath.Join(tmp, name)
		cmd := exec.Command("tree-sitter", "generate", "--abi", fmt.Sprint(maxABI), "--output", out, filepath.Join(root, "source", "grammar.js"))
		cmd.Stdout, cmd.Stderr = os.Stdout, os.Stderr
		if err := cmd.Run(); err != nil {
			return err
		}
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
