package cli

import (
	"bytes"
	"os"
	"strings"
	"testing"
)

func TestVueTemplateCallers(t *testing.T) {
	engines := []string{"go"}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		engines = append(engines, "rust")
	}
	for _, engine := range engines {
		t.Run(engine, func(t *testing.T) {
			t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
			repo := t.TempDir()
			write(t, repo, "Child.vue", "<template><div/></template>\n")
			write(t, repo, "Portal.vue", "<template><span/></template>\n")
			write(t, repo, "Parent.vue", `<template>
  <portal/>
  <template #title>
    <child-card
      @save="saveDraft"/>
`+strings.Repeat("    <child-card/>\n", 11)+`  </template>
</template>
<script setup>
import ChildCard from './Child.vue'
import Portal from './Portal.vue'
function saveDraft() {}
</script>
`)
			for _, tc := range []struct{ name, kind, line string }{
				{"Child", "component", "4"},
				{"saveDraft", "function", "4"},
				{"Portal", "component", "2"},
			} {
				for _, verb := range []string{"neighbors", "impact"} {
					var out bytes.Buffer
					args := []string{verb, "--repo", repo, "--symbol", tc.name, "--kind", tc.kind, "--format", "text", "--profile", "full"}
					if verb == "neighbors" {
						args = append(args, "--direction", "in", "--relation", "CALLS")
					}
					if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args); err != nil {
						t.Fatal(err)
					}
					if tc.name == "Child" && !strings.Contains(out.String(), "+11 more call sites") {
						t.Errorf("%s missing render sites beyond the evidence cap:\n%s", verb, out.String())
					}
					if !strings.Contains(out.String(), "Parent (Parent.vue:"+tc.line) || (tc.name == "saveDraft" && !strings.Contains(out.String(), "Scan for unmodelled mentions")) {
						t.Errorf("%s %s caller, source line or warning missing:\n%s", verb, tc.name, out.String())
					}
				}
			}
		})
	}
}
