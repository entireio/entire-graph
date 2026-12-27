// Package redact keeps credential values and prompt-steering characters out
// of the source text that query output quotes.
//
// Source applies, to quoted text, the rules the Rust engine applies to
// symbol signatures (rust/graph-core/src/syntax/secrets.rs): a string literal
// is replaced when the name it is bound to looks like a credential, when its
// key is computed, or when its content has a credential's shape. Controls
// neutralises bidirectional control characters and chat-template control
// tokens. Both rewrites never lengthen the text, so a byte budget fitted to
// the original still holds, and both are idempotent.
package redact

import (
	"sort"
	"strings"
	"unicode/utf8"
)

// Marker replaces a redacted value that is at least as long as the marker.
// A shorter value is replaced by as many asterisks, so the text never grows.
const Marker = "<redacted>"

// SecretText reports whether text holds a credential by shape: a URL whose
// user information carries a password, a scheme-less DSN (user:pass@host) at
// its start, after a quote or at a line start, or a token in a known
// provider format.
func SecretText(text string) bool {
	return urlPassword(text) || dsnIn(text) || providerToken(text)
}

// dsnIn finds a scheme-less DSN at the start of text, after a quote inside
// it ('{"dsn":"app:…@tcp(db)/x"}'), or at the start of one of its lines past
// the indentation, as the Rust engine's secrets::dsn does.
func dsnIn(text string) bool {
	if dsnAt(text) {
		return true
	}
	for i := 0; i < len(text); i++ {
		if strings.IndexByte("\"'`\n", text[i]) >= 0 && dsnAt(strings.TrimLeft(text[i+1:], " \t")) {
			return true
		}
	}
	return false
}

// urlPassword finds scheme://user:password@host anywhere in text. The
// password may hold an unencoded "/". A user name alone is not a password,
// and neither is host:8080/path@x, a port then a path.
func urlPassword(text string) bool {
	rest := text
	for {
		at := strings.Index(rest, "://")
		if at < 0 {
			return false
		}
		rest = rest[at+3:]
		// Up to the first '@' or terminator. A terminator first means no
		// user information here; an '@' is judged and the scan resumes
		// after it, so a later URL in the same run (a@x,y://u:p@h) is
		// still seen and every byte is read a bounded number of times.
		stop := strings.IndexAny(rest, "@\"'` \t\r\n<>")
		if stop < 0 {
			return false
		}
		if rest[stop] != '@' {
			rest = rest[stop:]
			continue
		}
		info := rest[:stop]
		// A nested scheme (git::https://u:p@h) starts the user information.
		if nested := strings.LastIndex(info, "://"); nested >= 0 {
			info = info[nested+3:]
		}
		if userinfoPassword(info) {
			return true
		}
		rest = rest[stop+1:]
	}
}

func userinfoPassword(info string) bool {
	user, password, ok := strings.Cut(info, ":")
	if !ok || password == "" || strings.ContainsAny(user, "/?#") {
		return false
	}
	if slash := strings.IndexByte(password, '/'); slash >= 0 {
		return !allDigits(password[:slash])
	}
	return true
}

// dsnAt matches user:password@host or user:password@tcp(host) at the start
// of text, the form Go and MySQL drivers take without a scheme.
func dsnAt(text string) bool {
	user := 0
	for user < len(text) && (isAlnum(text[user]) || strings.IndexByte("._~+-", text[user]) >= 0) {
		user++
	}
	if user == 0 || user >= len(text) || text[user] != ':' || strings.EqualFold(text[:user], "mailto") {
		return false
	}
	rest := text[user+1:]
	password := 0
	for password < len(rest) && !isSpace(rest[password]) && strings.IndexByte("@\"'`", rest[password]) < 0 {
		password++
	}
	// scheme://user@host has "//" where a password would start.
	return password > 0 && rest[0] != '/' && rest[0] != ':' &&
		password+1 < len(rest) && rest[password] == '@' &&
		(isAlnum(rest[password+1]) || rest[password+1] == '(' || rest[password+1] == '[') &&
		!allDigits(rest[:password])
}

// providerTokens are published token prefixes and the shortest run of token
// characters that must follow one.
var providerTokens = []struct {
	prefix string
	min    int
}{
	{"ghp_", 30}, {"gho_", 30}, {"ghu_", 30}, {"ghs_", 30}, {"ghr_", 30},
	{"github_pat_", 30}, {"glpat-", 20}, {"xoxb-", 20}, {"xoxp-", 20},
	{"xoxa-", 20}, {"xoxr-", 20}, {"xoxs-", 20}, {"sk_live_", 20},
	{"rk_live_", 20}, {"sk-ant-", 20}, {"sk-proj-", 20}, {"npm_", 30},
	{"AKIA", 16}, {"ASIA", 16}, {"AIza", 30},
}

func providerToken(text string) bool {
	for i := 0; i < len(text); i++ {
		if i > 0 && isTokenByte(text[i-1]) {
			continue
		}
		rest := text[i:]
		if strings.HasPrefix(rest, "-----BEGIN") {
			// The label follows within a header's length; looking no further
			// keeps a long run of BEGIN markers linear.
			line, _, _ := strings.Cut(rest[:min(len(rest), 80)], "\n")
			if strings.Contains(line, "PRIVATE KEY") {
				return true
			}
		}
		for _, token := range providerTokens {
			if !strings.HasPrefix(rest, token.prefix) {
				continue
			}
			run := 0
			for _, b := range []byte(rest[len(token.prefix):]) {
				if !isTokenByte(b) {
					break
				}
				run++
			}
			if run >= token.min {
				return true
			}
		}
	}
	return false
}

// Source replaces credential values in quoted source text and reports
// whether it changed anything. It finds string literals, including those
// that span lines: triple-quoted strings, backtick strings (JavaScript
// templates, Go raw strings) and heredocs (<<EOT … EOT). A literal bound to a
// credential-shaped name or computed key is masked line by line; otherwise
// each of its lines that is credential-shaped is masked, and a PEM private
// key block is masked from its BEGIN line to its END line. Masking keeps
// every newline, so line numbers stay true. A credential-shaped token outside
// any literal is masked as well.
func Source(text string) (string, bool) {
	return SourceIn("", text)
}

// SourceIn is Source for text from the file at path, whose extension says
// how its line comments are written (# or // or both); an empty or unknown
// path allows both and tells them apart by shape.
func SourceIn(path, text string) (string, bool) {
	out, changed, _ := source(text, commentSyntaxFor(path))
	return out, changed
}

// SourceSpansIn returns the byte ranges of text, from the file at path,
// that SourceIn rewrites, in order, so a caller holding only a slice of a
// line (a window cut to a byte budget) can mask exactly the part of it that
// falls in a rewritten range.
func SourceSpansIn(path, text string) [][2]int {
	_, _, spans := source(text, commentSyntaxFor(path))
	return spans
}

// HashComments reports whether '#' starts a line comment in the file at
// path. It is false for C (#include), Rust (#[attr]) and files whose
// language is not known. The call-site scanner and the redactor share this
// one table.
func HashComments(path string) bool {
	syntax := commentSyntaxFor(path)
	return syntax.hash && !syntax.guess
}

// commentSyntax says which line-comment markers a file uses. guess is set
// when the language is unknown or uses both, so markers that are also code
// (#privateField, n // 2) are told apart by shape.
type commentSyntax struct {
	hash, slashes, guess bool
	// Line comments can follow a name without intervening whitespace.
	inline bool
	// fstrings says f"…" replacement fields may nest quotes (Python).
	fstrings bool
	// templates says a backtick opens a template literal with ${ … }
	// interpolations (JavaScript, TypeScript); elsewhere (Go raw strings,
	// shell) a backtick string ends at the next backtick.
	templates bool
	// A TypeScript binding can have a type between the pattern and '='.
	typed bool
}

func commentSyntaxFor(path string) commentSyntax {
	ext := ""
	if dot := strings.LastIndexByte(path, '.'); dot >= 0 && !strings.ContainsRune(path[dot:], '/') {
		ext = strings.ToLower(path[dot+1:])
	}
	switch ext {
	case "py", "pyi", "rb", "sh", "bash", "zsh", "fish", "yaml", "yml", "toml", "r", "pl", "pm",
		"ps1", "psm1", "cfg", "conf", "env", "properties", "nim", "cr", "ex", "exs", "jl", "tcl", "mk":
		python := ext == "py" || ext == "pyi"
		return commentSyntax{hash: true, inline: python, fstrings: python}
	case "tf", "tfvars", "hcl":
		return commentSyntax{hash: true, slashes: true, inline: true}
	case "php":
		// PHP's # also opens an attribute (#[Attr(...)]), so its # is
		// told apart by shape and does not count as a comment for the
		// call-site scanner, as before.
		return commentSyntax{hash: true, slashes: true, guess: true, inline: true}
	case "kt", "kts":
		return commentSyntax{slashes: true, inline: true}
	case "js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "vue", "svelte":
		return commentSyntax{slashes: true, inline: true, templates: true,
			typed: ext == "ts" || ext == "tsx" || ext == "mts" || ext == "cts"}
	case "go", "java", "scala", "c", "h", "cc", "cpp", "cxx", "hpp", "hh", "cs", "rs", "swift", "dart",
		"groovy", "gradle", "proto", "sol", "zig", "fs", "fsx":
		return commentSyntax{slashes: true}
	}
	return commentSyntax{hash: true, slashes: true, guess: true, templates: true, fstrings: true}
}

// source is Source reporting the rewritten spans. comments says which line
// comments are scanned on their own (see the loop); a comment's own inner
// scan is run with none, so it stays linear.
func source(text string, comments commentSyntax) (string, bool, [][2]int) {
	var steps int
	return scan(text, comments, &steps)
}

