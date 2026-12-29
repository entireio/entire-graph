package cli

import (
	"bytes"
	"encoding/json"
	"strings"
	"testing"

	"golang.org/x/text/unicode/norm"
)

// Queries in any script, end to end: every case runs the CLI entry point on a
// repository on disk, against the working tree and against the committed tree
// (--head), and checks the first result.

var anyScriptRepoFiles = map[string]string{
	"app/orders.py": "def 计算总价(items):\n    total = 0\n    for item in items:\n        total += item\n    return total\n\n\n" +
		"def ユーザー登録(name, email):\n    record = {\"name\": name, \"email\": email}\n    return record\n\n\n" +
		"def 사용자조회(user_id, users):\n    for user in users:\n        if user[\"id\"] == user_id:\n            return user\n    return None\n\n\n" +
		"def получить_пользователя(user_id, users):\n    found = [user for user in users if user[\"id\"] == user_id]\n    return found[0] if found else None\n",
	"app/tax.py": "def impôt(revenu, taux):\n    \"\"\"Calcule l'impôt sur le revenu.\"\"\"\n    montant = revenu * taux\n    return round(montant, 2)\n\n\n" +
		"def total_rate(amount, factor):\n    scaled = amount * factor\n    return round(scaled, 2)\n",
	"app/short.py":           "def f(x):\n    return x + 1\n\n\ndef g(y):\n    return f(y) * 2\n",
	"app/parser.py":          "class Parser:\n    def parse(self, text):\n        return text.split()\n\n\ndef parser(text):\n    return Parser().parse(text)\n",
	"pkg/__init__.py":        "",
	"pkg/util/__init__.py":   "",
	"pkg/util/strings.py":    "def slugify(value):\n    return value.lower().replace(\" \", \"-\")\n",
	"app/render.py":          "def render_page(template, context):\n    return template.format(**context)\n",
	"README.md":              "# Demo\n\n## render_page\n\nThe render_page helper renders a page template.\n",
	"app/billing.py":         "def charge_customer(customer, amount):\n    return customer.pay(amount)\n",
	"app/payments.py":        "def charge_card(card, amount):\n    return card.charge(amount)\n\n\ndef billing_summary(amount):\n    return amount\n",
	"app/strings_helpers.py": "def util_strings(values):\n    return [str(value).strip() for value in values]\n",
	"app/invoices.py":        "def billing_invoice_total(billing_lines):\n    # billing totals for billing reports\n    billing_sum = sum(line.amount for line in billing_lines)\n    return billing_sum\n",
	"app/resume.py":          "def resume(job):\n    return job.start()\n\n\ndef résumé(person):\n    return person.history()\n",
}

type anyScriptResult struct {
	SymbolName string `json:"symbol_name"`
	FilePath   string `json:"file_path"`
}

func queryFirstResult(t *testing.T, repo string, head bool, query string) (anyScriptResult, error) {
	t.Helper()
	result, _, err := queryFirstInCache(t, repo, head, query, "")
	return result, err
}

func queryFirstInCache(t *testing.T, repo string, head bool, query, cache string) (anyScriptResult, bool, error) {
	t.Helper()
	args := []string{"query", "--repo", repo, "--format", "json", "--top-k", "3", "--query", query}
	if head {
		args = append(args, "--head")
	}
	if cache != "" {
		args = append(args, "--cache-dir", cache)
	}
	out, err := runCLIInRepo(t, repo, args...)
	if err != nil {
		return anyScriptResult{}, false, err
	}
	var response struct {
		Results []anyScriptResult `json:"results"`
		Stats   struct {
			IndexCacheHit bool `json:"index_cache_hit"`
		} `json:"stats"`
	}
	if err := json.Unmarshal([]byte(out), &response); err != nil {
		t.Fatalf("query %q JSON: %v\n%s", query, err, out)
	}
	if len(response.Results) == 0 {
		return anyScriptResult{}, response.Stats.IndexCacheHit, nil
	}
	return response.Results[0], response.Stats.IndexCacheHit, nil
}

