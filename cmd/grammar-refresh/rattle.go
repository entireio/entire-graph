package main

import (
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

// Rattle extends the pinned Rust grammar locally. Its second parser only reads
// embedded AnTT terms. Neither input is fetched by the build or refresh.
func refreshRattle(dir string, grammars []Grammar) error {
	const version = "0.27.3"
	const rust = "77a3747266f4d621d0757825e6b11edcbf991ca5"
	pinned := false
	for _, g := range grammars {
		if g.Language == "rust" && g.Revision == rust {
			pinned = true
		}
	}
	if !pinned {
		return fmt.Errorf("update Rattle's vendored Rust base to match the Rust pin")
	}
	v, err := exec.Command("tree-sitter", "--version").Output()
	if err != nil || !strings.HasPrefix(string(v), "tree-sitter "+version+" ") {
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