// scan is source counting its steps in *steps: every byte a part of the scan
// reads. Searches and loops count the bytes they cover; a helper that reads
// back from a literal within maxBinding bytes (bindingPrefix, fallbackName,
// readKey, authPassword, objectKey, a bracket's openerBinding) counts that
// window, a token or literal its length; comment and regular-expression
// bodies are scanned, and counted, by scan itself. TestSourceRunScanIsLinear
// bounds the count, so the bound holds without timing anything.
func scan(text string, comments commentSyntax, steps *int) (string, bool, [][2]int) {
	if !strings.ContainsAny(text, "\"'`<@:=") && !providerToken(text) {
		return text, false, nil
	}
	var out strings.Builder
	var spans [][2]int
	changed := false
	start, lineStart := 0, 0
	checkedThrough := 0
	state := &scanState{text: text, unclosed: map[string]bool{}, syntax: comments, steps: steps}
	for i := 0; i < len(text); i++ {
		*steps++
		if text[i] == '\n' {
			lineStart = i + 1
			// Inside parentheses or brackets an expression continues on the
			// next line (password="a" if on\n else "b"); outside them, or
			// in a block or object, a line break ends the value of a
			// credential name.
			if len(state.stack) == 0 || text[state.openers[state.stack[len(state.stack)-1]].pos] == '{' {
				state.endCarry(len(state.stack))
				state.initializer = nil
			}
			continue
		}
		// A line comment (# or // after a blank or at a line start) is
		// scanned on its own: a quote in it (# """) cannot open a literal
		// that runs into the code after it, while a credential in it is
		// still masked.
		if comments.hash || comments.slashes {
			if body := state.commentBody(comments, i); body > i {
				lineEnd := strings.IndexByte(text[body:], '\n')
				*steps += searched(lineEnd, len(text)-body)
				if lineEnd < 0 {
					lineEnd = len(text)
				} else {
					lineEnd += body
				}
				if masked, commentChanged, _ := scan(text[body:lineEnd], commentSyntax{}, steps); commentChanged {
					out.WriteString(text[start:body])
					out.WriteString(masked)
					spans = append(spans, [2]int{body, lineEnd})
					start = lineEnd
					changed = true
				}
				state.noteComment(i, lineEnd)
				i = lineEnd - 1
				continue
			}
		}
		// A block comment (/* … */) in a language with // comments is
		// scanned on its own, like a line comment: its quotes cannot open a
		// literal that runs into the code after it.
		if comments.slashes && strings.HasPrefix(text[i:], "/*") && !state.unclosed["/*"] {
			end := strings.Index(text[i+2:], "*/")
			*steps += searched(end, len(text)-i-2)
			if end < 0 {
				state.unclosed["/*"] = true
			} else {
				body, close := i+2, i+2+end
				if masked, commentChanged, _ := scan(text[body:close], commentSyntax{}, steps); commentChanged {
					out.WriteString(text[start:body])
					out.WriteString(masked)
					spans = append(spans, [2]int{body, close})
					start = close
					changed = true
				}
				// Only the comment itself can hold a new line start.
				if newline := strings.LastIndexByte(text[body:close], '\n'); newline >= 0 {
					lineStart = body + newline + 1
				}
				state.noteComment(i, close+2)
				i = close + 1
				continue
			}
		}
		// A regular-expression literal holding a quote (pattern = /"/) is
		// scanned on its own, so its quote does not pair with a later
		// string's, while a credential inside it (/password="…"/) is still
		// masked. A '/' misread as a regex costs only that isolation.
		closing, end := regexLiteralEnd(text, i, state.beforeTrivia(i))
		*steps += min(i, 64) + min(len(text)-i, 256) // regexLiteralEnd's window
		if end > i {
			if masked, bodyChanged, _ := scan(text[i+1:closing], commentSyntaxFor(""), steps); bodyChanged {
				out.WriteString(text[start : i+1])
				out.WriteString(masked)
				spans = append(spans, [2]int{i + 1, closing})
				start = closing
				changed = true
			}
			i = end - 1
			continue
		}
		// Splitting a bare token already checked the whole token for
		// credential shapes. Still recognize comments and regexes above:
		// in x/**/=/"/ the quote belongs to the regex, not the next string.
		if i < checkedThrough {
			state.track(i, i+1)
			continue
		}
		// Outside a literal: a quoted window can open mid-string, and config
		// text holds bare values, so a credential-shaped token, or a bare
		// value under a credential-shaped name, is masked too. A token is
		// classified once and the scan resumes after it, so this stays linear.
		if end := tokenEnd(text, i); end > i {
			*steps += end - i
			if from, to, ok := bareSecret(text, lineStart, i, end, steps); ok {
				out.WriteString(text[start:from])
				out.WriteString(mask(text[from:to]))
				spans = append(spans, [2]int{from, to})
				start = to
				changed = true
				state.track(i, to)
				i = to - 1
				continue
			}
			if comments.inline {
				for j := i + 1; j < end; j++ {
					*steps++
					if comments.tokenBreak(text, j) {
						checkedThrough, end = end, j
						break
					}
				}
			}
			state.track(i, end)
			i = end - 1
			continue
		}
		from, to, next, ok := literalAt(text, i, state)
		*steps += max(next, i+1) - i
		if !ok {
			state.track(i, max(next, i+1))
			if next > i {
				i = next - 1
			}
			continue
		}
		// A run of literals, adjacent (Python implicit concatenation) or
		// joined by '+', possibly across lines, is one value: it shares the
		// first literal's binding, and its joined text is judged for shape.
		pieces := [][2]int{{from, to}}
		var comments [][2]int
		overflow := false
		if text[i] != '<' {
			pieces, next, comments, overflow = literalRun(text, i, pieces, next, state)
		}
		after := strings.TrimLeft(text[next:min(len(text), next+maxBinding)], " \t\r\n")
		closes := after != "" && (after[0] == ')' || after[0] == ']')
		// bindingPrefix, fallbackName, authPassword, readKey and objectKey
		// each read back within maxBinding bytes of the literal.
		*steps += 5 * min(i, maxBinding)
		before := bindingPrefix(text, state.beforeTrivia(i), closes)
		// A read names its fallback: os.environ.get("DB_PASSWORD", "…"),
		// process.env.DB_PASSWORD || "…", ?? and or. The key being read is
		// a name: it is never masked by a name, only by its shape.
		if name, ok := fallbackName(text, i); ok && SecretName(name) {
			before = name + " = "
		}
		// A literal before a credential read in the same ||, ?? or or chain
		// is named by it too: "…" or os.getenv("DB_PASSWORD").
		*steps += min(len(text)-next, maxBinding) // readAhead's window
		if name, ok := readAhead(text, next); ok && SecretName(name) {
			before = name + " = "
		}
		// The password of a (user, password) pair under an auth keyword,
		// auth=(user, "…"), 'auth' => ['admin', '…'], or of a basic-auth
		// constructor, HTTPBasicAuth("user", "…"), req.SetBasicAuth(user, "…").
		if authPassword(text, i, closes) || state.authArgument(i) {
			before = "password = "
		}
		// The key being read, and the key of an object entry
		// ({"primary": …} under credentials=), is a name: it is masked by
		// its shape only, as the Rust engine judges a pair's key.
		key, nameKey := readKey(text, i)
		nameKey = nameKey || state.objectKey(text, i, after)
		labelled := state.labelNamesAttribute(before)
		if key || nameKey {
			before = ""
		}
		if secretKey(before) {
			// The rest of this value's expression is still the value of the
			// credential name: "a" if enabled else "b", c ? "a" : "b".
			state.startCarry(len(state.stack))
		}
		enclosed := !nameKey && (state.enclosingNamed() || state.carry || state.initializer != nil || labelled)
		if key && !nameKey {
			// A key that is no name by its reader's API (settings.fetch)
			// names its own fallback, but it is a value only under a
			// credential name outside the call.
			enclosed = state.namedOutside() || state.carry
		}
		// A run longer than maxRunPieces is masked whole (fail closed).
		for _, piece := range pieces {
			*steps += 4 * (piece[1] - piece[0]) // maskRun joins, judges and masks each piece
		}
		masked := maskRun(text, before, enclosed || overflow, pieces)
		// A comment the run was joined across is masked on its own terms.
		for _, c := range comments {
			if body, commentChanged, _ := scan(text[c[0]:c[1]], commentSyntax{}, steps); commentChanged {
				masked = append(masked, maskedPiece{from: c[0], to: c[1], masked: body})
			}
		}
		sort.Slice(masked, func(a, b int) bool { return masked[a].from < masked[b].from })
		for _, piece := range masked {
			out.WriteString(text[start:piece.from])
			out.WriteString(piece.masked)
			spans = append(spans, [2]int{piece.from, piece.to})
			start = piece.to
			changed = true
		}
		if newline := strings.LastIndexByte(text[i:next], '\n'); newline >= 0 {
			lineStart = i + newline + 1
		}
		i = next - 1
	}
	if !changed {
		return text, false, nil
	}
	out.WriteString(text[start:])
	return out.String(), true, spans
}

// At a bare-token boundary the outer scanner must see inline comments
// and compact JS regexes. Leave URL scheme separators in the token.
func (syntax commentSyntax) tokenBreak(text string, i int) bool {
	if text[i] != '/' || !syntax.slashes {
		return text[i] == '#' && syntax.hash
	}
	if strings.HasPrefix(text[i:], "//") {
		return text[i-1] != ':'
	}
	return strings.HasPrefix(text[i:], "/*") ||
		syntax.templates && strings.IndexByte(regexPrefix, text[i-1]) >= 0
}

// tokenEnd returns the end of the bare token starting at i, or i when i
// starts no token: a token begins after whitespace or a delimiter and runs
// to the next whitespace, quote or closing delimiter.
func tokenEnd(text string, i int) int {
	if i > 0 && !isSpace(text[i-1]) && strings.IndexByte("=:,([{", text[i-1]) < 0 {
		return i
	}
	end := i
	for end < len(text) && !isSpace(text[end]) && strings.IndexByte("\"'`,;<>", text[end]) < 0 {
		end++
	}
	return end
}

// maxBareToken bounds how far into a bare token Source looks for a DSN or a
// value; credentials are far shorter, and the bound keeps a long minified
// line linear.
const maxBareToken = 4096

// bareSecret reports the span to mask in the bare token text[i:end]: the
// whole token or its value when it is credential-shaped (a URL password, a
// provider token, a DSN at the token's start or after one of its
// delimiters), the value of NAME=value under a credential-shaped name, or
// the next bare token after a credential-shaped name: key.
func bareSecret(text string, lineStart, i, end int, steps *int) (int, int, bool) {
	token := text[i:end]
	if token == Marker || onlyAsterisks(token) {
		return 0, 0, false
	}
	if SecretText(token) {
		// KEY=value keeps its key: only the value is masked. One narrowing
		// at the first '=' keeps this to two scans of the token.
		if eq := strings.IndexByte(token, '='); eq >= 0 && SecretText(token[eq+1:]) {
			i += eq + 1
		}
		return i, end, true
	}
	for k := 0; k < min(len(token), maxBareToken); k++ {
		if (k == 0 || strings.IndexByte("=:(,[{", token[k-1]) >= 0) && dsnAt(token[k:min(len(token), k+512)]) {
			return i + k, end, true
		}
	}
	if eq := strings.IndexByte(token, '='); eq > 0 && SecretName(token[:eq]) && bareCredential(token[eq+1:]) {
		return i + eq + 1, end, true
	}
	if name, ok := strings.CutSuffix(token, ":"); ok && SecretName(name) {
		// key: value, the key leading its line (YAML, properties).
		*steps += i - lineStart
		if strings.TrimLeft(text[lineStart:i], " \t-") != "" {
			return 0, 0, false
		}
		from := end
		for from < len(text) && (text[from] == ' ' || text[from] == '\t') {
			from++
		}
		to := from
		for to < len(text) && !isSpace(text[to]) && to-from <= maxBareToken {
			to++
		}
		*steps += to - end
		if to > from && bareCredential(text[from:to]) && restOfLineBlank(text, to, steps) {
			return from, to, true
		}
	}
	return 0, 0, false
}

// bareCredential reports whether an unquoted value reads as a credential
// rather than a type, keyword or reference: token characters only, with at
// least one letter and one digit.
func bareCredential(value string) bool {
	letter, digit := false, false
	for i := 0; i < len(value); i++ {
		b := value[i]
		switch {
		case b >= '0' && b <= '9':
			digit = true
		case b >= 'a' && b <= 'z', b >= 'A' && b <= 'Z':
			letter = true
		case strings.IndexByte("._~+/=-!#%^&*@", b) >= 0:
		default:
			return false
		}
	}
	return letter && digit
}

func restOfLineBlank(text string, from int, steps *int) bool {
	line, _, _ := strings.Cut(text[from:], "\n")
	*steps += len(line) + 1
	return strings.TrimSpace(line) == ""
}

