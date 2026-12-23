package sem

import (
	"os"
	"path/filepath"
	"testing"
)

func TestVueSpecCoverage(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-specs", repo)
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			assertSnapshotWorkerOrder(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile})
			assertRustSnapshotParity(t, repo, ProviderSnapshotOptions{Worktree: true, Profile: profile},
				barrel("barrel.ts", "models.ts"),
				barrel("barrel.ts", "other/models.ts"),
				barrel("priority.ts", "models.ts"),
				barrel("priority.ts", "other/models.ts"),
				barrel("clauses.js", "fallback.js"),
				barrel("clauses.js", "subject.js"),
				barrel("renamed.js", "Panel.vue"),
				barrel("renamed.js", "models.ts"),
				barrel("renamed.js", "other/models.ts"),
				barrel("renamed.js", "clauses.js"),
				barrel("renamed.js", "subject.js"),
				barrel("renamed.js", "plain.js"),
			)
		})
	}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull})
	if err != nil {
		t.Fatal(err)
	}
	symbols := map[string]SymbolRecord{}
	for _, s := range snap.Symbols {
		symbols[s.ID] = s
	}
	files := map[string]string{}
	for _, f := range snap.Files {
		files[f.ID] = f.Path
	}
	// Exact set excludes the second Panel and useDraft, test fixtures,
	// unused imports, shadowed calls, setup hooks and an uncalled helper.
	type site struct {
		line   int
		detail string
	}
	want := map[string]site{
		// Forwarded callbacks must be invoked by a reachable helper. Passing
		// a reference, returning it or invoking a shadow is insufficient.
		"forwarded.spec.ts models.ts useDraft":              {36, "useDraft"},
		"forwarded.spec.ts subject.js rejectForwardedDraft": {37, "rejectDraft"},
		"forwarded.spec.ts subject.js helper":               {38, "helper"},
		"forwarded.spec.ts models.ts createDraft":           {39, "createDraft"},
		"forwarded.spec.ts iteration.js mapRow":             {40, "mapRow"},
		"forwarded.spec.ts iteration.js loopRow":            {41, "loopRow"},
		"forwarded.spec.ts iteration.js namedRow":           {42, "namedRow"},
		"forwarded.spec.ts iteration.js firstIIFE":          {43, "firstIIFE"},
		"forwarded.spec.ts subject.js rejectNamedForward":   {44, "rejectNamedForward"},

		// The unrelated imports run, but their callback parameters do not.
		"forwarded.spec.ts ordinary-hooks.js act":       {57, "fakeAct"},
		"forwarded.spec.ts ordinary-hooks.js createApp": {59, "fakeCreateApp"},
		"forwarded.spec.ts iteration.js secondIIFE":     {69, "secondIIFE"},
		"forwarded.spec.ts iteration.js verifyLater":    {70, "verifyLater"},

		// A function-valued thisArg is data. Keep later arguments,
		// including those inside apply's list and an invoked bind.
		"this-arg.spec.ts subject.js helper":                  {13, "helper"},
		"this-arg.spec.ts models.ts useDraft":                 {14, "useDraft"},
		"this-arg.spec.ts models.ts createDraft":              {15, "createDraft"},
		"this-arg.spec.ts plain.js saveDraft":                 {16, "submit"},
		"this-arg.spec.ts iteration.js namedRow":              {22, "namedRow"},
		"this-arg.spec.ts iteration.js mapRow":                {23, "mapRow"},
		"this-arg.spec.ts ordinary-hooks.js lateAction":       {32, "lateAction"},
		"this-arg.spec.ts ordinary-hooks.js shadowAction":     {33, "shadowAction"},
		"this-arg.spec.ts ordinary-hooks.js registeredAction": {34, "registeredAction"},
		"this-arg.spec.ts ordinary-hooks.js parameterAction":  {35, "parameterAction"},
		"this-arg.spec.ts ordinary-hooks.js namedAction":      {37, "namedAction"},
		"this-arg.spec.ts iteration.js loopRow":               {38, "loopRow"},
		"this-arg.spec.ts iteration.js secondIIFE":            {39, "secondIIFE"},
		"this-arg.spec.ts iteration.js verifyLater":           {40, "verifyLater"},
		"this-arg.spec.ts iteration.js firstIIFE":             {47, "firstIIFE"},
		"this-arg.spec.ts iteration.js verifyArrow":           {56, "verifyArrow"},

		// A local function's bind call creates a distinct callable.
		// An ordinary object method named bind still handles its arguments.
		"bound.spec.ts models.ts useDraft":    {7, "useDraft"},
		"bound.spec.ts models.ts createDraft": {13, "createDraft"},
		"bound.spec.ts plain.js saveDraft":    {15, "submit"},
		"bound.spec.ts subject.js helper":     {17, "helper"},
		"bound.spec.ts iteration.js mapRow":   {17, "mapRow"},
		"bound.spec.ts iteration.js loopRow":  {29, "loopRow"},
		"bound.spec.ts iteration.js namedRow": {30, "namedRow"},

		// An immediate invocation inherits live test coverage, never the
		// ability to register another test. Only the iterator body runs.
		"immediate.spec.ts iteration.js immediateDraft": {10, "useDraft"},
		"immediate.spec.ts plain.js saveDraft":          {11, "submit"},
		"immediate.spec.ts models.ts createDraft":       {12, "createDraft"},
		"immediate.spec.ts iteration.js verifyArrow":    {8, "verifyArrow"},
		"immediate.spec.ts iteration.js verifyLater":    {14, "verifyLater"},
		"immediate.spec.ts subject.js helper":           {15, "helper"},
		"immediate.spec.ts models.ts hidden":            {16, "hidden"},

		// Activating the callee still leaves its callback arguments live.
		// A bind method receives callbacks without invoking its receiver.
		"immediate.spec.ts iteration.js mapRow":           {34, "mapRow"},
		"immediate.spec.ts iteration.js loopRow":          {35, "loopRow"},
		"immediate.spec.ts iteration.js namedRow":         {36, "namedRow"},
		"immediate.spec.ts iteration.js firstIIFE":        {37, "firstIIFE"},
		"immediate.spec.ts iteration.js secondIIFE":       {38, "secondIIFE"},
		"immediate.spec.ts ordinary-hooks.js lateAction":  {39, "lateAction"},
		"immediate.spec.ts ordinary-hooks.js namedAction": {40, "namedAction"},

		// Inline functions have the same activation rules as named ones.
		// Passing a function as an expected value never executes it.
		"inline-assertions.spec.ts models.ts createDraft": {12, "createDraft"},
		"inline-assertions.spec.ts subject.js helper":     {15, "helper"},
		"inline-assertions.spec.ts plain.js saveDraft":    {16, "submit"},
		"inline-assertions.spec.ts models.ts hidden":      {17, "hidden"},
		"inline-assertions.spec.ts models.ts unrelated":   {18, "unrelated"},

		// Throw assertions invoke the subject or a local wrapper. Passing
		// a function as data, shadowing and inactive bodies do not count.
		"assertions.spec.ts subject.js assertedDraft": {8, "rejectDraft"},
		"assertions.spec.ts models.ts createDraft":    {12, "createDraft"},
		"assertions.spec.ts models.ts useDraft":       {14, "useDraft"},
		"assertions.spec.ts models.ts hidden":         {15, "hidden"},
		"assertions.spec.ts plain.js saveDraft":       {16, "submit"},
		"assertions.spec.ts subject.js helper":        {18, "helper"},

		// Expected failures execute their bodies. Disabled, shadowed and
		// unregistered tests do not, including within modifier chains.
		"vitest-fails.spec.ts subject.js rejectDraft": {6, "rejectDraft"},
		"vitest-fails.spec.ts models.ts useDraft":     {8, "useDraft"},
		"vitest-fails.spec.ts models.ts createDraft":  {9, "createDraft"},
		"vitest-fails.spec.ts plain.js saveDraft":     {10, "submit"},
		"jest-failing.spec.js subject.js rejectTitle": {5, "rejectTitle"},
		"jest-failing.spec.js models.ts useDraft":     {7, "useDraft"},
		"jest-failing.spec.js models.ts createDraft":  {8, "createDraft"},
		"jest-failing.spec.js models.ts hidden":       {9, "hidden"},

		// Comments occupy no argument or array position. Both mount
		// forms resolve wrappers, and deferred watchers stay inactive.
		"comments.spec.ts Panel.vue Panel":       {14, "mount(Panel)"},
		"comments.spec.ts Panel.vue save":        {15, "wrapper.vm.save"},
		"comments.spec.ts other/Panel.vue Panel": {16, "setup(Other)"},
		"comments.spec.ts other/Panel.vue save":  {17, "other.vm.save"},
		"comments.spec.ts models.ts useDraft":    {18, "useDraft"},
		"comments.spec.ts models.ts createDraft": {19, "createDraft"},
		"comments.spec.ts models.ts hidden":      {20, "hidden"},

		// Parameterized tests share the registration and scope rules of
		// plain tests. Multiple rows exercise the same subject only once.
		"parameterized.spec.ts subject.js parameterDraft": {6, "parameterDraft"},
		"parameterized.spec.ts models.ts useDraft":        {8, "useDraft"},
		"parameterized.spec.ts models.ts createDraft":     {10, "createDraft"},
		"parameterized.spec.ts plain.js saveDraft":        {11, "submit"},
		"parameterized.spec.ts models.ts unrelated":       {14, "unrelated"},

		// Direct test calls and reachable local helpers include transitive
		// calls, recursion and shadowed declarations. Deferred hooks,
		// dormant helpers and nested registrations supply no evidence.
		"helpers.spec.ts models.ts useDraft":       {7, "useDraft"},
		"helpers.spec.ts plain.js saveDraft":       {8, "saveDraft"},
		"helpers.spec.ts subject.js prepareDraft":  {11, "prepareDraft"},
		"helpers.spec.ts subject.js validateDraft": {15, "validateDraft"},
		"helpers.spec.ts models.ts createDraft":    {24, "createDraft"},

		"iterators.spec.js iteration.js eachRow":    {5, "eachRow"},
		"iterators.spec.js iteration.js mapRow":     {7, "mapRow"},
		"iterators.spec.js iteration.js loopRow":    {8, "loopRow"},
		"iterators.spec.js iteration.js namedRow":   {9, "namedRow"},
		"iterators.spec.js iteration.js firstIIFE":  {11, "firstIIFE"},
		"iterators.spec.js iteration.js secondIIFE": {12, "secondIIFE"},
		"named.spec.ts iteration.js verifyRow":      {3, "verifyRow"},
		"named.spec.ts iteration.js verifyLater":    {7, "verifyLater"},
		"named.spec.ts iteration.js verifyArrow":    {8, "verifyArrow"},

		// The four find methods visit holes, even in grouped literals.
		"iterators.spec.js iteration.js verifyArrow": {28, "verifyArrow"},
		"iterators.spec.js iteration.js verifyLater": {29, "verifyLater"},
		"iterators.spec.js subject.js helper":        {30, "helper"},
		"iterators.spec.js models.ts useDraft":       {31, "useDraft"},

		"reductions.spec.js iteration.js mapRow":      {15, "mapRow"},
		"reductions.spec.js iteration.js namedRow":    {16, "namedRow"},
		"reductions.spec.js iteration.js loopRow":     {17, "loopRow"},
		"reductions.spec.js iteration.js firstIIFE":   {18, "firstIIFE"},
		"reductions.spec.js iteration.js secondIIFE":  {19, "secondIIFE"},
		"reductions.spec.js iteration.js verifyLater": {20, "verifyLater"},

		// Hook re-exporters still defer callbacks. The source of a watcher,
		// relative helpers and lexically shadowing wrappers execute inline.
		"reexports.spec.js models.ts useDraft":             {10, "useDraft"},
		"reexports.spec.js ordinary-hooks.js onMounted":    {14, "localMount"},
		"reexports.spec.js models.ts createDraft":          {14, "createDraft"},
		"reexports.spec.js ordinary-hooks.js watch":        {15, "watch"},
		"reexports.spec.js subject.js helper":              {15, "helper"},
		"reexports.spec.js ordinary-hooks.js lateAction":   {19, "lateAction"},
		"reexports.spec.js ordinary-hooks.js shadowAction": {22, "shadowAction"},

		// Suite callbacks and directly invoked local helpers register tests.
		// Inactive helpers, setup hooks and nested test bodies do not.
		"registrations.spec.ts ordinary-hooks.js parameterAction":  {26, "parameterAction"},
		"registrations.spec.ts ordinary-hooks.js namedAction":      {27, "namedAction"},
		"registrations.spec.ts subject.js helper":                  {11, "helper"},
		"registrations.spec.ts ordinary-hooks.js registeredAction": {17, "registeredAction"},
		"registrations.spec.ts models.ts useDraft":                 {24, "useDraft"},

		// A skipped suite also disables nested tests and test.only.
		"skipped.spec.js models.ts useDraft": {12, "useDraft"},

		// The injected helper exercises useDraft directly. Its name alone
		// gives no evidence that it mounts, unmounts or disposes a scope.
		"lifecycle.spec.js models.ts useDraft": {6, "useDraft"},

		// Namespace calls follow exports just like named imports. Shadowed
		// receivers and competing star exports must not supply test coverage.
		"namespace.spec.ts flow.js secondFlow":     {27, "secondFlow"},
		"namespace.spec.ts models.ts firstDraft":   {18, "firstDraft"},
		"namespace.spec.ts models.ts secondDraft":  {19, "secondDraft"},
		"namespace.spec.ts models.ts secondCheck":  {20, "runCheck"},
		"namespace.spec.ts models.ts secondSave":   {21, "secondSave"},
		"namespace.spec.ts subject.js helper":      {5, "helper"},
		"namespace.spec.ts models.ts useDraft":     {6, "models.useDraft"},
		"namespace.spec.ts models.ts inspectDraft": {7, "models.inspectDraft"},
		"namespace.test.js models.ts unused":       {5, "api.invoke"},
		"namespace.test.js clauses.js localEdit":   {6, "api.modify"},

		"defaults.spec.js plain.js publishDraft": {5, "publish"},
		"defaults.spec.js subject.js helper":     {6, "assist"},
		// A watch source runs on registration. Only an immediate watcher
		// runs its handler then. Event listeners and lifecycle hooks wait.
		"listeners.spec.js models.ts useDraft":    {11, "useDraft"},
		"listeners.spec.js models.ts createDraft": {14, "createDraft"},
		"listeners.spec.js plain.js saveDraft":    {15, "submit"},
		"listeners.spec.js models.ts hidden":      {20, "hidden"},
		"listeners.spec.js models.ts unrelated":   {21, "unrelated"},
		"context.spec.js subject.js run":          {10, "launch"},
		"context.spec.js Panel.vue Panel":         {11, "mount(View)"},
		"context.spec.js models.ts useDraft":      {12, "useDraft"},
		"context.spec.js models.ts createDraft":   {13, "createDraft"},
		"context.spec.js models.ts unused":        {14, "unused"},
		"context.spec.js subject.js test":         {15, "validate"},
		// The barrel renames useDraft even though models.ts also exports
		// createDraft. Registering mock implementations exercises neither body.
		"renamed.spec.js models.ts useDraft":   {6, "open"},
		"renamed.spec.js models.ts unused":     {7, "invoke"},
		"renamed.spec.js clauses.js localEdit": {12, "modify"},
		"inline.spec.ts models.ts useSettings": {3, "useSettings"},
		"inline.spec.ts models.ts persist":     {3, "useSettings().persist"},
		// The class View shadows the callable from fallback.js. The
		// apparent exports of inherited in comments and strings do not.
		"clauses.spec.js clauses.js useDraft":   {5, "useDraft"},
		"clauses.spec.js clauses.js localEdit":  {6, "update"},
		"clauses.spec.js plain.js saveDraft":    {7, "submit"},
		"clauses.spec.js fallback.js inherited": {9, "inherited"},
		// The same two star exports are ambiguous in barrel.ts. Only
		// priority.ts has an explicit declaration that wins over both.
		"priority.spec.ts priority.ts useDraft":       {5, "createDraft"},
		"testdata/scenarios.js subject.js test":       {3, "test"},
		"testdata/scenarios.js subject.js isBreached": {4, "isBreached"},
		"ImportTest.js subject.js run":                {9, "helper"},
		"ImportTest.js subject.js test":               {10, "validate"},
		"ImportTest.js subject.js pagination":         {11, "shallowMount(pagination)"},
		"ImportTest.js subject.js nextPage":           {12, "wrapper.vm.nextPage"},
		"ImportTest.js store.js save":                 {13, "store.actions.save"},
		"ImportTest.js subject.js afterSave":          {14, "afterSave"},
		"tests/panel.spec.ts Panel.vue Panel":         {16, "setup(View)"},
		"tests/panel.spec.ts Panel.vue save":          {17, "wrapper.vm.save"},
		"tests/panel.spec.ts models.ts useDraft":      {18, "draft"},
		"tests/panel.spec.ts models.ts edit":          {19, "change"},
		"tests/panel.spec.ts models.ts usePanel":      {20, "openPanel"},
		"tests/panel.spec.ts models.ts save":          {21, "panel.save"},
		"Panel.test.js Panel.vue Panel":               {7, "shallowMount(Panel)"},
		"Panel.test.js Panel.vue save":                {8, "view.vm.save"},
	}
	for _, r := range snap.Relations {
		if r.Type != "TESTS" {
			continue
		}
		to := symbols[r.ToID]
		path := files[r.FromID]
		key := path + " " + to.FilePath + " " + to.Name
		match, ok := want[key]
		if !ok {
			t.Errorf("unexpected or duplicate test edge %s: %+v", key, r)
			continue
		}
		delete(want, key)
		if len(r.Evidence) != 1 || r.Evidence[0].FilePath != path || r.Evidence[0].Detail != match.detail || r.Evidence[0].StartLine != match.line || r.Evidence[0].EndLine != match.line || r.Evidence[0].Kind != "test_call" || r.Resolution != "import_resolved" {
			t.Errorf("%s: want %+v, got %+v", key, match, r)
		}
	}
	for key := range want {
		t.Errorf("missing %s", key)
	}
}

