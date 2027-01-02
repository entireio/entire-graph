package sem

import "strings"

// Keep the parser and cache replay in agreement about sources that can
// carry private component or store declarations.
func mayHaveVueDeclarations(path, content string) bool {
	return isVuePath(path) || strings.Contains(content, "export") && (strings.Contains(content, "default") || strings.Contains(content, "defineStore") || strings.Contains(content, "vue") || strings.Contains(content, "pinia"))
}