// literalAt reports the content span [from, to) of a string literal opening
// at i and the index just past it. When no literal opens at i it reports
// ok=false and, for an unterminated single-line quote, next at the line's
// end so the rest of that line is not paired up (an apostrophe in prose).
func literalAt(text string, i int, state *scanState) (from, to, next int, ok bool) {
	unclosed := state.unclosed
	rest := text[i:]
	switch {
	case strings.HasPrefix(rest, `"""`), strings.HasPrefix(rest, "'''"):
		end := -1
		if !unclosed[rest[:3]] {
			end = closingTriple(text, i+3, rest[:3])
		}
		if end < 0 {
			unclosed[rest[:3]] = true
			return 0, 0, i + 3, false
		}
		return i + 3, end, end + 3, true
	case rest[0] == '`':
		end := -1
		if !unclosed["`"] {
			// A template scan that failed once ran to the end of the text;
			// later backticks use the plain closer, so this stays linear.
			if state.syntax.templates && !unclosed["${"] {
				if end = closingTemplate(text, i+1); end < 0 {
					unclosed["${"] = true
				}
			}
			// No template closer (an unbalanced interpolation, or no
			// templates in this language): the next backtick closes it.
			if end < 0 {
				end = closingBacktick(text, i+1, state.syntax.templates)
			}
		}
		if end < 0 {
			unclosed["`"] = true
			return 0, 0, i + 1, false
		}
		return i + 1, end, end + 1, true
	case rest[0] == '"' || rest[0] == '\'':
		if state.noCloser[rest[0]] > i {
			return 0, 0, i + 1, false
		}
		end := closingQuote(text, i+1, rest[0])
		// A Python f-string closes after its replacement fields, which may
		// hold the same quote again (f"{str("x")}").
		if state.syntax.fstrings && fStringPrefix(text, i) {
			end = closingFString(text, i+1, rest[0])
		}
		if end < 0 {
			// No later quote of this kind on the line can close either (an
			// escaped one was consumed with its backslash by this scan), so
			// the line end is remembered and the rest of the line is still
			// scanned for other literals and tokens without rescanning.
			lineEnd := strings.IndexByte(rest, '\n')
			if lineEnd < 0 {
				lineEnd = len(rest)
			}
			state.noCloser[rest[0]] = i + lineEnd
			return 0, 0, i + 1, false
		}
		return i + 1, end, end + 1, true
	case strings.HasPrefix(rest, "<<"):
		return heredocAt(text, i, state)
	}
	return 0, 0, i, false
}

// heredocAt matches <<EOT, <<-EOT, <<~EOT and a quoted marker, whose body
// runs from the next line up to a line holding only the marker.
func heredocAt(text string, i int, state *scanState) (from, to, next int, ok bool) {
	j := i + 2
	if j < len(text) && (text[j] == '-' || text[j] == '~') {
		j++
	}
	if j < len(text) && (text[j] == '"' || text[j] == '\'') {
		j++
	}
	marker := j
	for j < len(text) && (isAlnum(text[j]) || text[j] == '_') {
		j++
	}
	if j == marker || isDigit(text[marker]) {
		return 0, 0, i + 2, false
	}
	name := text[marker:j]
	lineEnd := strings.IndexByte(text[j:], '\n')
	if lineEnd < 0 {
		return 0, 0, i + 2, false
	}
	body := j + lineEnd + 1
	line, ok := state.markerLine(name, body)
	if !ok {
		return 0, 0, i + 2, false
	}
	end := strings.IndexByte(text[line:], '\n')
	if end < 0 {
		end = len(text) - line
	}
	return body, line, line + end, true
}

// scanState is what one Source call learns about its text as it goes.
type scanState struct {
	text string
	// steps counts the scan's work (see scan).
	steps *int
	// syntax is the file's comment and literal syntax.
	syntax commentSyntax
	// A contiguous run of comments and whitespace immediately before
	// the next token. Keep offsets in the original source for window cuts.
	commentStart, commentEnd int
	// unclosed remembers openers that found no closing delimiter: none can
	// close a later one either, so the scan stays linear.
	unclosed map[string]bool
	// noCloser holds, per quote byte, the end of the line on which an
	// opener of that kind found no closer: no later opener before it can.
	noCloser [256]int
	// openers are the brackets met outside literals, in order, and stack
	// the indexes of those still open (overflow counts pushes past
	// maxBracketDepth, so pops stay balanced). See enclosingNamed.
	// parityStart, parityEnd (the cached line's range) and parityOdd cache
	// lineOpensTriple.
	parityStart, parityEnd int
	parityOdd              bool
	// carry holds while the expression after a literal bound to a
	// credential name continues, at bracket depth carryDepth; a ',' ';' or
	// line break at that depth, or closing its bracket, ends it.
	carry       bool
	carryDepth  int
	openers     []bracketOpener
	stack       []int
	overflow    int
	pending     jsInitializer
	initializer jsPattern // destructuring bindings for this expression
	// markers indexes, once per text, the lines that could close a heredoc
	// (a lone identifier) by that identifier, as ascending line offsets.
	markers map[string][]int
}

// noteComment records only comments identified by the scanner outside
// strings and regular expressions. Cross any number of consecutive
// comments without searching their bodies again at each binding.
func (state *scanState) noteComment(start, end int) {
	if start != state.commentEnd {
		for start > 0 && isSpace(state.text[start-1]) {
			*state.steps++
			start--
		}
		state.commentStart = start
	}
	for end < len(state.text) && isSpace(state.text[end]) {
		*state.steps++
		end++
	}
	state.commentEnd = end
	// Leading comments belong to the gap before a pattern member.
	if len(state.stack) > 0 {
		m := state.openers[state.stack[len(state.stack)-1]].js
		if m != nil && m.from > 0 && m.from >= state.commentStart {
			m.from = end
		}
	}
}

func (state *scanState) beforeTrivia(pos int) int {
	if pos == state.commentEnd {
		return state.commentStart
	}
	return pos
}

// markerLine returns the offset of the first line at or after from that
// holds only name, looked up in an index built on first use, so any number
// of unterminated heredocs costs one pass over the text.
func (state *scanState) markerLine(name string, from int) (int, bool) {
	if state.markers == nil {
		state.markers = map[string][]int{}
		for offset := 0; offset < len(state.text); {
			end := strings.IndexByte(state.text[offset:], '\n')
			if end < 0 {
				end = len(state.text) - offset
			}
			if word := strings.TrimSpace(state.text[offset : offset+end]); word != "" && trailingIdentifier(word) == word {
				state.markers[word] = append(state.markers[word], offset)
			}
			offset += end + 1
		}
	}
	lines := state.markers[name]
	at := sort.SearchInts(lines, from)
	if at == len(lines) {
		return 0, false
	}
	return lines[at], true
}

// maxBracketDepth bounds the open brackets Source tracks.
const maxBracketDepth = 256

type bracketOpener struct {
	pos, parent int
	named       int8 // 0 unknown, 1 yes, -1 no
	js          *jsMember
	outer       jsPattern // initializer to restore when the bracket closes
}

// JS object patterns bind by key and array patterns by position. Only retain
// members leading to a credential-named local. A nil child denotes the
// local itself. Non-nil children describe a nested pattern.
type jsSlot struct {
	key   string
	index int
}

type jsPattern map[jsSlot]jsPattern

type jsMember struct {
	from         int
	slot         jsSlot
	names, bound jsPattern
}

func (m *jsMember) record(child jsPattern) {
	if m == nil || m.from == 0 || m.slot == (jsSlot{}) {
		return
	}
	if m.names == nil {
		m.names = make(jsPattern)
	}
	m.names[m.slot] = child
}

// A closed pattern can be followed by a type annotation in TypeScript.
// Only the matching '=' can begin its initializer.
type jsInitializer struct {
	names      jsPattern
	end, depth int
	typed      bool
}

func (state *scanState) follows(end, pos int) bool {
	pos = state.beforeTrivia(pos)
	if pos < end {
		return false
	}
	*state.steps += pos - end
	return strings.TrimSpace(state.text[end:pos]) == ""
}

// Use the scanner's existing bracket and literal boundaries, so a comma in
// a comment, string or nested call never changes a destructuring position.
func (state *scanState) patternSlot(k int) {
	if !state.syntax.templates || !state.syntax.inline || state.overflow > 0 {
		return
	}
	p, depth, c := &state.pending, len(state.stack), state.text[k]
	if p.names != nil && depth == p.depth {
		switch {
		case c == ':' && state.syntax.typed && state.follows(p.end, k):
			p.typed = true
		case c == '=' && (p.typed || state.follows(p.end, k)):
			state.initializer, p.names = p.names, nil
		default:
			p.names = nil
		}
	}
	if c == ',' || c == ';' {
		state.initializer = nil
	}
	if depth == 0 {
		return
	}
	o := &state.openers[state.stack[depth-1]]
	// The same pattern applies through parentheses and on either side of
	// a fallback or conditional. A literal container consumes the pattern
	// member by member. Restore it for any following branch at this depth.
	switch c {
	case '(', '[', '{':
		o.outer = state.initializer
	case ')', ']', '}':
		state.initializer, o.outer = o.outer, nil
	case ',':
		if state.text[o.pos] == '(' {
			state.initializer = o.outer
		}
	}
	var parent *jsMember
	if o.parent >= 0 {
		parent = state.openers[o.parent].js
	}
	m := o.js
	switch {
	case c == '[' || c == '{':
		m = &jsMember{from: k + 1}
		o.js = m
		if c == '[' {
			m.slot.index = 1
		}
		m.bound, state.initializer = state.initializer, nil
	case m == nil:
		return
	case c == ':':
		if state.text[o.pos] != '{' || m.from == 0 || m.slot.key != "" {
			return
		}
		end := state.beforeTrivia(k)
		if end <= m.from {
			return
		}
		*state.steps += end - m.from
		key := propertyPrefix(strings.TrimSpace(state.text[m.from:end]))
		if len(key) >= 2 && (key[0] == '"' || key[0] == '\'') && key[0] == key[len(key)-1] {
			key = key[1 : len(key)-1]
		}
		m.slot.key, m.from = key, k+1
		if SecretName(key) {
			m.record(nil)
		}
	default:
		if m.from > 0 {
			end := state.beforeTrivia(k)
			if end > m.from {
				*state.steps += end - m.from
				name := strings.TrimSpace(state.text[m.from:end])
				if name == trailingIdentifier(name) && SecretName(name) {
					if m.slot == (jsSlot{}) {
						m.slot.key = name // shorthand object binding
					}
					m.record(nil)
				}
			}
		}
		switch c {
		case '=', ';':
			m.from = 0
			return
		case ']', '}':
			if m.names != nil {
				parent.record(m.names)
			}
			if p.names == nil || !p.typed {
				*p = jsInitializer{names: m.names, end: k + 1, depth: depth - 1}
			}
			o.js = nil
			return
		case ',':
			m.from = k + 1
			m.slot.key = ""
			if m.slot.index > 0 {
				m.slot.index++
			}
		}
	}
	if child, found := m.bound[m.slot]; found {
		if child == nil {
			state.startCarry(depth)
		} else {
			state.initializer = child
		}
	}
}

