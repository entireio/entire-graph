package redact

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"golang.org/x/text/unicode/norm"
)

func TestCommentedCredentialBindings(t *testing.T) {
	// The same syntax must leave the ordinary binding and the comment
	// readable. Ranges are in the original source even after long comments.
	for _, tc := range []struct{ path, pattern string }{
		{"app.py", "def f(NAME # note\n = 'VALUE'): pass"},
		{"app.py", "def f(NAME\n # note\n = 'VALUE'): pass"},
		{"app.py", "def f(NAME# note\n # second\n = 'VALUE'): pass"},
		{"app.py", "def f(NAME: str # note\n = 'VALUE'): pass"},
		{"app.py", "def f(NAME = # note\n 'VALUE'): pass"},
		{"app.js", "function f(NAME// note\n = 'VALUE') {}"},
		{"app.js", "function f(NAME/* note */='VALUE') {}"},
		{"app.js", "function f(NAME /* note */ /* next */ = /* last */ 'VALUE') {}"},
		{"app.js", "function f({NAME /* note */: local = 'VALUE'}) {}"},
		{"app.js", "function f({[\"NAME\"]: local = 'VALUE'}) {}"},
		{"app.js", "function f({NAME: {inner: local = 'VALUE'} = {}}) {}"},
		{"app.ts", "function f({\"NAME\" /* note */: local = 'VALUE'}: Opt) {}"},
		{"app.js", "function f(x/**/=/\"/, NAME=\"VALUE\", mode=\"west\") {}"},
		{"app.js", "function f(x=/**//\"/, NAME=\"VALUE\", mode=\"west\") {}"},
		{"app.js", "function f(x=/\"/, NAME=\"VALUE\", mode=\"west\") {}"},
		{"app.ts", "function f(x/*a*/=/*b*//[']/g, NAME='VALUE', mode='west') {}"},
		{"app.js", "function f({NAME, region} = {region: 'west', NAME: 'VALUE'}) {}"},
		{"app.js", "function f({source: NAME, region} = {region: 'west', source: 'VALUE'}) {}"},
		{"app.ts", "function f({source: NAME, region}: Options = {region: 'west', source: 'VALUE'}) {}"},
		{"app.ts", "function f([NAME, mode]: [string, string] = ['VALUE', 'west']) {}"},
		{"app.js", "function f({source: NAME} /* a */ = /* b */ {source: 'VALUE'}) {}"},
		{"app.js", "function f([NAME, region] = ['VALUE', 'west']) {}"},
		{"app.js", "function f([, /* , */ NAME, region] = ['first', 'VALUE', 'west']) {}"},
		{"app.js", "function f({cfg: [mode, NAME]} = {cfg: ['west', 'VALUE']}) {}"},
		{"app.js", "function f([mode, NAME] = (/* before */ (['west', 'VALUE']))) {}"},
		{"app.js", "function f({entry: [mode, NAME]} = {entry: cfg ?? (['west', 'VALUE'])}) {}"},
		{"app.js", "function f([mode, NAME] = cfg || ['west', 'VALUE']) {}"},
		{"app.js", "function f([mode, NAME] = enabled ? ['west', 'VALUE'] : other) {}"},
		{"app.js", "function f({key: NAME, region} = enabled ? {region: 'west'} : {key: 'VALUE'}) {}"},
		{"app.js", "function f({NAME, mode} = build('VALUE'), region = 'west') {}"},
		{"app.js", "function f({NAME: local} = build('VALUE'), region = 'west') {}"},
		{"app.js", "function f([NAME, type] = build('VALUE'), region = 'west') {}"},
		{"app.ts", "function f([mode, NAME] = ['west', 'VALUE'] as const) {}"},
		{"app.ts", "function f({key: NAME, region}: Opt = cfg ?? ({region: 'west', key: 'VALUE'} satisfies Opt)) {}"},
		{"app.kt", "fun f(NAME: String // note\n = \"VALUE\", mode: String = \"west\") {}"},
		{"app.kt", "fun f(NAME: String = // note\n \"VALUE\", mode: String = \"west\") {}"},
		{"app.kt", "fun f(NAME: String//note\n = \"VALUE\", mode: String = \"west\") {}"},
		{"app.php", "function f($NAME // note\n = 'VALUE', $mode='west') {}"},
		{"app.php", "function f($NAME = // note\n 'VALUE', $mode='west') {}"},
		{"app.php", "function f($NAME#note\n = 'VALUE', $mode='west') {}"},
		{"app.tf", "NAME /* note */ = \"VALUE\""},
		{"app.tf", "settings = { NAME/* note */=\"VALUE\" }"},
		{"app.tf", "settings = { \"NAME\" /* note */ : \"VALUE\" }"},
		{"app.tf", "NAME /* note " + strings.Repeat("x", maxBinding+1) + " */ = \"VALUE\""},
	} {
		for _, name := range []string{"contraseña", "пароль", "dbpassword", "token_über", "密码", "비밀번호", "token_type"} {
			input := strings.NewReplacer("NAME", name, "VALUE", password).Replace(tc.pattern)
			want := input
			if name != "token_type" {
				want = strings.Replace(input, password, Marker, 1)
			}
			got, changed := SourceIn(tc.path, input)
			if got != want || changed != (input != want) {
				t.Errorf("wrong masking for %s %s in %.50s", tc.path, name, tc.pattern)
			}
			if again, edited := SourceIn(tc.path, got); edited || again != got {
				t.Errorf("non-idempotent masking for %s %s", tc.path, name)
			}
			spans := SourceSpansIn(tc.path, input)
			start := strings.Index(input, password)
			if !changed && len(spans) != 0 || changed && (len(spans) != 1 || spans[0] != [2]int{start, start + len(password)}) {
				t.Errorf("wrong source offsets for %s %s", tc.path, name)
			}
		}
	}
}