type anyScriptDef struct {
	Declarations []struct {
		SymbolName string `json:"name"`
		FilePath   string `json:"file_path"`
	} `json:"declarations"`
	FuzzyKind string `json:"fuzzy_match_kind"`
}

func defDeclarations(t *testing.T, repo, name string, extra ...string) anyScriptDef {
	t.Helper()
	out, _ := runCLIInRepo(t, repo, append([]string{"def", "--repo", repo, "--format", "json", name}, extra...)...)
	var response anyScriptDef
	if err := json.Unmarshal([]byte(out), &response); err != nil {
		t.Fatalf("def %q JSON: %v\n%s", name, err, out)
	}
	return response
}

type firstResultCase struct{ query, symbol, file string }

// Each mode starts cold. Recheck the first query after unrelated queries
// have warmed the cache to catch ranking that depends on their order.
func checkFirstResults(t *testing.T, repo string, cases []firstResultCase) {
	t.Helper()
	for _, head := range []bool{false, true} {
		cache := t.TempDir()
		for i := 0; i <= len(cases); i++ {
			tc := cases[i%len(cases)]
			got, hit, err := queryFirstInCache(t, repo, head, tc.query, cache)
			if err != nil {
				t.Errorf("query %q (head=%v): %v", tc.query, head, err)
				continue
			}
			if i == 0 && hit || i == len(cases) && !hit {
				t.Errorf("query %q (head=%v, position=%d): unexpected index cache hit=%v", tc.query, head, i, hit)
			}
			if got.SymbolName != tc.symbol || got.FilePath != tc.file {
				t.Errorf("query %q (head=%v, position=%d): first result %s in %s, want %s in %s",
					tc.query, head, i, got.SymbolName, got.FilePath, tc.symbol, tc.file)
			}
		}
	}
}

func TestQueryRankingCacheTracksDirtyWorktree(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{"m.py": "def price_before(): return 1\n"})
	cache := t.TempDir()
	check := func(head bool, want string) {
		t.Helper()
		got, _, err := queryFirstInCache(t, repo, head, "price", cache)
		if err != nil || got.SymbolName != want || got.FilePath != "m.py" {
			t.Fatalf("head=%v: got %+v, %v, want %s in m.py", head, got, err, want)
		}
	}
	check(false, "price_before")
	write(t, repo, "m.py", "def price_after(): return 2\n")
	check(false, "price_after")
	check(true, "price_before")
}

func TestQueryAnyScriptFirstResult(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	cases := []firstResultCase{
		// Chinese, Japanese, Korean and Russian, by exact name and by a
		// sentence that holds it.
		{"计算总价", "计算总价", "app/orders.py"},
		{"计算订单的总价", "计算总价", "app/orders.py"},
		{"ユーザー登録", "ユーザー登録", "app/orders.py"},
		{"ユーザー登録する関数", "ユーザー登録", "app/orders.py"},
		{"사용자조회", "사용자조회", "app/orders.py"},
		{"사용자 조회", "사용자조회", "app/orders.py"},
		{"получить_пользователя", "получить_пользователя", "app/orders.py"},
		{"получить пользователя", "получить_пользователя", "app/orders.py"},
		// Accents are folded for a name typed without them, and kept as typed.
		{"impot", "impôt", "app/tax.py"},
		{"impôt", "impôt", "app/tax.py"},
		{"resume", "resume", "app/resume.py"},
		{"résumé", "résumé", "app/resume.py"},
		// A one-letter name.
		{"f", "f", "app/short.py"},
		// Exact case wins over a case variant, both ways.
		{"parser", "parser", "app/parser.py"},
		{"Parser", "Parser", "app/parser.py"},
		// A dotted module path selects the module.
		{"pkg.util.strings", "slugify", "pkg/util/strings.py"},
		// Code outranks a README heading of the same name.
		{"render_page", "render_page", "app/render.py"},
		// A question that names a file ranks that file first.
		{"what does billing.py do", "charge_customer", "app/billing.py"},
		{"g", "g", "app/short.py"},
		// An exact name outranks its same-file neighbour (main ranks impôt
		// first here); TestQueryExactNameOutranksNeighbour covers the scripts.
		{"total_rate", "total_rate", "app/tax.py"},
	}
	checkFirstResults(t, repo, cases)
}