// track records the brackets in text[from:to], which Source passed outside
// any literal.
func (state *scanState) track(from, to int) {
	*state.steps += max(0, to-from)
	for k := from; k < to && k < len(state.text); k++ {
		switch state.text[k] {
		case '(', '[', '{':
			if len(state.stack) >= maxBracketDepth {
				state.overflow++
				continue
			}
			parent := -1
			if len(state.stack) > 0 {
				parent = state.stack[len(state.stack)-1]
			}
			state.openers = append(state.openers, bracketOpener{pos: k, parent: parent})
			state.stack = append(state.stack, len(state.openers)-1)
			state.patternSlot(k)
		case ')', ']', '}':
			if state.overflow > 0 {
				state.overflow--
			} else if len(state.stack) > 0 {
				state.patternSlot(k)
				state.stack = state.stack[:len(state.stack)-1]
			}
			if len(state.stack) < state.carryDepth {
				state.carry = false
			}
		case ',', ';':
			state.endCarry(len(state.stack))
			state.patternSlot(k)
		case '|', '?':
			// A fallback after a credential read, composite or not:
			// process.env.DB_PASSWORD || ["…"], env["API_TOKEN"] ?? {…}.
			if k > 0 && state.text[k-1] == state.text[k] {
				if name, ok := readName(state.text[max(0, k-1-maxCarryName) : k-1]); ok && SecretName(name) {
					state.startCarry(len(state.stack))
				}
			}
		case 'r':
			// Python `or` after a credential read: os.environ.get(…) or […].
			if k >= 2 && state.text[k-1] == 'o' && isSpace(state.text[k-2]) && (k+1 == len(state.text) || isSpace(state.text[k+1])) {
				if name, ok := readName(state.text[max(0, k-2-maxCarryName) : k-2]); ok && SecretName(name) {
					state.startCarry(len(state.stack))
				}
			}
		case '=', ':':
			// password = …, token: … : the rest of this expression is the
			// value of a credential name (a ternary, a fallback, a
			// conditional). Comparison and compound operators are no binding.
			if state.bindsCredential(k) {
				state.startCarry(len(state.stack))
			}
			state.patternSlot(k)
		}
	}
}

// maxCarryName bounds how far before an operator the name is looked for.
const maxCarryName = 128

// bindsCredential reports whether the '=' or ':' at k binds a
// credential-shaped name (secretKey's rules: annotations, quoted keys, the
// key-or-annotation position of a ':').
func (state *scanState) bindsCredential(k int) bool {
	text := state.text
	operator := text[k]
	end := state.beforeTrivia(k)
	next := byte(0)
	if k+1 < len(text) {
		next = text[k+1]
	}
	prev := byte(0)
	if k > 0 && end == k {
		prev = text[k-1]
	}
	if operator == '=' && (next == '=' || next == '>' || strings.IndexByte("=!<>+-*/%&|^:?", prev) >= 0) {
		return false
	}
	if operator == ':' && (next == ':' || next == '=' || prev == ':') {
		return false
	}
	prefix := text[max(0, end-maxCarryName):end]
	if line := strings.LastIndexByte(prefix, '\n'); line >= 0 {
		prefix = prefix[line+1:]
	}
	if operator == ':' && state.syntax.templates {
		prefix = propertyPrefix(prefix)
	}
	return secretKey(prefix + string(operator) + " ")
}

// In a JS object binding, {["password"]: local = ...} names the same
// property as {"password": local = ...}. Leave indexed reads alone.
func propertyPrefix(prefix string) string {
	head, ok := strings.CutSuffix(strings.TrimSpace(prefix), "]")
	if !ok {
		return prefix
	}
	open := strings.LastIndexByte(head, '[')
	if open < 0 {
		return prefix
	}
	lead := strings.TrimSpace(head[:open])
	key := strings.TrimSpace(head[open+1:])
	if lead != "" && !strings.HasSuffix(lead, "{") && !strings.HasSuffix(lead, ",") {
		return prefix
	}
	if len(key) >= 2 && (key[0] == '"' || key[0] == '\'') && key[0] == key[len(key)-1] {
		return key
	}
	return prefix
}

// objectKey reports whether the literal at i, followed by after, is the key
// of an object or dictionary entry: it opens an entry of the innermost
// brace ({ or , before it) and a ':' follows it.
func (state *scanState) objectKey(text string, i int, after string) bool {
	if after == "" || after[0] != ':' || len(state.stack) == 0 || text[state.openers[state.stack[len(state.stack)-1]].pos] != '{' {
		return false
	}
	before := strings.TrimRight(text[max(0, i-maxBinding):i], " \t\r\n")
	return strings.HasSuffix(before, "{") || strings.HasSuffix(before, ",")
}

// groupsAround counts the grouping parentheses that open right around the
// literal at start, nothing else inside them before it: ((r"…" counts two.
// A call's parenthesis (f("…") or a bracket of another kind ends the count.
func (state *scanState) groupsAround(start int) int {
	count, inner := 0, start
	for at := len(state.stack) - 1; at >= 0 && count < maxRunGroups; at-- {
		open := state.openers[state.stack[at]].pos
		if state.text[open] != '(' || !state.blankBetween(open+1, inner) {
			break
		}
		*state.steps += min(open, maxBinding) // the callee check's window
		head := strings.TrimRight(state.text[max(0, open-maxBinding):open], " \t\r\n")
		if head != "" && (isAlnum(head[len(head)-1]) || strings.IndexByte("_$)]", head[len(head)-1]) >= 0) {
			break
		}
		count, inner = count+1, open
	}
	return count
}

// blankBetween reports whether text[from:to] holds only blanks, a string
// prefix (r, b, f, u, two at most) allowed right before to. It stops at the
// first other byte, and counts the bytes it reads.
func (state *scanState) blankBetween(from, to int) bool {
	for prefix := 0; to > from && prefix < 2 && strings.IndexByte("rbfuRBFU", state.text[to-1]) >= 0; prefix++ {
		to--
	}
	for k := from; k < to; k++ {
		*state.steps++
		if !isSpace(state.text[k]) {
			return false
		}
	}
	return true
}

// startCarry starts carrying a credential name's value at bracket depth
// depth. An outer carry already running is kept: a nested binding
// (password=helper(token="one") if on else "…") must not end it when its
// own bracket closes.
func (state *scanState) startCarry(depth int) {
	if !state.carry || depth < state.carryDepth {
		state.carry, state.carryDepth = true, depth
	}
}

func (state *scanState) endCarry(depth int) {
	if depth <= state.carryDepth {
		state.carry = false
	}
}

// enclosingNamed reports whether the innermost open bracket, or one around
// it, is the value of a credential-named binding (credentials={…},
// api_keys = [ …, password = make( …), so every literal inside is a value
// under that name. Each bracket is decided once, so this stays linear.
func (state *scanState) enclosingNamed() bool {
	if len(state.stack) == 0 {
		return false
	}
	return state.openerNamed(state.stack[len(state.stack)-1])
}

func (state *scanState) openerNamed(index int) bool {
	// Walk up to the first decided ancestor, then decide downward.
	var path []int
	for at := index; at >= 0 && state.openers[at].named == 0; at = state.openers[at].parent {
		path = append(path, at)
	}
	for k := len(path) - 1; k >= 0; k-- {
		o := &state.openers[path[k]]
		*state.steps += 2 * min(o.pos, maxBinding) // openerBinding's window
		named := openerBinding(state.text, o.pos) || (o.parent >= 0 && state.openers[o.parent].named > 0)
		o.named = -1
		if named {
			o.named = 1
		}
	}
	return state.openers[index].named > 0
}

// openerBinding reports whether the bracket at pos is the value of a
// credential-named binding; a call's callee (dict, Object.assign, make) is
// read past so the binding before it counts.
func openerBinding(text string, pos int) bool {
	return readerNames(text, pos) || bindingNames(text, pos)
}

// readerNames reports whether the bracket at pos opens a reader call whose
// key is credential-shaped, which names its fallback arguments, composite
// ones included: cfg.get("DB_PASSWORD", ["…"]).
func readerNames(text string, pos int) bool {
	if reads, _ := readerCall(text[max(0, pos-maxBinding) : pos+1]); text[pos] == '(' && reads {
		args := text[pos+1 : min(len(text), pos+1+maxBinding)]
		if first, _, ok := strings.Cut(args, ","); ok {
			if name, ok := quotedContent(first); ok && SecretName(name) {
				return true
			}
		}
	}
	return false
}

// bindingNames reports whether the bracket at pos is itself the value of a
// credential-named binding (password = make( …).
func bindingNames(text string, pos int) bool {
	prefix := strings.TrimRight(text[max(0, pos-maxBinding):pos], " \t\r\n")
	if text[pos] == '(' {
		callee := len(prefix)
		for callee > 0 && (isAlnum(prefix[callee-1]) || strings.IndexByte("_$.", prefix[callee-1]) >= 0) {
			callee--
		}
		prefix = strings.TrimRight(prefix[:callee], " \t\r\n")
	}
	if line := strings.LastIndexByte(prefix, '\n'); line >= 0 {
		prefix = prefix[line+1:]
	}
	return secretKey(prefix + " ")
}

// readerCall reports whether prefix ends with a call opener of a reader,
// a call that reads a key: its first string argument is the key and its
// later arguments are the key's fallback, so a credential-shaped key names
// them (reads). nameKey says the key is, by the reader's API, a name and
// stays readable under a credential-named binding; for any other call,
// password=fetch("…") included, the argument is a value there.
func readerCall(prefix string) (reads, nameKey bool) {
	head, ok := strings.CutSuffix(strings.TrimRight(prefix, " \t"), "(")
	if !ok {
		return false, false
	}
	head = strings.TrimRight(head, " \t")
	name := trailingIdentifier(head)
	if name == "" {
		return false, false
	}
	before := strings.TrimRight(head[:len(head)-len(name)], " \t")
	member := false
	for _, access := range []string{".", "->", "::", "?."} {
		if rest, ok := strings.CutSuffix(before, access); ok {
			before, member = strings.TrimRight(rest, " \t"), true
			break
		}
	}
	receiver := ""
	if member {
		receiver = trailingIdentifier(before)
	}
	return readerKind(name, receiver, member)
}

// readerKind is the reader list, shared with the Rust engine
// (secrets::reader_kind). Case and underscores are ignored: getenv, Getenv,
// get_env, get_secret, GetSecret, read_secret and env read a name wherever
// they are called; get, getOrDefault, getProperty and the typed getters
// (get_str, getString, get_int, getBool, …) only as a method
// (os.environ.get, config.get, cfg.get_str); fetch as ENV.fetch. Any
// other method fetch (settings.fetch("DB_PASSWORD", "…"), Ruby's Hash#fetch)
// reads a key that names its fallback, but the key is no name by its API.
func readerKind(name, receiver string, member bool) (reads, nameKey bool) {
	switch strings.ReplaceAll(strings.ToLower(name), "_", "") {
	case "getenv", "getsecret", "readsecret", "env":
		return true, true
	case "get", "getordefault", "getproperty":
		return member, member
	case "fetch":
		return member, member && receiver == "ENV"
	}
	if typed, ok := strings.CutPrefix(strings.ReplaceAll(strings.ToLower(name), "_", ""), "get"); ok && typedGetters[typed] {
		return member, member
	}
	return false, false
}

// typedGetters are the types a typed getter names after get (get_str,
// getString, get_int, getBool); the Rust engine uses the same list
// (secrets::TYPED_GETTERS).
var typedGetters = map[string]bool{
	"str": true, "string": true, "int": true, "integer": true, "long": true, "float": true,
	"double": true, "bool": true, "boolean": true, "number": true, "bytes": true, "list": true,
	"array": true, "dict": true, "map": true, "path": true, "duration": true, "uint": true,
	"int64": true, "int32": true, "float64": true, "char": true, "short": true,
}

// authKeyword reports whether prefix ends with a binding of an auth keyword
// (auth=, basic_auth:, http_auth =, 'auth' =>), whose (user, password) pair
// holds a credential as its second element. The Rust engine uses the same
// names (secrets::auth_pair).
func authKeyword(prefix string) bool {
	head := strings.TrimRight(prefix, " \t\r\n")
	trimmed := false
	for _, operator := range []string{"=>", "=", ":"} {
		if h, ok := strings.CutSuffix(head, operator); ok {
			head, trimmed = strings.TrimRight(h, " \t\r\n"), true
			break
		}
	}
	if !trimmed || head == "" || strings.IndexByte("=!<>", head[len(head)-1]) >= 0 {
		return false
	}
	name := trailingIdentifier(head)
	if quote := head[len(head)-1]; strings.IndexByte("\"'", quote) >= 0 {
		if open := strings.LastIndexByte(head[:len(head)-1], quote); open >= 0 {
			name = head[open+1 : len(head)-1]
		}
	}
	return authName(name)
}

