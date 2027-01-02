package sem

import "strings"

const similarThreshold = 0.82

// Minified/bundled detection. A single overlong line is not enough to condemn a
// file: real source occasionally embeds a giant one-line data literal (e.g. the
// unicode range tables in microsoft/TypeScript's src/compiler/scanner.ts, ~3,500
// ordinary lines plus three >5KB array literals). A file is treated as
// minified/bundled only when overlong lines dominate its bytes: minified assets
// pack (nearly) the whole program onto a few lines of tens of thousands of
// characters, so almost all of their bytes live on overlong lines, while real
// source keeps the bulk of its bytes on ordinary short lines.
//
// Calibrated on the TypeScript repo: real-source files with embedded data lines
// measure at most ~25% of bytes on overlong lines (scanner.ts: 11%), while
// genuinely one-line/bundle-shaped files measure >86%.
const (
	// maxMinifiedLineLen: lines longer than this (in bytes) count as overlong.
	maxMinifiedLineLen = 5000
	// minMinifiedOverlongByteFraction: flag a file as minified only when at least
	// this fraction of its bytes live on overlong lines.
	minMinifiedOverlongByteFraction = 0.7
)

// A view can contain a bundled stylesheet without itself being minified.
// Keep this host check aligned with the Blade backend. The normal source
// byte limit has already been applied before calling this function.
func bladeStyleOnly(language, source string) bool {
	if language != "Blade" {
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

// looksMinified reports whether content appears to be a minified/bundled asset
// rather than hand-written source, scanning once and comparing the bytes held
// by overlong lines against the total size.
func looksMinified(content string) bool {
	if len(content) == 0 {
		return false
	}
	overlong, cur := 0, 0
	for i := 0; i < len(content); i++ {
		if content[i] == '\n' {
			if cur > maxMinifiedLineLen {
				overlong += cur
			}
			cur = 0
		} else {
			cur++
		}
	}
	if cur > maxMinifiedLineLen {
		overlong += cur
	}
	return float64(overlong) >= minMinifiedOverlongByteFraction*float64(len(content))
}
