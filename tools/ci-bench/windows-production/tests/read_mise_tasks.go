//go:build ignore

// Read the task definitions for test_go_test_tiers.py with the CLI tests'
// TOML decoder. Python 3.9 has no built-in TOML reader.
package main

import (
	"encoding/json"
	"log"
	"os"

	toml "github.com/pelletier/go-toml/v2"
)

func main() {
	raw, err := os.ReadFile("mise.toml")
	if err != nil {
		log.Fatal(err)
	}
	var cfg struct {
		Tasks map[string]any `toml:"tasks"`
	}
	if err := toml.Unmarshal(raw, &cfg); err != nil {
		log.Fatal("parse mise.toml: ", err)
	}
	if err := json.NewEncoder(os.Stdout).Encode(cfg.Tasks); err != nil {
		log.Fatal(err)
	}
}