// authName reports whether name is an auth keyword: auth, basic_auth,
// http_auth, basicAuth or httpAuth.
func authName(name string) bool {
	switch strings.ReplaceAll(strings.ToLower(strings.TrimLeft(name, "$")), "_", "") {
	case "auth", "basicauth", "httpauth":
		return true
	}
	return false
}

// authPassword reports whether the literal at i is the second and last
// element of a (user, password) pair: a two-element tuple or list bound to
// an auth keyword (auth=(user, "…")), or the second positional argument of a
// basic-auth constructor or setter (HTTPBasicAuth("user", "…"),
// aiohttp.BasicAuth(login, "…"), HTTPDigestAuth, req.SetBasicAuth). The
// first element may be anything.
func authPassword(text string, i int, closes bool) bool {
	args, ok := strings.CutSuffix(strings.TrimRight(text[max(0, i-maxBinding):i], " \t\r\n"), ",")
	if !ok {
		return false
	}
	open := matchOpen(args)
	if open < 0 || !oneElement(args[open+1:]) {
		return false
	}
	head := strings.TrimRight(args[:open], " \t")
	switch args[open] {
	case '(':
		if authCallee(trailingIdentifier(head)) {
			return true
		}
		return closes && authKeyword(head)
	case '[':
		return closes && authKeyword(head)
	}
	return false
}

// authArgument reports whether the literal at i sits, at any depth, inside
// the password of a (user, password) pair: the second argument of a
// basic-auth constructor (HTTPBasicAuth("admin", str("…"))) or the second
// and last element of a pair under an auth keyword (auth=(user, f("…"))),
// as the Rust engine names that whole argument. It reads the enclosing
// brackets within maxBinding bytes, eight at most.
func (state *scanState) authArgument(i int) bool {
	text := state.text
	for at, seen := len(state.stack)-1, 0; at >= 0 && seen < 8; at, seen = at-1, seen+1 {
		open := state.openers[state.stack[at]].pos
		if i-open > maxBinding {
			return false
		}
		if text[open] != '(' && text[open] != '[' {
			continue
		}
		// The callee or keyword window and the arguments up to the literal.
		*state.steps += min(open, maxBinding) + (i - open)
		head := strings.TrimRight(text[max(0, open-maxBinding):open], " \t")
		before, inside := topLevelCommas(text[open+1 : i])
		if !inside || before != 1 {
			continue
		}
		if text[open] == '(' && authCallee(trailingIdentifier(head)) {
			return true
		}
		if authKeyword(head) {
			// Exactly two elements: counted from the pair's own opener to
			// its own close, so commas of a call nested in the password
			// (decode("…", "utf-8")) do not count, and a third element does.
			window := text[open+1 : min(len(text), open+1+2*maxBinding)]
			*state.steps += len(window)
			if commas, closed := topLevelCommasToClose(window); closed && commas == 1 {
				return true
			}
		}
	}
	return false
}

// topLevelCommas counts the commas outside nested brackets and quotes in
// text; inside is false when text closes the bracket it starts in.
func topLevelCommas(text string) (int, bool) {
	commas, depth := 0, 0
	for k := 0; k < len(text); k++ {
		switch c := text[k]; c {
		case '"', '\'', '`':
			end := closingQuote(text, k+1, c)
			if end < 0 {
				return commas, true
			}
			k = end
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth == 0 {
				return commas, false
			}
			depth--
		case ',':
			if depth == 0 {
				commas++
			}
		}
	}
	return commas, true
}

// topLevelCommasToClose counts the commas outside nested brackets before the
// bracket text sits in closes; closed is false when it does not close in
// text. A trailing comma right before the close is not counted.
func topLevelCommasToClose(text string) (int, bool) {
	commas, depth := 0, 0
	for k := 0; k < len(text); k++ {
		switch c := text[k]; c {
		case '"', '\'', '`':
			end := closingQuote(text, k+1, c)
			if end < 0 {
				return commas, false
			}
			k = end
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			if depth == 0 {
				return commas, true
			}
			depth--
		case ',':
			if depth == 0 && strings.TrimLeft(text[k+1:], " \t\r\n") != "" && strings.IndexByte(")]", strings.TrimLeft(text[k+1:], " \t\r\n")[0]) < 0 {
				commas++
			}
		}
	}
	return commas, false
}

// oneElement reports whether text holds no top-level comma: one element of
// a list, nested brackets and quoted strings read past.
func oneElement(text string) bool {
	depth := 0
	for k := 0; k < len(text); k++ {
		switch c := text[k]; c {
		case '"', '\'', '`':
			end := closingQuote(text, k+1, c)
			if end < 0 {
				return false
			}
			k = end
		case '(', '[', '{':
			depth++
		case ')', ']', '}':
			depth--
		case ',':
			if depth == 0 {
				return false
			}
		}
	}
	return strings.TrimSpace(text) != ""
}

// authCallee reports whether a callee takes (user, password): its name ends
// in BasicAuth, DigestAuth or ProxyAuth.
func authCallee(name string) bool {
	for _, suffix := range []string{"BasicAuth", "DigestAuth", "ProxyAuth"} {
		if strings.HasSuffix(name, suffix) {
			return true
		}
	}
	return false
}

// readKey reports whether the literal at i is the key of a read: a
// subscript index (env["NAME"]) or a reader call's first argument. nameKey
// says the key is a name by the reader's API (readerCall).
func readKey(text string, i int) (key, nameKey bool) {
	prefix := strings.TrimRight(text[max(0, i-maxBinding):i], " \t\r\n")
	// A subscript's '[' follows its object directly (env["NAME"]); after a
	// blank it opens a list (… or ["…"]).
	if head, ok := strings.CutSuffix(prefix, "["); ok {
		key = head != "" && (isAlnum(head[len(head)-1]) || strings.IndexByte("_$)]", head[len(head)-1]) >= 0)
		return key, key
	}
	return readerCall(strings.TrimRight(stripBlockComments(prefix), " \t\r\n"))
}

// namedOutside reports whether the innermost bracket is named by a binding
// outside it (password = cache.fetch( …), not by its own reader key.
func (state *scanState) namedOutside() bool {
	if len(state.stack) == 0 {
		return false
	}
	o := state.openers[state.stack[len(state.stack)-1]]
	return bindingNames(state.text, o.pos) || (o.parent >= 0 && state.openerNamed(o.parent))
}

// matchOpen returns the index of the bracket that opens the group ending at
// the end of text, or -1, reading back over nested brackets.
func matchOpen(text string) int {
	depth := 0
	for k := len(text) - 1; k >= 0; k-- {
		switch text[k] {
		case ')', ']', '}':
			depth++
		case '(', '[', '{':
			if depth == 0 {
				return k
			}
			depth--
		}
	}
	return -1
}

// quotedContent returns the content of text when it is one quoted string,
// block comments around it aside (get(/* note */ "NAME", …)).
func quotedContent(text string) (string, bool) {
	text = strings.TrimSpace(stripBlockComments(text))
	if len(text) >= 2 && strings.IndexByte("\"'`", text[0]) >= 0 && text[len(text)-1] == text[0] {
		return text[1 : len(text)-1], true
	}
	return "", false
}

// stripBlockComments removes /* … */ comments from a short argument text.
func stripBlockComments(text string) string {
	for {
		open := strings.Index(text, "/*")
		if open < 0 {
			return text
		}
		end := strings.Index(text[open+2:], "*/")
		if end < 0 {
			return text
		}
		text = text[:open] + text[open+2+end+2:]
	}
}

// readName returns the name the read ending at the end of text uses:
// X.NAME or NAME, X["NAME"], or reader("NAME", …).
func readName(text string) (string, bool) {
	text = strings.TrimRight(text, " \t\r\n")
	switch {
	case strings.HasSuffix(text, "]"):
		open := matchOpen(text[:len(text)-1])
		if open < 0 {
			return "", false
		}
		return quotedContent(text[open+1 : len(text)-1])
	case strings.HasSuffix(text, ")"):
		open := matchOpen(text[:len(text)-1])
		if open < 0 {
			return "", false
		}
		// A grouping parenthesis, (process.env.DB_PASSWORD), holds the read:
		// nothing that could be a callee precedes it.
		if head := strings.TrimRight(text[:open], " \t\r\n"); head == "" ||
			!(isAlnum(head[len(head)-1]) || strings.IndexByte("_$)]", head[len(head)-1]) >= 0 || head[len(head)-1] >= utf8.RuneSelf) {
			return readName(text[open+1 : len(text)-1])
		}
		if reads, _ := readerCall(text[:open+1]); !reads {
			return "", false
		}
		first, _, _ := strings.Cut(text[open+1:len(text)-1], ",")
		return quotedContent(first)
	}
	name := trailingIdentifier(text)
	return name, name != ""
}

// fallbackName returns the name of the read whose fallback the literal at i
// is: the left side of ||, ?? or or, or the key of a reader call whose later
// (or default=) argument the literal is.
func fallbackName(text string, i int) (string, bool) {
	prefix := strings.TrimRight(text[max(0, i-maxBinding):i], " \t\r\n")
	for _, operator := range []string{"||", "??", " or"} {
		if left, ok := strings.CutSuffix(prefix, operator); ok {
			return readBehind(left)
		}
	}
	if head, ok := strings.CutSuffix(prefix, "="); ok {
		head = strings.TrimRight(head, " \t")
		if trailingIdentifier(head) == "default" {
			prefix = strings.TrimRight(head[:len(head)-len("default")], " \t\r\n")
		}
	}
	args, ok := strings.CutSuffix(prefix, ",")
	if !ok {
		return "", false
	}
	open := matchOpen(args)
	if open < 0 {
		return "", false
	}
	if reads, _ := readerCall(args[:open+1]); !reads {
		return "", false
	}
	first, _, _ := strings.Cut(args[open+1:], ",")
	return quotedContent(first)
}

// readBehind returns the name of a credential read among the operands of a
// ||, ?? or or chain ending at the end of left, past any other operands, as
// readAhead does forward: os.getenv("DB_PASSWORD") or cfg or "…", across
// lines as well. With no credential read it returns the nearest read's name.
func readBehind(left string) (string, bool) {
	nearest, found := "", false
	for {
		left = strings.TrimRight(left, " \t\r\n")
		if left == "" {
			return nearest, found
		}
		start := len(left)
		if quote := left[len(left)-1]; strings.IndexByte("\"'`", quote) >= 0 {
			// A literal operand.
			start = strings.LastIndexByte(left[:len(left)-1], quote)
			if start < 0 {
				return nearest, found
			}
		} else {
			if quote == ')' || quote == ']' {
				if start = matchOpen(left[:len(left)-1]); start < 0 {
					return nearest, found
				}
			}
			for start > 0 && (isAlnum(left[start-1]) || strings.IndexByte("_$.", left[start-1]) >= 0 || left[start-1] >= utf8.RuneSelf) {
				start--
			}
			if start == len(left) {
				return nearest, found
			}
			if name, ok := readName(left[start:]); ok {
				if SecretName(name) {
					return name, true
				}
				if !found {
					nearest, found = name, true
				}
			}
		}
		left = strings.TrimRight(left[:start], " \t\r\n")
		switch {
		case strings.HasSuffix(left, "||"), strings.HasSuffix(left, "??"):
			left = left[:len(left)-2]
		case strings.HasSuffix(left, "or") && len(left) > 2 && isSpace(left[len(left)-3]):
			left = left[:len(left)-2]
		default:
			return nearest, found
		}
	}
}