// A dotted word that names no file, and a question that names a file the
// repository lacks, change nothing: the first result is the one term overlap
// gives.
func TestQueryNamedPathNegativeCases(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	for _, tc := range []struct{ query, symbol string }{
		{"nosuch.module.charge_card", "charge_card"},
		{"what does ledger.py do with charge_card", "charge_card"},
	} {
		got, err := queryFirstResult(t, repo, false, tc.query)
		if err != nil {
			t.Fatalf("query %q: %v", tc.query, err)
		}
		if got.SymbolName != tc.symbol {
			t.Errorf("query %q: first result %s in %s, want %s", tc.query, got.SymbolName, got.FilePath, tc.symbol)
		}
	}
}

func TestDefAnyScriptResolution(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	cases := []struct {
		name  string
		want  []string // symbol@file of every declaration, in order
		fuzzy string
	}{
		{name: "计算总价", want: []string{"计算总价@app/orders.py"}},
		{name: "impot", want: []string{"impôt@app/tax.py"}},
		// A typed accent is a spelling of its own, and an exact spelling
		// is not widened by a folded one.
		{name: "resume", want: []string{"resume@app/resume.py"}},
		{name: "résumé", want: []string{"résumé@app/resume.py"}},
		{name: "f", want: []string{"f@app/short.py"}},
		{name: "Parser", want: []string{"Parser@app/parser.py"}},
		{name: "parser", want: []string{"parser@app/parser.py"}},
		// Case-folded still finds both when neither is typed exactly.
		{name: "PARSER", fuzzy: "case-insensitive", want: []string{"Parser@app/parser.py", "parser@app/parser.py"}},
		{name: "render_page", want: []string{"render_page@app/render.py"}},
		// A heading alone is still found by its own name.
		{name: "Demo", want: []string{"Demo@README.md"}},
		{name: "pkg.util.strings", want: []string{"slugify@pkg/util/strings.py"}, fuzzy: "module-path"},
		{name: "pkg.util.strings.slugify", want: []string{"slugify@pkg/util/strings.py"}, fuzzy: "module-path"},
	}
	// --head reads the focused store first, which holds every name equal
	// under case folding but not an accent-folded one: the same answers must
	// come from either load.
	for _, extra := range [][]string{nil, {"--head"}} {
		for _, tc := range cases {
			got := defDeclarations(t, repo, tc.name, extra...)
			var names []string
			for _, declaration := range got.Declarations {
				names = append(names, declaration.SymbolName+"@"+declaration.FilePath)
			}
			if strings.Join(names, ",") != strings.Join(tc.want, ",") || got.FuzzyKind != tc.fuzzy {
				t.Errorf("def %q %v: got %v (fuzzy %q), want %v (fuzzy %q)", tc.name, extra, names, got.FuzzyKind, tc.want, tc.fuzzy)
			}
		}
	}
	// A dotted path that names no file is not a module path.
	if got := defDeclarations(t, repo, "nosuch.module.path"); got.FuzzyKind == "module-path" {
		t.Errorf("def nosuch.module.path resolved as a module: %+v", got)
	}
}