func TestVueSpecSearchSuggestions(t *testing.T) {
	repo := t.TempDir()
	copyFixtureTree(t, "testdata/vue-specs", repo)
	opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
	snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	cache := newCachedSearchSnapshot("test", "commit", "tree", opts, snap, t.Context())
	store := filepath.Join(t.TempDir(), "store.sqlite")
	if err := buildSearchStore(t.Context(), store, "digest", nil, &cache); err != nil {
		t.Fatal(err)
	}
	symbols := map[string]SymbolRecord{}
	files := map[string][]SymbolRecord{}
	for _, s := range snap.Symbols {
		symbols[s.ID] = s
		files[s.FilePath] = append(files[s.FilePath], s)
	}
	read := func(path string) (string, bool) {
		data, err := os.ReadFile(filepath.Join(repo, path))
		return string(data), err == nil
	}
	for _, tt := range []struct {
		anchor, source, path string
		line                 int
	}{
		{"immediateDraft", "iteration.js", "immediate.spec.ts", 10},
		{"rejectForwardedDraft", "subject.js", "forwarded.spec.ts", 37},
		{"assertedDraft", "subject.js", "assertions.spec.ts", 8},
		{"rejectDraft", "subject.js", "vitest-fails.spec.ts", 6},
		{"rejectTitle", "subject.js", "jest-failing.spec.js", 5},
		{"parameterDraft", "subject.js", "parameterized.spec.ts", 6},
		{"prepareDraft", "subject.js", "helpers.spec.ts", 11},
		{"dormantDraft", "subject.js", "", 0},
		{"eachRow", "iteration.js", "iterators.spec.js", 5},
		{"verifyRow", "iteration.js", "named.spec.ts", 3},
		{"neverRegistered", "subject.js", "", 0},
		{"inspectDraft", "models.ts", "namespace.spec.ts", 7},
		{"secondDraft", "models.ts", "namespace.spec.ts", 19},
		{"publishDraft", "plain.js", "defaults.spec.js", 5},
		{"afterSave", "subject.js", "ImportTest.js", 14},
		{"isBreached", "subject.js", "testdata/scenarios.js", 4},
		{"usePanel", "models.ts", "tests/panel.spec.ts", 20},
		{"useSettings", "models.ts", "inline.spec.ts", 3},
		{"pagination", "subject.js", "ImportTest.js", 11},
	} {
		t.Run(tt.anchor, func(t *testing.T) {
			var anchor SymbolRecord
			for _, s := range files[tt.source] {
				if s.Name == tt.anchor {
					anchor = s
				}
			}
			if anchor.ID == "" {
				t.Fatal("missing test subject")
			}
			block := buildSearchContractContext(nil, []SymbolRecord{anchor}, buildSearchQuery(tt.anchor), snap.Relations, testSearchSymbolIndex(symbols), files, read, false)
			if tt.path == "" {
				got, err := QuerySearchStoreContext(t.Context(), store, "digest", tt.anchor, 1, 1, 0)
				if err != nil || block.test != nil || len(got.Tests) != 0 {
					t.Fatalf("unregistered test leaked: memory=%+v store=%+v err=%v", block.test, got.Tests, err)
				}
				return
			}
			if block.test == nil || block.test.Kind != "file" || block.test.FilePath != tt.path || block.test.FocusLine != tt.line {
				t.Fatalf("covering test: %+v", block.test)
			}
			got, err := QuerySearchStoreContext(t.Context(), store, "digest", tt.anchor, 1, 1, 0)
			if err != nil {
				t.Fatal(err)
			}
			if len(got.Tests) != 1 || got.Tests[0].ID != fileID(snap.Header.RepoKey, tt.path) || got.Tests[0].Kind != "file" || got.Tests[0].StartLine != tt.line || got.Tests[0].EndLine != tt.line {
				t.Fatalf("store tests: %+v", got.Tests)
			}
			stale, _, err := querySearchStoreContext(t.Context(), store, "digest", "tree", tt.anchor, 1, 1, 0, map[string]struct{}{tt.path: {}})
			if err != nil || len(stale.Tests) != 0 {
				t.Fatalf("excluded test leaked: %+v, error %v", stale.Tests, err)
			}
		})
	}
}

