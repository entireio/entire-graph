package cli

import (
	"encoding/json"
	"strings"
	"testing"
)

const helmTemplate = `{{- if .Values.enabled }}
apiVersion: apps/v1
kind: Deployment
metadata:
  name: {{ include "chart.fullname" . }}
spec:
  template:
    spec:
      containers:
        - name: web
          image: "{{ .Values.image }}"
{{- end }}
`

const plainManifest = `apiVersion: apps/v1
kind: Deployment
metadata:
  name: web
spec:
  template:
    spec:
      containers:
        - name: web
          image: nginx:1
`

// A Helm chart template is not YAML until rendered. Health lists it as an
// intentional skip with its reason, the graph names nothing after one of its
// expressions, and the plain manifest beside it is read as before.
func TestHealthListsHelmTemplateAsIntentionalSkip(t *testing.T) {
	repo := t.TempDir()
	git(t, repo, "init")
	git(t, repo, "config", "user.name", "Entire Graph Test")
	git(t, repo, "config", "user.email", "graph@example.com")
	write(t, repo, "a.ts", "export function a() { return 1; }\n")
	write(t, repo, "chart/Chart.yaml", "apiVersion: v2\nname: chart\nversion: 0.1.0\n")
	write(t, repo, "chart/templates/deployment.yaml", helmTemplate)
	write(t, repo, "plain/deployment.yaml", plainManifest)
	git(t, repo, "add", "-A")
	git(t, repo, "commit", "-m", "fixture")

	var r healthResponse
	if err := json.Unmarshal([]byte(runGraph(t, repo, "health", "--json")), &r); err != nil {
		t.Fatal(err)
	}
	const template = "chart/templates/deployment.yaml"
	if c, ok := r.Categories["E_TEMPLATE"]; !ok || !c.IntentionalSkip || c.Files != 1 {
		t.Fatalf("E_TEMPLATE category = %+v (present %v); categories %+v", c, ok, r.Categories)
	}
	if _, ok := r.Categories["E_PARSE_ERROR"]; ok {
		t.Fatalf("template still raised a parse error: %+v", r.PartialFailures)
	}
	if len(r.IntentionalSkips) != 1 || r.IntentionalSkips[0].FilePath != template {
		t.Fatalf("intentional skips = %+v", r.IntentionalSkips)
	}
	if r.SkippedPaths.ByReason["template"] != 1 || r.SkippedPaths.Total != 1 ||
		r.SkippedPaths.Paths[0].Path != template || r.SkippedPaths.Paths[0].Reason != "template" {
		t.Fatalf("skipped paths = %+v", r.SkippedPaths)
	}
	if r.Completeness.Health.Status != "ok" {
		t.Fatalf("health status = %q", r.Completeness.Health.Status)
	}
	text := runGraph(t, repo, "health")
	for _, line := range []string{
		"  Skipped paths: 1 (template: 1)",
		"  E_TEMPLATE: 1 diagnostics in 1 files; intentional skip: true",
		"  " + template + " (template): ",
	} {
		if !strings.Contains(text, line) {
			t.Fatalf("health text missing %q:\n%s", line, text)
		}
	}

	snapshot := runGraph(t, repo, "snapshot", "--repo", repo, "--format", "ndjson", "--no-network")
	var plain bool
	for _, line := range strings.Split(strings.TrimSpace(snapshot), "\n") {
		var record struct {
			RecordType    string `json:"record_type"`
			ID            string `json:"id"`
			QualifiedName string `json:"qualified_name"`
			ToID          string `json:"to_id"`
			FilePath      string `json:"file_path"`
		}
		if err := json.Unmarshal([]byte(line), &record); err != nil {
			t.Fatal(err)
		}
		switch record.RecordType {
		case "symbol", "relation", "external":
			if strings.Contains(record.ID+record.QualifiedName+record.ToID, "{{") {
				t.Errorf("record named with a template expression: %s", line)
			}
			if record.RecordType == "symbol" && record.FilePath == template {
				t.Errorf("skipped template has a symbol: %s", line)
			}
			if record.RecordType == "symbol" && record.FilePath == "plain/deployment.yaml" && record.QualifiedName == "Deployment.web" {
				plain = true
			}
		}
	}
	if !plain {
		t.Fatalf("plain manifest lost its resource:\n%s", snapshot)
	}
}