// impact and neighbors resolve the same names to the same one definition.
func TestImpactAndNeighborsPreferExactCaseAndCode(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	type symbol struct {
		Name     string `json:"name"`
		Kind     string `json:"kind"`
		FilePath string `json:"file_path"`
	}
	for _, tc := range []struct {
		verb, name string
		want       symbol
	}{
		{"impact", "render_page", symbol{"render_page", "function", "app/render.py"}},
		{"impact", "parser", symbol{"parser", "function", "app/parser.py"}},
		{"impact", "Parser", symbol{"Parser", "class", "app/parser.py"}},
		{"neighbors", "Parser", symbol{"Parser", "class", "app/parser.py"}},
		{"neighbors", "impot", symbol{"impôt", "function", "app/tax.py"}},
		{"neighbors", "render_page", symbol{"render_page", "function", "app/render.py"}},
	} {
		out, err := runCLIInRepo(t, repo, tc.verb, "--repo", repo, "--format", "json", "--symbol", tc.name)
		if err != nil {
			t.Errorf("%s %s: %v\n%s", tc.verb, tc.name, err, out)
			continue
		}
		var response struct {
			Focus   *symbol `json:"focus"`
			Matches []struct {
				Symbol symbol `json:"symbol"`
			} `json:"matches"`
		}
		if err := json.Unmarshal([]byte(out), &response); err != nil {
			t.Fatalf("%s %s JSON: %v\n%s", tc.verb, tc.name, err, out)
		}
		var got []symbol
		if response.Focus != nil {
			got = append(got, *response.Focus)
		}
		for _, match := range response.Matches {
			got = append(got, match.Symbol)
		}
		if len(got) != 1 || got[0] != tc.want {
			t.Errorf("%s %s resolved to %+v, want only %+v", tc.verb, tc.name, got, tc.want)
		}
	}
}

// A name written with combining marks is the same name as its precomposed
// spelling, and an accent-free query finds a capitalised accented name
// through Git's preselection (--head) as well as through the full scan.
func TestQueryDecomposedAndCapitalisedAccents(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"app/cafe.py":    "def cafe\u0301(order):\n    total = order.total()\n    return round(total, 2)\n\n\ndef caf(x):\n    return x\n",
		"app/quality.py": "def Qualité(score):\n    graded = score * 10\n    return round(graded, 1)\n",
		"app/other.py":   "def unrelated(value):\n    return value\n",
	})
	for _, head := range []bool{false, true} {
		for _, tc := range []struct{ query, symbol, file string }{
			{"cafe\u0301", "cafe\u0301", "app/cafe.py"},
			{"caf\u00e9", "cafe\u0301", "app/cafe.py"},
			{"qualite", "Qualité", "app/quality.py"},
			{"caf", "caf", "app/cafe.py"},
		} {
			got, err := queryFirstResult(t, repo, head, tc.query)
			if err != nil {
				t.Errorf("query %q (head=%v): %v", tc.query, head, err)
				continue
			}
			if norm.NFC.String(got.SymbolName) != norm.NFC.String(tc.symbol) || got.FilePath != tc.file {
				t.Errorf("query %q (head=%v): first result %q in %s, want %q in %s", tc.query, head, got.SymbolName, got.FilePath, tc.symbol, tc.file)
			}
		}
	}
}

// context answers task text from the store with the same reading of words.
func TestContextAnyScriptFirstSymbol(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	dataDir := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		var stdout, stderr bytes.Buffer
		err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: dataDir}, Stdout: &stdout, Stderr: &stderr}, args)
		if err != nil {
			t.Fatalf("%v: %v\n%s", args, err, stderr.String())
		}
		return stdout.String()
	}
	run("index", "--repo", repo, "--head", "--format", "json")
	for _, tc := range []struct{ task, symbol, file string }{
		{"计算订单的总价", "计算总价", "app/orders.py"},
		{"ユーザー登録", "ユーザー登録", "app/orders.py"},
		{"사용자 조회", "사용자조회", "app/orders.py"},
		{"получить пользователя", "получить_пользователя", "app/orders.py"},
		{"impot", "impôt", "app/tax.py"},
		{"render page", "render_page", "app/render.py"},
		// The rules query applies, through the same code.
		{"f", "f", "app/short.py"},
		{"parser", "parser", "app/parser.py"},
		{"Parser", "Parser", "app/parser.py"},
		{"pkg.util.strings", "slugify", "pkg/util/strings.py"},
		{"what does billing.py do", "charge_customer", "app/billing.py"},
		// ASCII control.
		{"charge customer", "charge_customer", "app/billing.py"},
	} {
		var response struct {
			Symbols []struct {
				Name     string `json:"name"`
				FilePath string `json:"file_path"`
			} `json:"symbols"`
		}
		out := run("context", "--repo", repo, "--task", tc.task)
		if err := json.Unmarshal([]byte(out), &response); err != nil {
			t.Fatalf("context %q JSON: %v\n%s", tc.task, err, out)
		}
		if len(response.Symbols) == 0 || response.Symbols[0].Name != tc.symbol || response.Symbols[0].FilePath != tc.file {
			t.Errorf("context %q: symbols %+v, want %s in %s first", tc.task, response.Symbols, tc.symbol, tc.file)
		}
	}
}