func TestLongNameScanWork(t *testing.T) {
	// The two inputs differ only in whether the identifier reaches
	// through the left edge of the lookback windows.
	block := strings.Repeat("林。", 4096)
	suffix := strings.Repeat("z", maxBinding+1)
	cost := func(gap, tail string) int {
		text := block + gap + suffix + tail
		var steps int
		scan(text, commentSyntaxFor("case.js"), &steps, mask)
		return steps
	}
	one := cost("_", " = 0")
	if one < cost(" ", " = 0")+len(block) {
		t.Fatal("scan did not count the extended identifier")
	}
	// Several nearby windows cross the same run. Charge the text each
	// consumer sees, but only walk back to the start of the run once.
	many := cost("_", " = 0"+strings.Repeat(", a = 0", 12))
	if many > one+13*len(block) {
		t.Fatal("each operator scanned the entire previous identifier again")
	}
	// A quoted value also asks for the larger binding window. Its cut
	// lies inside the run already found at the assignment operator.
	quoted := strings.Join([]string{" = '", "x", "'"}, "")
	if literal := cost("_", quoted); literal < one+len(block) || literal > one+2*len(block) {
		t.Fatal("the literal lookback should reuse the operator's boundary")
	}
}

func TestJSNameCodePoints(t *testing.T) {
	for _, name := range []string{"\\u{110000}", "\\u{ffffffff}", "\\uD800", "\\uDFFF"} {
		if _, ok := unescapeJSName(name); ok {
			t.Error("invalid Unicode scalar accepted as a key")
		}
	}
	if got, ok := unescapeJSName("\\u{10ffff}"); !ok || got != "\U0010ffff" {
		t.Error("maximum Unicode scalar did not round trip")
	}
}

func TestMultilingualNames(t *testing.T) {
	var rules struct{ Suffixes, Nouns, Metadata, Qualifiers []string }
	if err := json.Unmarshal(nameRules, &rules); err != nil {
		t.Fatal(err)
	}
	if len(rules.Suffixes)+len(rules.Nouns)+len(rules.Metadata) != len(credentialNames.mask) {
		t.Fatal("duplicate normalized rule")
	}
	for _, qualifier := range rules.Qualifiers {
		if SecretName("client_secret_"+qualifier) || !SecretName("client_secret_"+qualifier+"_token_dev") {
			t.Errorf("wrong qualifier scope for %q", qualifier)
		}
	}
	for _, name := range rules.Metadata {
		if SecretName("db_" + name) {
			t.Errorf("masked metadata %q", name)
		}
	}
	for _, suffix := range rules.Suffixes {
		if !SecretName("client" + strings.ReplaceAll(suffix, "_", "")) {
			t.Errorf("missed credential suffix %q", suffix)
		}
	}
	for _, noun := range append(rules.Nouns, rules.Suffixes...) {
		for _, form := range []norm.Form{norm.NFC, norm.NFD, norm.NFKC, norm.NFKD} {
			for _, name := range []string{noun, "db_" + noun + "_prod", strings.ToUpper(noun)} {
				if !SecretName(form.String(name)) {
					t.Errorf("missed %q in normalization form %d", name, form)
				}
			}
		}
	}
	raw, err := os.ReadFile(filepath.Join("testdata", "credential-name-cases.json"))
	if err != nil {
		t.Fatal(err)
	}
	var cases struct {
		Masked, Raw, Readable []string
		Patterns              []struct {
			Case, Args string
			TypeScript bool
		}
	}
	if err := json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	if len(cases.Masked) == 0 || len(cases.Raw) == 0 || len(cases.Readable) == 0 {
		t.Fatal("empty name case table")
	}
	// The signature engine runs these same pairs. The ordinary value can
	// be a condition, a sibling, or a key consumed before a rest binding.
	if len(cases.Patterns) == 0 {
		t.Fatal("missing destructuring controls")
	}
	for _, c := range cases.Patterns {
		for _, path := range []string{"case.js", "case.ts"} {
			if c.TypeScript && path == "case.js" {
				continue
			}
			args := strings.NewReplacer("VALUE", "'"+password+"'", "CONTROL", "'west'").Replace(c.Args)
			src := "function open(" + args + ") {}"
			want := strings.ReplaceAll(src, password, Marker)
			got, changed := SourceIn(path, src)
			if !changed || got != want {
				t.Errorf("wrong mask for %s %s", path, c.Case)
			}
			if again, edited := SourceIn(path, got); edited || again != got {
				t.Errorf("unstable mask for %s %s", path, c.Case)
			}
		}
	}
	for _, name := range cases.Masked {
		for _, form := range []norm.Form{norm.NFC, norm.NFD, norm.NFKC, norm.NFKD} {
			if !SecretName(form.String(name)) || !SecretLine("export "+form.String(name)+"="+password) {
				t.Errorf("missed %q in normalization form %d", name, form)
			}
		}
	}
	// Legacy ASCII folding also applies to the spelling before composition.
	for _, name := range cases.Raw {
		if !SecretName(name) {
			t.Errorf("missed %q", name)
		}
	}
	for _, name := range cases.Readable {
		for _, form := range []norm.Form{norm.NFC, norm.NFD, norm.NFKC, norm.NFKD} {
			if SecretName(form.String(name)) {
				t.Errorf("masked %q in normalization form %d", name, form)
			}
		}
	}
	for _, name := range []string{"contraseña", "пароль", "令牌", "パスワード", "토큰"} {
		line := "export " + name + "=" + password
		if !SecretLine(line) {
			t.Errorf("missed credential line for %q", name)
		}
	}
}