// readAhead returns the name of a credential read that follows the literal
// ending at next in the same ||, ?? or or chain, past any other operands,
// within maxBinding bytes: "…" or os.getenv("DB_PASSWORD"), "a" || cached ||
// process.env.API_TOKEN. The Rust engine names every operand of such a
// chain (secrets::or_chain).
func readAhead(text string, next int) (string, bool) {
	window := text[next:min(len(text), next+maxBinding)]
	for {
		window = strings.TrimLeft(window, " \t")
		switch {
		case strings.HasPrefix(window, "||"), strings.HasPrefix(window, "??"):
			window = window[2:]
		case strings.HasPrefix(window, "or") && len(window) > 2 && isSpace(window[2]):
			window = window[3:]
		default:
			return "", false
		}
		window = strings.TrimLeft(window, " \t")
		if window == "" {
			return "", false
		}
		if quote := window[0]; strings.IndexByte("\"'`", quote) >= 0 {
			end := closingQuote(window, 1, quote)
			if end < 0 {
				return "", false
			}
			window = window[end+1:]
			continue
		}
		k := 0
		for k < len(window) && (isAlnum(window[k]) || strings.IndexByte("_$.", window[k]) >= 0 || window[k] >= utf8.RuneSelf) {
			k++
		}
		if k == 0 && window[0] != '(' {
			return "", false
		}
		operand := window[:k]
		// A call or subscript after the name, or a grouping parenthesis.
		if k < len(window) && (window[k] == '(' || window[k] == '[') {
			closeAt, depth := -1, 0
			for at := k; at < len(window) && closeAt < 0; at++ {
				switch window[at] {
				case '(', '[':
					depth++
				case ')', ']':
					if depth--; depth == 0 {
						closeAt = at
					}
				case '"', '\'', '`':
					if end := closingQuote(window, at+1, window[at]); end > at {
						at = end
					}
				}
			}
			if closeAt < 0 {
				return "", false
			}
			operand = window[:closeAt+1]
		}
		if name, ok := readName(operand); ok && SecretName(name) {
			return name, true
		}
		window = window[len(operand):]
	}
}

// labelNamesAttribute reports whether a literal bound by before is the
// default or value attribute of an HCL block whose label is
// credential-shaped (variable "api_token" { default = "…" }, output too).
func (state *scanState) labelNamesAttribute(before string) bool {
	head := strings.TrimRight(strings.TrimRight(before, " \t"), "=")
	if attr := trailingIdentifier(strings.TrimRight(head, " \t")); attr != "default" && attr != "value" {
		return false
	}
	if len(state.stack) == 0 {
		return false
	}
	open := state.openers[state.stack[len(state.stack)-1]].pos
	if state.text[open] != '{' {
		return false
	}
	line := strings.TrimSpace(state.text[max(0, open-maxBinding):open])
	if at := strings.LastIndexByte(line, '\n'); at >= 0 {
		line = strings.TrimSpace(line[at+1:])
	}
	kind, label, ok := strings.Cut(line, " ")
	if !ok || (kind != "variable" && kind != "output") {
		return false
	}
	name, ok := quotedContent(label)
	return ok && SecretName(name)
}

// maxBinding bounds how far before a literal Source looks for the name it is
// bound to; a name, its annotation and a list opener are short.
const maxBinding = 512

// bindingPrefix returns the text a literal at i is bound by: the text before
// it, reading back over whitespace and line breaks (password =\n "…"), list
// separators and earlier elements (passwords = ["a", "b"]), and a Python
// string prefix (password=r"…"), within maxBinding bytes.
func bindingPrefix(text string, i int, closes bool) string {
	p := text[max(0, i-maxBinding):i]
	before := p
	// Earlier elements are crossed only on the way to a list opener: in an
	// object or argument list the literal before a comma belongs to another
	// key, so the binding is the literal's own prefix.
	elements := 0 // earlier literals crossed on the way back
	for crossed := false; ; {
		trimmed := strings.TrimRight(p, " \t\r\n")
		switch {
		case strings.HasSuffix(trimmed, "["):
			return bindingWord(strings.TrimRight(trimmed[:len(trimmed)-1], " \t\r\n") + " ")
		case strings.HasSuffix(trimmed, ","):
			p, crossed = trimmed[:len(trimmed)-1], true
			continue
		case strings.HasSuffix(trimmed, "*/") && strings.Contains(trimmed, "/*"):
			// A block comment between the binding and the literal,
			// password = /* fallback */ "…", is read past.
			p = trimmed[:strings.LastIndex(trimmed, "/*")]
			if !crossed {
				before = p
			}
			continue
		case trimmed != "" && strings.IndexByte("\"'`", trimmed[len(trimmed)-1]) >= 0:
			quote := trimmed[len(trimmed)-1]
			open := strings.LastIndexByte(trimmed[:len(trimmed)-1], quote)
			if open < 0 {
				return bindingWord(before)
			}
			// A two-element pair whose first element names the second,
			// ("secret", "…") or ["token", "…"]: the name binds the value.
			// Exactly two: the key opens the tuple and the value closes it
			// (closes), so ("password", "api_key", "token") stays readable.
			elements++
			if crossed && closes && elements == 1 {
				// A call's argument list is no pair: f("password", "value").
				opener := strings.TrimRight(trimmed[:open], " \t\r\n")
				call := len(opener) >= 2 && (isAlnum(opener[len(opener)-2]) || strings.IndexByte("_$)]", opener[len(opener)-2]) >= 0)
				if !call && (strings.HasSuffix(opener, "(") || strings.HasSuffix(opener, "[")) {
					if name := trimmed[open+1 : len(trimmed)-1]; SecretName(name) {
						return name + " = "
					}
				}
			}
			p = trimmed[:open]
			if !crossed {
				// An adjacent literal, password="" "…": implicit concatenation
				// continues the same value, so its binding is this one's.
				before = p
			}
			continue
		case !crossed && strings.HasSuffix(trimmed, "("):
			// A grouping parenthesis, password=("…"): read past it when an
			// assignment precedes it; a call keeps its own prefix.
			if head := strings.TrimRight(trimmed[:len(trimmed)-1], " \t\r\n"); strings.HasSuffix(head, "=") || strings.HasSuffix(head, ":") {
				before = head + " "
			}
		}
		return bindingWord(before)
	}
}

// bindingWord drops a Python string prefix (r, b, f, u, rb, …) that sits
// right before the quote, and reads a binding on the previous line
// (password =\n    "…") when nothing precedes the literal on its own.
func bindingWord(prefix string) string {
	if word := trailingIdentifier(prefix); len(word) > 0 && len(word) <= 2 && len(word) < len(prefix) &&
		strings.Trim(strings.ToLower(word), "rbfu") == "" {
		prefix = prefix[:len(prefix)-len(word)]
	}
	trimmed := strings.TrimRight(prefix, " \t")
	if newline := strings.LastIndexByte(trimmed, '\n'); newline >= 0 && strings.TrimSpace(trimmed[newline+1:]) == "" {
		// Only indentation on the literal's line: the binding ends the line above.
		above := strings.TrimRight(trimmed[:newline], " \t\r")
		// An explicit line continuation (password = \) joins the lines.
		if strings.HasSuffix(above, `\`) {
			above = strings.TrimRight(above[:len(above)-1], " \t")
		}
		if line := strings.LastIndexByte(above, '\n'); line >= 0 {
			above = above[line+1:]
		}
		return above + " "
	}
	if line := strings.LastIndexByte(prefix, '\n'); line >= 0 {
		return prefix[line+1:]
	}
	return prefix
}

// maxRunPieces bounds how many literals one run joins; the Rust engine uses
// the same bound (secrets::MAX_RUN_PIECES). A longer run is still consumed
// whole, so the scan stays linear, and is masked whole: the bound fails
// closed.
const maxRunPieces = 4096

// maxRunGroups bounds how deeply grouping parentheses nest inside one run.
const maxRunGroups = 16

// literalRun extends a run of string literals from the literal ending at
// next: the following literal joins it when only whitespace, line breaks,
// comments and at most one '+' separate them (a Python string prefix may lead
// it). It returns the pieces' content spans, the bodies of the comments the
// run was joined across, the index just past the run, and whether the run
// exceeded maxRunPieces.
//
// No window bounds the gap between two pieces, so a long comment cannot
// split a value. The scan stays linear: the gap after a piece is read once
// here and once more by Source's own loop when no piece follows, and a gap
// precedes at most one piece; an unclosed block comment is remembered
// (state.unclosed) so it is searched for once.
func literalRun(text string, start int, pieces [][2]int, next int, state *scanState) ([][2]int, int, [][2]int, bool) {
	var comments [][2]int
	// A ')' that closes a grouping parenthesis holding nothing but the run
	// so far, ("mysql://app:" + "…") + "@h", is crossed when '+' and a piece
	// follow it; the bracket it closes is popped then. crossed counts the
	// groups that open right around the first literal.
	crossed := state.groupsAround(start)
	// Grouping parentheses after a '+' ("u:" + ("pw@h")) join when the
	// group closes holding literals only; otherwise the run ends before the
	// outermost open group, as the Rust engine flattens a + chain. A joined
	// group is balanced inside the run, so the bracket stack stays right.
	// Text after an open group can be read again by the run of a literal
	// inside it, once per level, so groups nest at most maxRunGroups deep
	// and the scan stays linear.
	depth, groupPieces, groupNext, groupComments := 0, 0, 0, 0
	// The outer groups crossed are popped only once the run is final, and
	// only those inside it: a failed group rolls the run back before a ')'
	// crossed after it opened, and Source's loop then closes that one.
	var crossedCloses []int
	done := func() ([][2]int, int, [][2]int, bool) {
		if depth > 0 {
			pieces, next, comments = pieces[:groupPieces], groupNext, comments[:groupComments]
		}
		for _, close := range crossedCloses {
			if close < next {
				state.track(close, close+1)
			}
		}
		return pieces, next, comments, len(pieces) > maxRunPieces
	}
	for {
		j, plus := next, false
		var gap [][2]int // comments in this gap, kept only if a piece follows
		var closes []int // outer groups this gap closes, crossed only if a piece follows
	gapScan:
		for j < len(text) {
			*state.steps++
			switch {
			case text[j] == ' ' || text[j] == '\t' || text[j] == '\r' || text[j] == '\n':
				j++
			case text[j] == '+' && !plus && (j+1 >= len(text) || text[j+1] != '+' && text[j+1] != '='):
				plus = true
				j++
			case text[j] == '(' && plus && depth < maxRunGroups:
				if depth == 0 {
					groupPieces, groupNext, groupComments = len(pieces), next, len(comments)
				}
				depth++
				j++
			case text[j] == ')' && depth > 0:
				// The group closes after a piece: it is part of the run.
				depth--
				comments = append(comments, gap...)
				gap = nil
				j++
				next = j
			case text[j] == ')' && depth == 0 && crossed > 0 && !plus:
				closes = append(closes, j)
				crossed--
				j++
			case state.syntax.slashes && strings.HasPrefix(text[j:], "/*") && !state.unclosed["/*"]:
				// A comment between the pieces, "u:" + /* note */ "pw@h".
				end := strings.Index(text[j+2:], "*/")
				*state.steps += searched(end, len(text)-j-2)
				if end < 0 {
					state.unclosed["/*"] = true
					break gapScan
				}
				gap = append(gap, [2]int{j + 2, j + 2 + end})
				j += 2 + end + 2
			case state.syntax.slashes && strings.HasPrefix(text[j:], "//") || state.syntax.hash && !state.syntax.guess && text[j] == '#':
				body := j + 1
				if text[j] == '/' {
					body = j + 2
				}
				end := strings.IndexByte(text[j:], '\n')
				*state.steps += searched(end, len(text)-j)
				if end < 0 {
					break gapScan // the comment runs to the end: no piece follows
				}
				gap = append(gap, [2]int{body, j + end})
				j += end
			default:
				break gapScan
			}
		}
		k := j
		for k < len(text) && k-j < 2 && strings.IndexByte("rbfuRBFU", text[k]) >= 0 {
			k++
		}
		// Adjacent literals with nothing between them join only in Python
		// ("a""b"); elsewhere a doubled quote is an escape ('it''s').
		if k >= len(text) || strings.IndexByte("\"'`", text[k]) < 0 || (j == next && k == j && !state.syntax.fstrings) {
			return done()
		}
		if len(closes) > 0 && !plus {
			// A closed group is followed by '+' and a piece, or by nothing.
			return done()
		}
		from, to, after, ok := literalAt(text, k, state)
		*state.steps += max(after, k+1) - k
		if !ok {
			return done()
		}
		crossedCloses = append(crossedCloses, closes...)
		pieces, next = append(pieces, [2]int{from, to}), after
		comments = append(comments, gap...)
	}
}