// asciiControlRepoFiles is a fixture on which every query of
// TestQueryASCIIControlsKeepMainFirstResult returned this first result on
// main before this change: a ranking change must not move ordinary queries.
var asciiControlRepoFiles = map[string]string{
	"README.md":              "# Demo\n\n## render_page\n\nThe render_page helper renders a page template.\n",
	"app/billing.py":         "def charge_customer(customer, amount):\n    return customer.pay(amount)\n",
	"app/invoices.py":        "def billing_invoice_total(billing_lines):\n    # billing totals for billing reports\n    billing_sum = sum(line.amount for line in billing_lines)\n    return billing_sum\n",
	"app/misc.py":            "def a_b_c(first, second, third):\n    combined = [first, second, third]\n    return \",\".join(str(part) for part in combined)\n\n\ndef load_user_profile(user_id, store):\n    record = store.get(user_id)\n    if record is None:\n        raise KeyError(user_id)\n    profile = {\"id\": user_id, \"name\": record[\"name\"]}\n    return profile\n\n\ndef مرحبا_بالعالم():\n    return 1\n\n\ndef get_用户(store):\n    users = store.all()\n    return [user for user in users if user.active]\n\n\ndef שלום_עולם():\n    return 2\n\n\ndef save_user_profile(profile, store):\n    store.put(profile[\"id\"], profile)\n    store.flush()\n    return profile\n\n\ndef สวัสดีโลก():\n    return 3\n\n\ndef delete_user_profile(user_id, store):\n    store.remove(user_id)\n    store.flush()\n    return user_id\n\n\ndef 你好世界():\n    return 4\n\n\ndef list_user_profiles(store):\n    profiles = store.all()\n    return sorted(profiles, key=lambda profile: profile[\"id\"])\n",
	"app/parser.py":          "class Parser:\n    def parse(self, text):\n        return text.split()\n\n\ndef parser(text):\n    return Parser().parse(text)\n",
	"app/payments.py":        "def charge_card(card, amount):\n    return card.charge(amount)\n\n\ndef billing_summary(amount):\n    return amount\n",
	"app/render.py":          "def render_page(template, context):\n    return template.format(**context)\n",
	"app/short.py":           "def f(x):\n    return x + 1\n\n\ndef g(y):\n    return f(y) * 2\n",
	"app/strings_helpers.py": "def util_strings(values):\n    return [str(value).strip() for value in values]\n",
	"internal/provider.go":   "package internal\n\n// Capabilities reports the provider capabilities as json: the languages it\n// parses and the relation types it emits.\nfunc Capabilities(languages []string) map[string][]string {\n\treturn map[string][]string{\"languages\": languages, \"relations\": nil}\n}\n\nfunc runCapabilities(languages []string) map[string][]string {\n\treturn Capabilities(languages)\n}\n",
	"pkg/util/strings.py":    "def slugify(value):\n    return value.lower().replace(\" \", \"-\")\n",
	"src/stream.rs":          "pub struct Writer;\n\nimpl Writer {\n    pub fn header(&mut self, languages: &[&str], full: bool) -> String {\n        #[derive(Debug)]\n        struct Header<'a> {\n            schema_version: &'a str,\n            languages: &'a [&'a str],\n            capabilities: &'a [&'a str],\n        }\n        let header = Header { schema_version: \"1\", languages, capabilities: &[] };\n        let json = format!(\"{:?}\", header);\n        if full { json } else { String::new() }\n    }\n}\n",
}

