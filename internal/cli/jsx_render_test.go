package cli

import (
	"bytes"
	"os"
	"strings"
	"testing"
)

func TestJSXRenderCallersAndImpact(t *testing.T) {
	engines := []string{"go"}
	if os.Getenv("ENTIRE_GRAPH_RUST_BINARY") != "" {
		engines = append(engines, "rust")
	}
	for _, engine := range engines {
		for _, ext := range []string{".jsx", ".tsx"} {
			t.Run(engine+ext, func(t *testing.T) {
				t.Setenv("ENTIRE_GRAPH_ENGINE", engine)
				repo := t.TempDir()
				write(t, repo, "library"+ext, "export class Menu { static Entry() { return null } }\n")
				write(t, repo, "App"+ext, "import * as UI from './library'\nfunction App() {\n  return <><UI.Menu.Entry/>"+strings.Repeat("<Child/>\n", 12)+"</>\n}\nfunction Child() { return null }\n")
				for _, symbol := range []string{"Child", "Entry"} {
					for _, verb := range []string{"neighbors", "impact"} {
						var out bytes.Buffer
						args := []string{verb, "--repo", repo, "--symbol", symbol, "--format", "text", "--profile", "full"}
						if verb == "neighbors" {
							args = append(args, "--direction", "in", "--relation", "CALLS")
						}
						err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo}, Stdout: &out}, args)
						if err != nil {
							t.Fatal(err)
						}
						if symbol == "Child" && !strings.Contains(out.String(), "+11 more call sites") {
							t.Errorf("%s missing render sites beyond the evidence cap:\n%s", verb, out.String())
						}
						if !strings.Contains(out.String(), "App (App"+ext+":3") {
							t.Errorf("%s missing rendering parent and opening line for %s:\n%s", verb, symbol, out.String())
						}
					}
				}
			})
		}
	}
}