// searched is how many bytes a search read: up to its match, or all n.
func searched(at, n int) int {
	if at < 0 {
		return n
	}
	return at + 1
}

type maskedPiece struct {
	from, to int
	masked   string
}

// maskRun applies the shared rule to a run of literal pieces bound by
// before: under a credential-shaped binding, inside a bracket that is the
// value of one (enclosed: credentials={"primary": …}), or when the joined
// text has a credential's shape, every piece is masked; otherwise each piece is masked
// line by line (maskLiteral).
func maskRun(text, before string, enclosed bool, pieces [][2]int) []maskedPiece {
	var joined strings.Builder
	for _, piece := range pieces {
		joined.WriteString(text[piece[0]:piece[1]])
	}
	whole := secretKey(before) || enclosed || (len(pieces) > 1 && (SecretText(joined.String()) || dsnAt(strings.TrimSpace(joined.String()))))
	var out []maskedPiece
	for _, piece := range pieces {
		content := text[piece[0]:piece[1]]
		var masked string
		var changed bool
		if whole {
			masked, changed = maskLines(content)
		} else {
			masked, changed = maskLiteral(before, content)
		}
		if changed {
			out = append(out, maskedPiece{piece[0], piece[1], masked})
		}
	}
	return out
}

// maskLines masks every non-blank line of a literal's content, keeping its
// indentation and line breaks.
func maskLines(content string) (string, bool) {
	lines := strings.Split(content, "\n")
	changed := false
	for index, line := range lines {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || trimmed == Marker || onlyAsterisks(trimmed) {
			continue
		}
		lead := line[:len(line)-len(strings.TrimLeft(line, " \t"))]
		lines[index] = lead + mask(line[len(lead):])
		changed = true
	}
	return strings.Join(lines, "\n"), changed
}

// SecretLine reports whether a line binds a credential-shaped name to a
// value that reads as a credential: NAME=value (env, ini, properties, also
// after "export ") or name: value (YAML, also as a "- " list item). The
// value is one token of token characters with a letter and a digit, so
// password: str or token=TOKEN stay readable. The Rust engine applies the
// same rule (secrets::secret_lines).
func SecretLine(line string) bool {
	_, _, ok := secretLineValue(line)
	return ok
}

// secretLineValue returns the span of the value a credential line binds.
func secretLineValue(line string) (int, int, bool) {
	offset := len(line) - len(strings.TrimLeft(line, " \t"))
	rest := line[offset:]
	for _, prefix := range []string{"- ", "export "} {
		if tail, ok := strings.CutPrefix(rest, prefix); ok {
			offset, rest = offset+len(prefix), tail
		}
	}
	name := 0
	for name < len(rest) && (isAlnum(rest[name]) || rest[name] >= utf8.RuneSelf || strings.IndexByte("_.-", rest[name]) >= 0) {
		name++
	}
	if name == 0 || !SecretName(rest[:name]) {
		return 0, 0, false
	}
	after := rest[name:]
	spaced := strings.TrimLeft(after, " \t")
	switch {
	case strings.HasPrefix(spaced, "="):
	case strings.HasPrefix(spaced, ":") && len(spaced) > 1 && (spaced[1] == ' ' || spaced[1] == '\t'):
	default:
		return 0, 0, false
	}
	value := strings.Trim(spaced[1:], " \t\r")
	if len(value) >= 2 && (value[0] == '"' || value[0] == '\'') && value[len(value)-1] == value[0] {
		value = value[1 : len(value)-1]
	}
	if !bareCredential(value) {
		return 0, 0, false
	}
	start := offset + name + len(after) - len(spaced) + 1
	at := strings.Index(line[start:], value)
	if at < 0 {
		return 0, 0, false
	}
	return start + at, start + at + len(value), true
}

// maskLiteral masks a literal's content as Source describes, given the text
// before it on its opening line.
func maskLiteral(before, content string) (string, bool) {
	if content == "" {
		return content, false
	}
	lines := strings.Split(content, "\n")
	all := secretKey(before)
	changed := false
	inKey := false
	for index, line := range lines {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" || trimmed == Marker || onlyAsterisks(trimmed) {
			continue
		}
		if strings.HasPrefix(trimmed, "-----BEGIN") && strings.Contains(trimmed, "PRIVATE KEY") {
			inKey = true
		}
		if all || inKey || SecretText(line) || dsnAt(trimmed) {
			lead := line[:len(line)-len(strings.TrimLeft(line, " \t"))]
			lines[index] = lead + mask(line[len(lead):])
			changed = true
		} else if from, to, ok := secretLineValue(line); ok {
			// token=… or password: … as a line of a heredoc or multi-line
			// string: the value is masked, the name stays.
			lines[index] = line[:from] + mask(line[from:to]) + line[to:]
			changed = true
		}
		if inKey && strings.HasPrefix(trimmed, "-----END") {
			inKey = false
		}
	}
	if !changed {
		return content, false
	}
	return strings.Join(lines, "\n"), true
}

// commentBody returns the index just past a line-comment marker at i (#
// or //, after a blank or at the start of a line) in a file with the given
// syntax, or i. When the syntax is guessed, a '#' that starts an identifier
// is a JavaScript private field (#privateKey = `…`), a '#[' an attribute
// (PHP, Rust), and a '//' after an
// operand on a line with an odd number of triple quotes is Python floor
// division (n // 2 and a triple-quoted string): neither is a comment. The
// line's parity is counted once per line, so the scan stays linear.
func (state *scanState) commentBody(syntax commentSyntax, i int) int {
	text := state.text
	if !syntax.inline && i > 0 && text[i-1] != ' ' && text[i-1] != '\t' && text[i-1] != '\n' {
		return i
	}
	switch {
	case syntax.hash && text[i] == '#':
		// PHP allows #note without whitespace, but #[ opens an attribute.
		if syntax.guess && i+1 < len(text) && (text[i+1] == '[' ||
			!syntax.inline && (isAlnum(text[i+1]) || text[i+1] == '_' || text[i+1] == '$')) {
			return i
		}
		return i + 1
	case syntax.slashes && strings.HasPrefix(text[i:], "//"):
		if !syntax.guess {
			return i + 2
		}
		*state.steps += min(i, maxBinding)
		before := strings.TrimRight(text[max(0, i-maxBinding):i], " \t")
		operand := before != "" && (isAlnum(before[len(before)-1]) || strings.IndexByte("_)]", before[len(before)-1]) >= 0)
		if operand && state.lineOpensTriple(i) {
			return i
		}
		return i + 2
	}
	return i
}

// lineOpensTriple reports whether the line holding i has an odd number of
// double or single triple quotes, counted once per line.
func (state *scanState) lineOpensTriple(i int) bool {
	if i < state.parityStart || i >= state.parityEnd || state.parityEnd == 0 {
		start := strings.LastIndexByte(state.text[:i], '\n') + 1
		end := strings.IndexByte(state.text[i:], '\n')
		if end < 0 {
			end = len(state.text)
		} else {
			end += i
		}
		line := state.text[start:end]
		*state.steps += 3 * (end - start + 1)
		state.parityStart, state.parityEnd = start, end+1
		state.parityOdd = strings.Count(line, `"""`)%2 == 1 || strings.Count(line, "'''")%2 == 1
	}
	return state.parityOdd
}

const regexPrefix = "=([,:!&|?{};"

// regexLiteralEnd returns the index of the closing '/' of a JavaScript-style
// regular expression literal that opens at i and holds a quote, and the index
// just past its flags, or i, i. A '/' opens one
// only where an expression starts (after = ( [ , : ! & | ? { } ; or at the
// start of a line) and not as a comment (// or /*). The body ends at an
// unescaped '/' outside a character class on the same line, within 256 bytes;
// a body with no quote is left to the ordinary scan, so a path such as
// key: /usr/bin is unaffected.
func regexLiteralEnd(text string, i, prefixEnd int) (closing, end int) {
	if text[i] != '/' || i+1 >= len(text) || text[i+1] == '/' || text[i+1] == '*' {
		return i, i
	}
	// Python's positional-only marker, f(a, /, b): a '/' followed by a
	// separator is no regex.
	if after := strings.TrimLeft(text[i+1:min(len(text), i+66)], " \t"); after == "" || after[0] == ',' || after[0] == ')' {
		return i, i
	}
	before := strings.TrimRight(text[max(0, prefixEnd-64):prefixEnd], " \t")
	if before != "" && !strings.HasSuffix(before, "\n") && strings.IndexByte(regexPrefix, before[len(before)-1]) < 0 {
		return i, i
	}
	quoted, class := false, false
	for j := i + 1; j < len(text) && j < i+256; j++ {
		switch b := text[j]; {
		case b == '\n':
			return i, i
		case b == '\\':
			j++
		case b == '[':
			class = true
		case b == ']':
			class = false
		case b == '"' || b == '\'' || b == '`':
			quoted = true
		case b == '/' && !class:
			if !quoted || !regexQuotesConsistent(text, i+1, j) {
				return i, i
			}
			end := j + 1
			for end < len(text) && isAlnum(text[end]) {
				end++
			}
			return j, end
		}
	}
	return i, i
}

// regexQuotesConsistent reports whether reading text[from:to] as a regex
// body leaves the rest of its line with balanced quotes of every kind the
// body holds an odd number of. A body such as /"/ is a regex only if the
// line after it pairs up (password = "…"); a "regex" whose closing '/' sat
// inside a string (HOME=/app TOKEN="ab/cd") leaves a dangling quote behind
// it, and the ordinary scan reads the line instead.
func regexQuotesConsistent(text string, from, to int) bool {
	// Looking at most maxBareToken bytes ahead keeps a long line of
	// candidates linear.
	line := text[to+1 : min(len(text), to+1+maxBareToken)]
	if newline := strings.IndexByte(line, '\n'); newline >= 0 {
		line = line[:newline]
	}
	for _, quote := range []byte{'"', '\'', '`'} {
		if strings.Count(text[from:to], string(quote))%2 == 1 && strings.Count(line, string(quote))%2 == 1 {
			return false
		}
	}
	return true
}

