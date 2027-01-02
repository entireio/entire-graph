package sem

import (
	"bytes"
	"context"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"time"

	"github.com/entireio/entire-graph/internal/commandlimit"
	"github.com/entireio/entire-graph/internal/identity"
)

// UnsupportedDialectCode reports a SQL file in a dialect that the new core can
// name but has no rules for, in place of the parse error its syntax causes.
const UnsupportedDialectCode = "E_UNSUPPORTED_DIALECT"

const nextEnv = "ENTIRE_GRAPH_NEXT"

// Treat invalid selections as uncached too. A cached result must never mask
// a routing error or substitute for running the selected backend.
func nextRequested() bool {
	route, err := nextRoute()
	return err != nil || route != ""
}

func nextRoute() (string, error) {
	route, err := identity.FamilyRoute(os.Getenv(nextEnv))
	if err != nil {
		return "", fmt.Errorf("%s: %w", nextEnv, err)
	}
	if route != "" && !RustEngineEnabled() {
		return "", fmt.Errorf("%s requires the Rust graph engine", nextEnv)
	}
	return route, nil
}

// Explicit indexes remain available to store/context, but in their own
// namespace per selected set. The stable route writes no additional bytes.
func writeNextRoute(writer io.Writer) error {
	route, err := nextRoute()
	if err != nil {
		return err
	}
	if route != "" {
		writeCacheKeyString(writer, "rust-next-families-v1", route)
	}
	return nil
}

// Resolve and validate the selection synchronously, before any repository work.
func selectedRustEngine() (path string, routed bool, err error) {
	route, err := nextRoute()
	if err != nil {
		return "", false, err
	}
	path, err = rustEnginePath()
	return path, route != "", err
}

func routedRustEnginePath(ctx context.Context) (string, error) {
	path, routed, err := selectedRustEngine()
	if err == nil && routed {
		if err := verifyFamilyRegistry(ctx, path); err != nil {
			return "", err
		}
	}
	return path, err
}

// An older standalone binary would silently ignore the environment switch.
// Require the same compiled registry before exchanging source or publishing
// records. Cache key derivation alone must never start a subprocess.
func verifyFamilyRegistry(ctx context.Context, path string) error {
	ctx, cancel := commandlimit.Bound(ctx, path, rustEngineProbeTimeout)
	defer cancel()
	var output bytes.Buffer
	cmd := rustCommand(ctx, path, "--next-families-v1")
	cmd.Raw.Stdout = &probeBuffer{buffer: &output}
	cmd.Raw.WaitDelay = time.Second
	if err := cmd.Run(); err != nil {
		if ctx.Err() != nil {
			return ctx.Err()
		}
		return fmt.Errorf("%s: cannot read family registry from %q: %w", nextEnv, path, err)
	}
	if output.String() != identity.FamilyManifest() {
		return fmt.Errorf("%s: family registry in %q differs from the host", nextEnv, path)
	}
	return nil
}

// nextSelected reports whether the new core owns a family on this route.
func nextSelected(family string) bool {
	route, err := nextRoute()
	return err == nil && (route == "all" || strings.Contains(","+route+",", ","+family+","))
}

// nextOracleExtensions are the suffixes of Oracle scripts that only the data
// family reads as SQL. Keep them aligned with language_for_path in
// rust/graph-core/src/next/input/mod.rs. An extension alias still decides any
// of them that is not built in.
var nextOracleExtensions = []string{".fnc", ".pck", ".pkb", ".pkg", ".pks", ".plb", ".pls", ".plsql", ".prc", ".tpb", ".tps", ".trg"}

func nextOracleSource(path string, rustEnabled func() bool) bool {
	return slices.Contains(nextOracleExtensions, strings.ToLower(filepath.Ext(path))) && rustEnabled() && nextSelected("data")
}

// oracleScriptWords start a statement or a SQL*Plus command. Keep them aligned
// with ORACLE_WORDS in rust/graph-core/src/next/input/mod.rs.
var oracleScriptWords = strings.Fields(`
	accept alter analyze associate audit begin break btitle call clear col column comment
	commit compute conn connect create declare def define delete desc describe drop exec
	execute exit explain flashback function grant insert lock merge noaudit package pro
	procedure prompt purge rem remark rename revoke rollback savepoint select set sho show
	shutdown spo spool start startup trigger truncate ttitle type undef undefine update
	variable whenever with
`)

