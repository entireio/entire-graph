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
	"strings"
	"unicode/utf8"
)

// Marker replaces a redacted value that is at least as long as the marker.
// A shorter value is replaced by as many asterisks, so the text never grows.
const Marker = "<redacted>"

// SecretName reports whether a setting or parameter name ends in a
// credential noun, singular or plural. Matching the end keeps names such as
// max_tokens or secret_rotation_days, whose values are not credentials,
// readable. Bare "tokens" counts only with a qualifier such as auth_tokens.
func SecretName(name string) bool {
	var folded strings.Builder
	for _, r := range name {
		switch {
		case r >= 'a' && r <= 'z', r >= '0' && r <= '9':
			folded.WriteRune(r)
		case r >= 'A' && r <= 'Z':
			folded.WriteRune(r + 'a' - 'A')
		}
	}
	word := folded.String()
	singular := strings.TrimSuffix(word, "s")
	for _, noun := range []string{
		"password", "passwd", "passphrase", "secret", "secretkey", "apikey",
		"privatekey", "accesskey", "accesskeyid", "credential", "connectionstring",
	} {
		if strings.HasSuffix(word, noun) || strings.HasSuffix(singular, noun) {
			return true
		}
	}
	if strings.HasSuffix(word, "token") {
		return true
	}
	head, ok := strings.CutSuffix(word, "tokens")
	if !ok {
		return false
	}
	for _, qualifier := range []string{
		"auth", "access", "api", "bearer", "refresh", "session", "oauth", "client",
		"secret", "id", "personal", "deploy",
	} {
		if strings.HasSuffix(head, qualifier) {
			return true
		}
	}
	return false
}

// SecretText reports whether text holds a credential by shape: a URL whose
// user information carries a password, a scheme-less DSN (user:pass@host) at
// its start, or a token in a known provider format.
func SecretText(text string) bool {
	return urlPassword(text) || dsnAt(text) || providerToken(text)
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
		segment := rest
		if end := strings.IndexAny(segment, "\"'` \t\r\n<>"); end >= 0 {
			segment = segment[:end]
		}
		if at := strings.IndexByte(segment, '@'); at >= 0 && userinfoPassword(segment[:at]) {
			return true
		}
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
			line, _, _ := strings.Cut(rest, "\n")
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
// whether it changed anything. It works a line at a time on string literals
// that open and close on one line.
func Source(text string) (string, bool) {
	if !strings.ContainsAny(text, "\"'`") {
		return text, false
	}
	var out strings.Builder
	changed := false
	for rest := text; len(rest) > 0; {
		line, tail, found := strings.Cut(rest, "\n")
		redacted, lineChanged := sourceLine(line)
		changed = changed || lineChanged
		out.WriteString(redacted)
		if found {
			out.WriteByte('\n')
		}
		rest = tail
	}
	if !changed {
		return text, false
	}
	return out.String(), true
}

func sourceLine(line string) (string, bool) {
	var out strings.Builder
	changed := false
	start := 0
	for i := 0; i < len(line); i++ {
		quote := line[i]
		if quote != '"' && quote != '\'' && quote != '`' {
			continue
		}
		end := closingQuote(line, i+1, quote)
		if end < 0 {
			break
		}
		content := line[i+1 : end]
		if content != "" && content != Marker && !onlyAsterisks(content) &&
			(SecretText(content) || secretKey(line[:i])) {
			out.WriteString(line[start : i+1])
			out.WriteString(mask(content))
			start = end
			changed = true
		}
		i = end
	}
	if !changed {
		return line, false
	}
	out.WriteString(line[start:])
	return out.String(), true
}

// closingQuote returns the index of the quote that closes a literal opened
// just before from, skipping backslash escapes, or -1 when the line ends
// first (a multi-line or unbalanced literal is left alone).
func closingQuote(line string, from int, quote byte) int {
	for i := from; i < len(line); i++ {
		switch line[i] {
		case '\\':
			i++
		case quote:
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
	if strings.HasSuffix(head, ")") {
		// Only a plain assignment: (x) => "…" is an arrow function.
		if !assign {
			return false
		}
		open := strings.LastIndexByte(head, '(')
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
	if SecretName(name) {
		return true
	}
	// A typed parameter, secret: str = "…": the name precedes the annotation.
	if name != "" && assign {
		annotated := strings.TrimRight(head[:len(head)-len(name)], " \t")
		if typed, ok := strings.CutSuffix(annotated, ":"); ok {
			return SecretName(trailingIdentifier(strings.TrimRight(typed, " \t?")))
		}
	}
	return false
}

func trailingIdentifier(text string) string {
	i := len(text)
	for i > 0 && (isAlnum(text[i-1]) || text[i-1] == '_' || text[i-1] == '-' || text[i-1] == '$') {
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
		end := strings.Index(body, bar+">")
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

func isTokenByte(b byte) bool {
	return isAlnum(b) || b == '_' || b == '-'
}

func isSpace(b byte) bool {
	return b == ' ' || b == '\t' || b == '\r' || b == '\n'
}