func TestQueryASCIIControlsKeepMainFirstResult(t *testing.T) {
	repo := newRiskScopeRepo(t, asciiControlRepoFiles)
	cases := []firstResultCase{
		// A prose word is not a name typed in exact case, and a struct field
		// spelled like it is not lifted over the function.
		{"capabilities json languages", "Capabilities", "internal/provider.go"},
		{"capabilities", "Capabilities", "internal/provider.go"},
		{"runCapabilities", "runCapabilities", "internal/provider.go"},
		{"header languages", "header", "src/stream.rs"},
		{"get_用户", "get_用户", "app/misc.py"},
		{"load_user_profile", "load_user_profile", "app/misc.py"},
		{"save user profile", "save_user_profile", "app/misc.py"},
		{"delete_user_profile", "delete_user_profile", "app/misc.py"},
		{"list user profiles", "list_user_profiles", "app/misc.py"},
		{"a_b_c", "a_b_c", "app/misc.py"},
		{"store flush profile", "save_user_profile", "app/misc.py"},
		{"user profile store", "save_user_profile", "app/misc.py"},
		{"join parts", "a_b_c", "app/misc.py"},
		{"active users", "delete_user_profile", "app/misc.py"},
		{"remove user", "delete_user_profile", "app/misc.py"},
		{"charge_card", "charge_card", "app/payments.py"},
		{"billing_summary", "billing_summary", "app/payments.py"},
		{"charge customer", "charge_customer", "app/billing.py"},
		{"charge customer amount", "charge_customer", "app/billing.py"},
		{"card charge amount", "charge_card", "app/payments.py"},
		{"charge the card", "charge_card", "app/payments.py"},
		{"slugify", "slugify", "pkg/util/strings.py"},
		{"slugify value", "slugify", "pkg/util/strings.py"},
		{"render page template", "render_page", "app/render.py"},
		{"render_page", "render_page", "app/render.py"},
		{"split text", "Parser", "app/parser.py"},
		{"parse text into words", "parse", "app/parser.py"},
		{"Parser", "Parser", "app/parser.py"},
		{"util_strings", "util_strings", "app/strings_helpers.py"},
		{"billing invoice total", "billing_invoice_total", "app/invoices.py"},
	}
	checkFirstResults(t, repo, cases)
}

// A name typed exactly outranks a neighbour in its file that matches no query
// term, in every script. Each exact name has a one-line body, which the
// boilerplate prior lowers after its neighbours were scored beside it.
func TestQueryExactNameOutranksNeighbour(t *testing.T) {
	repo := newRiskScopeRepo(t, asciiControlRepoFiles)
	for _, head := range []bool{false, true} {
		for _, name := range []string{"مرحبا_بالعالم", "שלום_עולם", "สวัสดีโลก", "你好世界"} {
			got, err := queryFirstResult(t, repo, head, name)
			if err != nil {
				t.Errorf("query %q (head=%v): %v", name, head, err)
				continue
			}
			if got.SymbolName != name || got.FilePath != "app/misc.py" {
				t.Errorf("query %q (head=%v): first result %s in %s, want the exact name", name, head, got.SymbolName, got.FilePath)
			}
		}
	}
}