// Component markup can turn a script body into plain JSX text. Spans are
// always relative to the original file, even across multiple script blocks.
func TestComponentCredentialBindings(t *testing.T) {
	raw := strings.Join([]string{"fixture", "value", "73"}, "")
	stmt := "const [mode, contraseña] = ['west', '" + raw + "'];"
	alias := "const {source: token, tag} = {source: '" + raw + "', tag: 'north'};"
	typed := "const [region, пароль]: Settings = ['east', '" + raw + "'];"
	for _, c := range []struct{ file, body string }{
		{"app.js", stmt},
		{"app.jsx", stmt + " const html = <i title='shown' />;"},
		{"app.tsx", typed + " const html = <i title='shown' />;"},
		{"app.vue", "<template><i>visible</i></template>\n<script setup>" + stmt + "</script>"},
		{"app.vue", "<script setup lang=\"ts\">" + typed + "</script>\n<style>i{display:flex}</style>"},
		{"app.svelte", "<script>" + alias + "</script>\n<h1>{tag}</h1>"},
		{"app.svelte", "<script context='module'>" + stmt + "</script>\n<script lang='ts'>" + typed + "</script>"},
		{"app.vue", "<script>\n" + alias + "\n"},
		{"app.svelte", stmt},
		{"app.vue", "<script setup lang='ts'>const {raw: token, mode} = <Opt>{mode: 'east', raw: '" + raw + "'};</script>"},
		{"app.svelte", "<script lang='ts'>const [mode, token]: Opt = opts ?? ['west', '" + raw + "']</script>"},
		{"app.svelte", "const {raw: token, mode} = {raw: '" + raw + "', mode: 'west'}; </script>"},
		{"app.js", "function f([mode, token] = ['east', '" + raw + "']"},
		{"app.vue", "<template>示例</template>\n<script setup>" + alias + "</script>\n"},
		{"app.js", "const [" + strings.Repeat(" ", maxJSBytes+1) + "password] = ['" + raw + "']; const mode = 'east'"},
		{"app.js", "const [password] = [" + strings.Repeat(" ", maxJSBytes+1) + "'" + raw + "']; const mode = 'east'"},
		{"app.js", "const [mode] = ['west'];\nconst {p:token} = {\np: " + strings.Repeat(" ", maxJSBytes+1) + "'" + raw + "'}; const tag = 'east'"},
		{"app.js", "const [password] = [" + strings.Repeat(" ", maxJSBytes+1) + "'" + raw + "']; " + stmt},
		{"app.ts", strings.Repeat("// ordinary prefix\n", 32000) + typed},
		{"app.js", strings.Repeat("// ordinary prefix\n", 32000) + strings.TrimSuffix(stmt, ";")},
		{"app.js", stmt + strings.Repeat("\n// ordinary suffix", 32000) + "\n" + alias},
	} {
		got, changed := SourceIn(c.file, c.body)
		if !changed || got != strings.ReplaceAll(c.body, raw, Marker) {
			t.Errorf("%s (%d bytes): missed binding or changed an ordinary value", c.file, len(c.body))
		}
		spans := SourceSpansIn(c.file, c.body)
		if len(spans) != strings.Count(c.body, raw) {
			t.Errorf("%s (%d bytes): wrong span count", c.file, len(c.body))
		}
		for _, span := range spans {
			if c.body[span[0]:span[1]] != raw {
				t.Errorf("%s: span does not select a bound value", c.file)
			}
		}
	}
}