// A conventional test path alone does not mean the spec scanner supplied
// registration evidence. Keep mirror and CALLS suggestions for those files.
func TestVueSpecFallbackSuggestions(t *testing.T) {
	repo := t.TempDir()
	writeFile(t, repo, "subject.js", "export function countVisible() {}\nexport function otherAction() {}\n")
	writeFile(t, repo, "integration.spec.js", "import { test } from 'node:test'\nimport { countVisible } from './subject'\nfunction checkCount() { countVisible() }\ntest('visible', checkCount)\n")
	writeFile(t, repo, "other.spec.js", "import { otherAction } from './subject'\nit('other', () => otherAction())\n")
	writeFile(t, repo, "mirror.ts", "export function onlyMirror() {}\n")
	writeFile(t, repo, "mirror.spec.ts", "function checksMirror() { expect(onlyMirror()).toBe(1) }\n")
	read := func(path string) (string, bool) {
		data, err := os.ReadFile(filepath.Join(repo, path))
		return string(data), err == nil
	}
	for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
		t.Run(string(profile), func(t *testing.T) {
			snap, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", ProviderSnapshotOptions{Worktree: true, Profile: profile})
			if err != nil {
				t.Fatal(err)
			}
			symbols := map[string]SymbolRecord{}
			files := map[string][]SymbolRecord{}
			for _, s := range snap.Symbols {
				symbols[s.ID] = s
				files[s.FilePath] = append(files[s.FilePath], s)
			}
			for _, tt := range []struct{ anchor, source, path string }{
				{"countVisible", "subject.js", "integration.spec.js"},
				{"onlyMirror", "mirror.ts", "mirror.spec.ts"},
			} {
				if profile == ProfileSyntaxOnly && tt.anchor == "countVisible" {
					continue
				}
				var anchor SymbolRecord
				for _, s := range files[tt.source] {
					if s.Name == tt.anchor {
						anchor = s
					}
				}
				block := buildSearchContractContext(nil, []SymbolRecord{anchor}, buildSearchQuery(tt.anchor), snap.Relations, testSearchSymbolIndex(symbols), files, read, false)
				if block.test == nil || block.test.FilePath != tt.path || block.test.Kind == "file" {
					t.Errorf("want %s for %s, got %+v", tt.path, tt.anchor, block.test)
				}
			}
		})
	}
}