// A file the task names ranks above an exact-case match elsewhere, and a
// symbol matching the task stays first when two files are named.
func TestNamedFileOutranksCaseLiftInQueryAndContext(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"app/billing.py": "def charge(customer, amount):\n    return customer.pay(amount)\n\n\ndef RenderPage(invoice):\n    html = invoice.render()\n    return html\n",
		"app/views.py":   "def renderPage(request):\n    body = request.render()\n    return body\n",
		"lex/parser.go":  "package lex\n\nfunc ParseFile(path string) []string { return nil }\n\nfunc ParseExpr(text string) int { return len(text) }\n\nfunc parseStatement(text string) int { return 0 }\n",
		"lex/lexer.go":   "package lex\n\n// Tokenize splits text into tokens.\nfunc Tokenize(text string) []string {\n\tvar tokens []string\n\tfor _, field := range text {\n\t\ttokens = append(tokens, string(field))\n\t}\n\treturn tokens\n}\n",
	})
	dataDir := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		var stdout, stderr bytes.Buffer
		if err := Run(t.Context(), Options{Version: "test", Env: EntireEnv{RepoRoot: repo, PluginDataDir: dataDir}, Stdout: &stdout, Stderr: &stderr}, args); err != nil {
			t.Fatalf("%v: %v\n%s", args, err, stderr.String())
		}
		return stdout.String()
	}
	run("index", "--repo", repo, "--head", "--format", "json")
	for _, tc := range []struct{ task, symbol, file string }{
		{"what does billing.py do with renderPage", "RenderPage", "app/billing.py"},
		{"in parser.go, fix Tokenize in lexer.go", "Tokenize", "lex/lexer.go"},
	} {
		var response struct {
			Symbols []struct {
				Name     string `json:"name"`
				FilePath string `json:"file_path"`
			} `json:"symbols"`
		}
		out := run("context", "--repo", repo, "--task", tc.task)
		if err := json.Unmarshal([]byte(out), &response); err != nil {
			t.Fatalf("context %q JSON: %v\n%s", tc.task, err, out)
		}
		if len(response.Symbols) == 0 || response.Symbols[0].Name != tc.symbol || response.Symbols[0].FilePath != tc.file {
			t.Errorf("context %q: symbols %+v, want %s in %s first", tc.task, response.Symbols, tc.symbol, tc.file)
		}
		got, err := queryFirstResult(t, repo, true, tc.task)
		if err != nil {
			t.Fatalf("query %q: %v", tc.task, err)
		}
		if got.SymbolName != tc.symbol || got.FilePath != tc.file {
			t.Errorf("query %q: first result %s in %s, want %s in %s", tc.task, got.SymbolName, got.FilePath, tc.symbol, tc.file)
		}
	}
}

// A text file Git classifies as binary (-diff) is still found by an
// accent-free term, as the term scan finds it by an exact one.
func TestQueryAccentFreeTermFindsDiffAttributedFile(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		".gitattributes": "app/tax.py -diff\n",
		"app/tax.py":     "def impôt(revenu, taux):\n    montant = revenu * taux\n    return round(montant, 2)\n",
		"app/other.py":   "def unrelated(value):\n    return value\n",
	})
	for _, head := range []bool{false, true} {
		got, err := queryFirstResult(t, repo, head, "impot")
		if err != nil {
			t.Fatalf("query impot (head=%v): %v", head, err)
		}
		if got.SymbolName != "impôt" || got.FilePath != "app/tax.py" {
			t.Errorf("query impot (head=%v): first result %s in %s, want impôt in app/tax.py", head, got.SymbolName, got.FilePath)
		}
	}
}

// A short accent-free term, and an inflection of one, find the accented name
// through Git's preselection (--head) as through the full scan.
func TestQueryShortAccentFreeTermFindsAccentedName(t *testing.T) {
	repo := newRiskScopeRepo(t, map[string]string{
		"geometry.py":  "def pí():\n    return 3.14\n\n\ndef café(order):\n    return order.coffee()\n",
		"app/other.py": "def unrelated(value):\n    return value\n",
	})
	for _, head := range []bool{false, true} {
		// A short term, and an inflection the query adds (cafes -> cafe).
		for _, tc := range []struct{ query, symbol string }{{"pi", "pí"}, {"cafes", "café"}} {
			got, err := queryFirstResult(t, repo, head, tc.query)
			if err != nil {
				t.Fatalf("query %s (head=%v): %v", tc.query, head, err)
			}
			if got.SymbolName != tc.symbol || got.FilePath != "geometry.py" {
				t.Errorf("query %s (head=%v): first result %s in %s, want %s in geometry.py", tc.query, head, got.SymbolName, got.FilePath, tc.symbol)
			}
		}
	}
}