// closingTemplate returns the index of the backtick that closes a template
// literal opened just before from, following ${ … } interpolations and the
// templates and strings nested in them (`${`x`}`), or -1 when the text ends
// first. One pass with a stack of open templates and interpolations.
func closingTemplate(text string, from int) int {
	type frame struct {
		template bool
		depth    int
	}
	stack := []frame{{template: true}}
	for i := from; i < len(text); i++ {
		top := &stack[len(stack)-1]
		c := text[i]
		if top.template {
			switch {
			case c == '\\':
				i++
			case c == '`':
				stack = stack[:len(stack)-1]
				if len(stack) == 0 {
					return i
				}
			case c == '$' && i+1 < len(text) && text[i+1] == '{':
				stack = append(stack, frame{depth: 1})
				i++
			}
			continue
		}
		switch c {
		case '{':
			top.depth++
		case '}':
			if top.depth--; top.depth == 0 {
				stack = stack[:len(stack)-1]
			}
		case '`':
			stack = append(stack, frame{template: true})
		case '"', '\'':
			// A quote with no closer on its line: the rest of the line is
			// skipped, so a line of unclosed quotes is read once.
			if end := closingQuote(text, i+1, c); end > i {
				i = end
			} else if newline := strings.IndexByte(text[i:], '\n'); newline >= 0 {
				i += newline
			} else {
				return -1
			}
		}
	}
	return -1
}

// fStringPrefix reports whether the quote at i opens a Python f-string: the
// letters right before it are f, rf or fr in any case (F, Rf, fR, RF, …),
// not part of a longer name.
func fStringPrefix(text string, i int) bool {
	start := i
	for start > 0 && i-start < 3 && (isAlnum(text[start-1]) || text[start-1] == '_') {
		start--
	}
	switch strings.ToLower(text[start:i]) {
	case "f", "rf", "fr":
		return true
	}
	return false
}

// closingFString returns the index of the quote that closes a Python
// f-string opened just before from, following its {…} replacement fields,
// where Python 3.12 allows the same quote again (f"{str("x")}"), and the
// strings inside them; {{ is a literal brace. -1 when the line ends first.
func closingFString(text string, from int, quote byte) int {
	depth := 0
	for i := from; i < len(text); i++ {
		c := text[i]
		switch {
		case c == '\n':
			return -1
		case c == '\\':
			i++
		case depth == 0 && c == quote:
			return i
		case c == '{':
			if depth == 0 && i+1 < len(text) && text[i+1] == '{' {
				i++
			} else {
				depth++
			}
		case c == '}' && depth > 0:
			depth--
		case depth > 0 && (c == '"' || c == '\''):
			if end := closingQuote(text, i+1, c); end > i {
				i = end
			} else {
				return -1
			}
		}
	}
	return -1
}

// closingTriple returns the index of the triple quote that closes a literal
// opened just before from, skipping backslash escapes (x\"""y does not close
// a \"\"\" string), or -1 when the text ends first.
func closingTriple(text string, from int, delim string) int {
	for i := from; i < len(text); i++ {
		switch {
		case text[i] == '\\':
			i++
		case strings.HasPrefix(text[i:], delim):
			return i
		}
	}
	return -1
}

// closingQuote returns the index of the quote that closes a literal opened
// just before from, skipping backslash escapes, or -1 when the line or the
// text ends first, so an unbalanced quote on one line is left alone.
func closingQuote(text string, from int, quote byte) int {
	for i := from; i < len(text); i++ {
		switch text[i] {
		case '\\':
			i++
		case '\n':
			return -1
		case quote:
			return i
		}
	}
	return -1
}

// closingBacktick returns the index of the backtick that closes a backtick
// string opened just before from, across lines, or -1. escapes says a
// backslash escapes the next byte (a JavaScript template); a Go raw string
// has no escapes (`dir\`).
func closingBacktick(text string, from int, escapes bool) int {
	for i := from; i < len(text); i++ {
		switch text[i] {
		case '\\':
			if escapes {
				i++
			}
		case '`':
			return i
		}
	}
	return -1
}

// secretKey reports whether the text before a string literal binds it to a
// credential-shaped name (password = "…", "api_key": "…", secret: str = "…")
// or to a computed key ((local.name) = "…", "${var.name}" = "…").
func secretKey(before string) bool {
	head := strings.TrimRight(before, " \t")
	key := strings.TrimRight(head, "=:!>")
	if key == head {
		return false
	}
	assign := head[len(key):] == "="
	head = strings.TrimRight(key, " \t")
	// A typed parameter or field, secret: Optional[str] = "…" or
	// token: string | null = "…": the name precedes the whole annotation.
	if assign {
		if name, ok := annotatedName(head); ok && SecretName(name) {
			return true
		}
	}
	if strings.HasSuffix(head, ")") {
		// Only a plain assignment: (x) => "…" is an arrow function.
		if !assign {
			return false
		}
		// The computed key's own opening parenthesis, matched over nested
		// calls: (lower(local.name)) = "…".
		open, depth := -1, 0
		for k := len(head) - 1; k >= 0 && open < 0; k-- {
			switch head[k] {
			case ')':
				depth++
			case '(':
				if depth--; depth == 0 {
					open = k
				}
			}
		}
		prefix := strings.TrimRight(head[:max(open, 0)], " \t")
		return open >= 0 && (prefix == "" || strings.HasSuffix(prefix, "{") || strings.HasSuffix(prefix, ","))
	}
	if quote := head; len(quote) >= 2 && (quote[len(quote)-1] == '"' || quote[len(quote)-1] == '\'') {
		open := strings.LastIndexByte(quote[:len(quote)-1], quote[len(quote)-1])
		if open < 0 {
			return false
		}
		name := quote[open+1 : len(quote)-1]
		return SecretName(name) || strings.Contains(name, "${") || strings.Contains(name, "%{")
	}
	name := trailingIdentifier(head)
	if !SecretName(name) {
		return false
	}
	// A bare `name:` is a key, an annotation or a keyword argument (YAML
	// `- password: …`, Ruby `connect password: …`) except after a condition,
	// lambda or ternary: there it is a condition or a parameter, and what
	// follows is no value of it (if password: log("checked"),
	// lambda token: fn("x"), ok ? token : "y").
	if operator := strings.TrimSpace(before[len(key):]); operator == ":" {
		lead := strings.TrimRight(head[:len(head)-len(name)], " \t")
		if strings.HasSuffix(lead, "?") {
			return false
		}
		switch trailingIdentifier(lead) {
		case "if", "elif", "while", "lambda", "else", "and", "or", "not", "return", "case":
			return false
		}
	}
	return true
}

// annotatedName returns the name of the last parameter or field in head
// when it carries a type annotation (name: T, name?: T), reading back over
// brackets to the parameter's start: a top-level comma or an unmatched
// opening bracket.
func annotatedName(head string) (string, bool) {
	depth, colon := 0, -1
	for i := len(head) - 1; i >= 0; i-- {
		switch head[i] {
		case ')', ']', '}', '>':
			depth++
		case '(', '[', '{', '<':
			if depth == 0 {
				return annotatedSplit(head[i+1:], colon-i-1, colon >= 0)
			}
			depth--
		case ',':
			if depth == 0 {
				return annotatedSplit(head[i+1:], colon-i-1, colon >= 0)
			}
		case ':':
			if depth == 0 {
				colon = i
			}
		}
	}
	return annotatedSplit(head, colon, colon >= 0)
}

func annotatedSplit(param string, colon int, found bool) (string, bool) {
	if !found || colon < 0 || colon > len(param) {
		return "", false
	}
	name := strings.TrimRight(param[:colon], " \t?")
	return trailingIdentifier(name), name != ""
}

// trailingIdentifier returns the identifier that ends text, letters outside
// ASCII included. SecretName normalizes the whole name before matching.
func trailingIdentifier(text string) string {
	i := len(text)
	for i > 0 && (isAlnum(text[i-1]) || text[i-1] == '_' || text[i-1] == '-' || text[i-1] == '$' || text[i-1] >= utf8.RuneSelf) {
		i--
	}
	return text[i:]
}

func mask(content string) string {
	if len(content) >= len(Marker) {
		return Marker
	}
	return strings.Repeat("*", len(content))
}

func onlyAsterisks(text string) bool {
	return strings.Trim(text, "*") == ""
}

// bidiControls are the embedding, override, isolate and mark characters that
// reorder how a line is drawn without taking a column of their own.
func bidiControl(r rune) bool {
	switch {
	case r >= '‪' && r <= '‮', r >= '⁦' && r <= '⁩':
		return true
	}
	return r == '‎' || r == '‏' || r == '؜'
}

// Controls neutralises bidirectional control characters and chat-template
// control tokens in quoted source and reports whether it changed anything. A
// bidi control becomes U+FFFD (U+061C, two bytes wide, becomes "??"), and
// the angle brackets of a token such as <|im_start|> or <start_of_turn>
// become square brackets, so the line reads in byte order and no template
// delimiter survives. The text keeps its length.
func Controls(text string) (string, bool) {
	if !strings.ContainsAny(text, "<‪‫‬‭‮⁦⁧⁨⁩‎‏؜") {
		return text, false
	}
	var out strings.Builder
	changed := false
	for i := 0; i < len(text); {
		if n := chatToken(text[i:]); n > 0 {
			out.WriteByte('[')
			out.WriteString(text[i+1 : i+n-1])
			out.WriteByte(']')
			i += n
			changed = true
			continue
		}
		r, size := utf8.DecodeRuneInString(text[i:])
		if bidiControl(r) {
			if size == 2 {
				out.WriteString("??")
			} else {
				out.WriteRune(utf8.RuneError)
			}
			changed = true
		} else {
			out.WriteString(text[i : i+size])
		}
		i += size
	}
	if !changed {
		return text, false
	}
	return out.String(), true
}

// chatToken returns the length of a chat-template control token at the start
// of text, or 0: <|name|>, its full-width form <｜name｜>, and the
// <start_of_turn> / <end_of_turn> pair.
func chatToken(text string) int {
	if !strings.HasPrefix(text, "<") {
		return 0
	}
	for _, fixed := range []string{"<start_of_turn>", "<end_of_turn>"} {
		if strings.HasPrefix(text, fixed) {
			return len(fixed)
		}
	}
	for _, bar := range []string{"|", "｜"} {
		if !strings.HasPrefix(text[1:], bar) {
			continue
		}
		body := text[1+len(bar):]
		// A token body is at most 64 bytes: look no further, so a file full of
		// the <| operator (Elm, F#, Haskell) stays linear.
		end := strings.Index(body[:min(len(body), 64+len(bar)+1)], bar+">")
		if end <= 0 || end > 64 || strings.ContainsAny(body[:end], " \t\r\n<>|") {
			continue
		}
		return 1 + len(bar) + end + len(bar) + 1
	}
	return 0
}

func allDigits(text string) bool {
	for i := 0; i < len(text); i++ {
		if text[i] < '0' || text[i] > '9' {
			return false
		}
	}
	return true
}

func isAlnum(b byte) bool {
	return b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z' || b >= '0' && b <= '9'
}

func isDigit(b byte) bool {
	return b >= '0' && b <= '9'
}

func isTokenByte(b byte) bool {
	return isAlnum(b) || b == '_' || b == '-'
}

func isSpace(b byte) bool {
	return b == ' ' || b == '\t' || b == '\r' || b == '\n'
}
