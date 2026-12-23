package sem

import (
	"context"
	"encoding/json"
	"path"
	"strings"
)

// visitTSConfigInputs sends the tsconfig and jsconfig files the Rust engine
// can consult for these JavaScript and TypeScript sources: the root configs,
// the configs in each ancestor folder, and every config those extend or
// reference. A selective inventory can leave them out even though they decide
// which aliases apply. Every path is read, so worktree verification also
// checks the configs that are absent.
func visitTSConfigInputs(ctx context.Context, sources []string, read contentReader, send func(string, string) error) error {
	stack := []string{"jsconfig.json", "tsconfig.json"}
	dirs := map[string]bool{".": true}
	for _, source := range sources {
		for dir := path.Dir(source); !dirs[dir]; dir = path.Dir(dir) {
			dirs[dir] = true
			stack = append(stack, path.Join(dir, "jsconfig.json"), path.Join(dir, "tsconfig.json"))
		}
	}
	seen := map[string]bool{}
	for len(stack) > 0 {
		if err := ctx.Err(); err != nil {
			return err
		}
		next := stack[len(stack)-1]
		stack = stack[:len(stack)-1]
		if seen[next] {
			continue
		}
		seen[next] = true
		content, ok := read(next)
		if !ok {
			// A dotted name such as tsconfig.base can omit .json.
			if !strings.HasSuffix(next, ".json") {
				stack = append(stack, next+".json")
			}
			continue
		}
		if err := send(next, content); err != nil {
			return err
		}
		var cfg struct {
			Extends    any `json:"extends"`
			References []struct {
				Path string `json:"path"`
			} `json:"references"`
		}
		if json.Unmarshal([]byte(stripJSONC(content)), &cfg) != nil {
			continue
		}
		parents, ok := cfg.Extends.([]any)
		if !ok {
			parents = []any{cfg.Extends}
		}
		for _, parent := range parents {
			spec, _ := parent.(string)
			if resolved, ok := resolveTSConfigExtendsPath(next, spec); ok {
				stack = append(stack, resolved)
			}
		}
		for _, reference := range cfg.References {
			target := path.Clean(path.Join(path.Dir(next), strings.TrimSpace(reference.Path)))
			if reference.Path == "" || strings.HasPrefix(reference.Path, "/") || target == ".." || strings.HasPrefix(target, "../") {
				continue
			}
			if strings.HasSuffix(target, ".json") {
				stack = append(stack, target)
			} else {
				stack = append(stack, path.Join(target, "tsconfig.json"))
			}
		}
	}
	return ctx.Err()
}

// stripJSONC removes comments and trailing commas outside strings, the
// extensions TypeScript accepts in its configs. Line breaks are kept. An
// unterminated block comment is kept so that decoding fails.
func stripJSONC(content string) string {
	content = strings.TrimPrefix(content, "\ufeff")
	out := make([]byte, 0, len(content))
	for i := 0; i < len(content); i++ {
		ch := content[i]
		switch {
		case ch == '"':
			start := i
			for i++; i < len(content) && content[i] != '"'; i++ {
				if content[i] == '\\' {
					i++
				}
			}
			out = append(out, content[start:min(i+1, len(content))]...)
		case ch == '/' && i+1 < len(content) && content[i+1] == '/':
			for i+1 < len(content) && content[i+1] != '\n' {
				i++
			}
		case ch == '/' && i+1 < len(content) && content[i+1] == '*':
			end := strings.Index(content[i+2:], "*/")
			if end < 0 {
				return string(append(out, content[i:]...))
			}
			out = append(out, strings.Repeat("\n", strings.Count(content[i:i+2+end], "\n"))...)
			i += end + 3
		case ch == '}' || ch == ']':
			end := len(out)
			for end > 0 && strings.IndexByte(" \t\r\n", out[end-1]) >= 0 {
				end--
			}
			if end > 0 && out[end-1] == ',' {
				out[end-1] = ' '
			}
			out = append(out, ch)
		default:
			out = append(out, ch)
		}
	}
	return string(out)
}
