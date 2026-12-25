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
	"app/short.py":         "def f(x):\n    return x + 1\n\n\ndef g(y):\n    return f(y) * 2\n",
	"app/parser.py":        "class Parser:\n    def parse(self, text):\n        return text.split()\n\n\ndef parser(text):\n    return Parser().parse(text)\n",
	"pkg/__init__.py":      "",
	"pkg/util/__init__.py": "",
	"pkg/util/strings.py":  "def slugify(value):\n    return value.lower().replace(\" \", \"-\")\n",
	"app/render.py":        "def render_page(template, context):\n    return template.format(**context)\n",
	"README.md":            "# Demo\n\n## render_page\n\nThe render_page helper renders a page template.\n",
	"app/billing.py":       "def charge_customer(customer, amount):\n    return customer.pay(amount)\n",
	"app/payments.py":      "def charge_card(card, amount):\n    return card.charge(amount)\n\n\ndef billing_summary(amount):\n    return amount\n",
	"app/resume.py":        "def resume(job):\n    return job.start()\n\n\ndef résumé(person):\n    return person.history()\n",
}

type anyScriptResult struct {
	SymbolName string `json:"symbol_name"`
	FilePath   string `json:"file_path"`
}

func queryFirstResult(t *testing.T, repo string, head bool, query string) (anyScriptResult, error) {
	t.Helper()
	args := []string{"query", "--repo", repo, "--format", "json", "--top-k", "3", "--query", query}
	if head {
		args = append(args, "--head")
	}
	out, err := runCLIInRepo(t, repo, args...)
	if err != nil {
		return anyScriptResult{}, err
	}
	var response struct {
		Results []anyScriptResult `json:"results"`
	}
	if err := json.Unmarshal([]byte(out), &response); err != nil {
		t.Fatalf("query %q JSON: %v\n%s", query, err, out)
	}
	if len(response.Results) == 0 {
		return anyScriptResult{}, nil
	}
	return response.Results[0], nil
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

func TestQueryAnyScriptFirstResult(t *testing.T) {
	repo := newRiskScopeRepo(t, anyScriptRepoFiles)
	cases := []struct {
		query, symbol, file string
	}{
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
		// ASCII controls: the same first result as before this change.
		{"charge_card", "charge_card", "app/payments.py"},
		{"billing_summary", "billing_summary", "app/payments.py"},
		{"slugify", "slugify", "pkg/util/strings.py"},
		{"charge customer", "charge_customer", "app/billing.py"},
		{"g", "g", "app/short.py"},
	}
	for _, head := range []bool{false, true} {
		for _, tc := range cases {
			got, err := queryFirstResult(t, repo, head, tc.query)
			if err != nil {
				t.Errorf("query %q (head=%v): %v", tc.query, head, err)
				continue
			}
			if got.SymbolName != tc.symbol || got.FilePath != tc.file {
				t.Errorf("query %q (head=%v): first result %s in %s, want %s in %s",
					tc.query, head, got.SymbolName, got.FilePath, tc.symbol, tc.file)
			}
		}
	}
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
		{name: "PARSER", want: []string{"Parser@app/parser.py", "parser@app/parser.py"}},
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
