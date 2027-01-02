package sem

import "testing"

// TestBashFunctionsSurviveUnsupportedExpansions asserts end to end that
// function definitions adjacent to the two masked constructs still extract
// (python-build's can_use_homebrew was silently missing before the masks).
func TestBashFunctionsSurviveUnsupportedExpansions(t *testing.T) {
	source := `#!/usr/bin/env bash
parse_options() {
  index=1
  while option="${arg:$index:1}"; do
    index=$(($index+1))
  done
}

is_mac() {
  [ "${_S:=$(uname -s)}" = "Darwin" ] || return 1
  [ $# -eq 0 ] || [ "$(osx_version)" "$@" ]
}

can_use_homebrew() {
  is_mac -ge 1014 || return 1
}
`
	entities, language, _ := fixtureParser{}.ParseWithStatus("scripts/build-tool", source)
	if language != "Bash" {
		t.Fatalf("language = %q, want Bash", language)
	}
	names := map[string]bool{}
	for _, entity := range entities {
		if entity.Kind == "function" {
			names[entity.Name] = true
		}
	}
	for _, want := range []string{"parse_options", "is_mac", "can_use_homebrew"} {
		if !names[want] {
			t.Fatalf("missing function %q; got %v", want, names)
		}
	}
}

// `exec 3<>/dev/tcp/...` read-write fd redirections have no grammar production
// and were swallowing adjacent definitions (entire-api mise-tasks/dev/db).
func TestBashFdDuplexRedirectMasked(t *testing.T) {
	src := "#!/bin/bash\n" +
		"probe_port() {\n" +
		"  if (exec 3<>\"/dev/tcp/localhost/$1\") 2>/dev/null; then\n" +
		"    return 0\n" +
		"  fi\n" +
		"}\n"
	entities, _, status := fixtureParser{}.ParseWithStatus("preflight", src)
	if status.ParseError {
		t.Fatalf("unexpected parse error: %s", status.Detail)
	}
	found := false
	for _, e := range entities {
		if e.Name == "probe_port" {
			found = true
		}
	}
	if !found {
		t.Errorf("probe_port missing: %+v", entities)
	}
}

// Base-N arithmetic literals (`(( 10#$version <= 10#$max ))`) are rejected by
// the grammar; the `N#` prefix is masked (entire-api scripts/check-migration-order.sh).
func TestBashArithmeticBaseLiteralMasked(t *testing.T) {
	src := "#!/bin/bash\n" +
		"check() {\n" +
		"  if (( 10#$version <= 10#$max_base_version )); then\n" +
		"    return 1\n" +
		"  fi\n" +
		"}\n"
	entities, _, status := fixtureParser{}.ParseWithStatus("check.sh", src)
	if status.ParseError {
		t.Fatalf("unexpected parse error: %s", status.Detail)
	}
	found := false
	for _, e := range entities {
		if e.Name == "check" {
			found = true
		}
	}
	if !found {
		t.Errorf("check missing: %+v", entities)
	}
}