// oracleScript reports whether the first bytes of a file can start an Oracle
// script. Its suffixes are also those of playlists, archives and programs, and
// such a file must not become SQL with a syntax error. A prefix that holds
// nothing but comments is no evidence against SQL.
func oracleScript(prefix string) bool {
	text := decodeSourcePrefix(prefix[:min(len(prefix), shebangSniffLimit)])
	if strings.Contains(text, "\x00") {
		return false
	}
	text = strings.TrimPrefix(text, "\ufeff")
	for {
		text = strings.TrimLeft(text, " \t\r\n\f")
		closing := ""
		switch {
		case text == "":
			return true
		case strings.HasPrefix(text, "--"):
			closing = "\n"
		case strings.HasPrefix(text, "/*"):
			text, closing = text[2:], "*/"
		}
		if closing == "" {
			break
		}
		_, rest, closed := strings.Cut(text, closing)
		if !closed {
			return true
		}
		text = rest
	}
	// A script to run, a substitution variable, a label, a template tag, or the
	// slash that runs the statement before it.
	if strings.ContainsRune("@&", rune(text[0])) || strings.HasPrefix(text, "<<") || strings.HasPrefix(text, "{{") ||
		strings.HasPrefix(text, "{%") || strings.HasPrefix(text, "/\n") || strings.HasPrefix(text, "/\r") {
		return true
	}
	end := 0
	for end < len(text) && (text[end]|0x20 >= 'a' && text[end]|0x20 <= 'z') {
		end++
	}
	return slices.Contains(oracleScriptWords, strings.ToLower(text[:end])) &&
		(end == len(text) || strings.IndexByte(" \t\r\n\f;\"(/-<", text[end]) >= 0)
}

// oracleSharedExtensions are more often those of installers and of wrapped
// code, which holds nothing to read. They need more than oracleScript to be
// SQL. Keep them aligned with oracle_source in the companion.
var oracleSharedExtensions = []string{".pkg", ".plb"}

// oracleSource is oracleScript for a file with this suffix.
func oracleSource(path, prefix string) bool {
	if !oracleScript(prefix) {
		return false
	}
	if !slices.Contains(oracleSharedExtensions, strings.ToLower(filepath.Ext(path))) {
		return true
	}
	text := strings.ToLower(decodeSourcePrefix(prefix[:min(len(prefix), shebangSniffLimit)]))
	for line := range strings.Lines(text) {
		if line = strings.TrimRight(line, " \t\r\n"); strings.HasSuffix(line, " wrapped") || line == "wrapped" {
			return false
		}
	}
	text = strings.TrimLeft(text, " \t\r\n\f\ufeff")
	return text == "" || strings.HasPrefix(text, "--") || strings.HasPrefix(text, "/*") || strings.Contains(text, "create ")
}

// languageForSource is languageForPathWithEngine for a file whose first bytes
// are known. One that only its Oracle suffix calls SQL, and whose content does
// not, is read as on any other route.
func languageForSource(path, prefix string, rustEnabled func() bool) (languageSpec, bool) {
	if nextOracleSource(path, rustEnabled) && !oracleSource(path, prefix) {
		return languageForStablePath(path, rustEnabled)
	}
	return languageForPathWithEngine(path, rustEnabled)
}

// A view can contain a bundled stylesheet without itself being minified.
// Keep this host check aligned with the Blade backend. The normal source
// byte limit has already been applied before calling this function.
func nextBladeStyleOnly(forRust bool, language, source string) bool {
	if !forRust || language != "Blade" || !nextSelected("php") {
		return false
	}
	inStyle, found := false, false
	for raw := range strings.SplitSeq(source, "\n") {
		line := strings.Trim(raw, " \t\r")
		if len(raw) > maxMinifiedLineLen {
			if !inStyle || strings.Contains(line, "<") {
				return false
			}
			found = true
		}
		switch line {
		case "<style>":
			if inStyle {
				return false
			}
			inStyle = true
		case "</style>":
			if !inStyle {
				return false
			}
			inStyle = false
		default:
			if inStyle && strings.Contains(line, "<") {
				return false
			}
		}
	}
	return found && !inStyle
}
