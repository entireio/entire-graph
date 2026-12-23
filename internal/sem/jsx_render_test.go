package sem

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func TestJSXRenderCalls(t *testing.T) {
	for _, ext := range []string{".jsx", ".tsx"} {
		t.Run(ext, func(t *testing.T) {
			repo := t.TempDir()
			copyFixtureTree(t, "testdata/jsx-render", repo)
			writeFile(t, repo, "forward.js", `function Child() { return null }
export * from './library'
export { default as Heading } from './library'
export { default as Card } from './Card'
`)
			writeFile(t, repo, "Forward"+ext, `import { Child as Forwarded, Heading, Card } from './forward'
import { Private } from './library'
function ForwardApp() { return <><Forwarded/><Private/><Heading/><Card/></> }
`)
			writeFile(t, repo, "objects.js", `export const Menu = { Choice() { return null }, child: { Nested() { return null } } }
export const Other = { Choice() { return null }, Missing() { return null } }
`)
			writeFile(t, repo, "Object"+ext, `import { Menu as Controls } from './objects'
function ObjectApp() { return <><Controls.Choice/><Controls.Nested/><Controls.Missing/><Controls/></> }
function ShadowMenu(Controls) { return <Controls.Choice/> }
`)
			writeFile(t, repo, "Expression"+ext, `const Wrapper = class InnerCard {
  static Heading() { return null }
  Body() { return null }
  render() { return <><InnerCard/><InnerCard.Heading/><InnerCard.Body/></> }
  shadow(InnerCard) { return <InnerCard/> }
}
function Outside() { return <InnerCard/> }
`)
			writeFile(t, repo, "inline"+ext, `function Inline() { return null }; export { Inline }
function BlockEnd() { return null } /* comment */ export { BlockEnd }
function Adjacent() { return null }
function LocalButton() { return null } export { LocalButton as InlineButton } export { Adjacent }
fromage()
function HiddenInline() { return null }; const text = "; export { HiddenInline }"
function ImportedOnly() { return null }; export { ImportedOnly } from './other'
`)
			writeFile(t, repo, "InlineApp"+ext, `import { Inline, BlockEnd, InlineButton, Adjacent, HiddenInline, ImportedOnly } from './inline'
function InlineApp() { return <><Inline/><BlockEnd/><InlineButton/><Adjacent/><HiddenInline/><ImportedOnly/></> }
`)
			writeFile(t, repo, "types"+ext, `export function type() { return null }
export function OnlyType() { return null }
`)
			writeFile(t, repo, "TypeAlias"+ext, `import { type as ChildAlias } from './types'
function UsingTypeName() { return <ChildAlias/> }
`)
			if ext == ".tsx" {
				writeFile(t, repo, "typeOnlyList.tsx", `function NonValue() { return null }; export { type NonValue }`)
				writeFile(t, repo, "Namespace.tsx", `namespace UI {
  export function Tile() { return null }
  export const ActionTile = () => null
  function PrivateTile() { return null }
  export namespace Group { export function NestedTile() { return null } }
}
abstract class AbstractMenu { static Item() { return null } Instance() { return null } }
function NamespaceApp() {
  return <><UI.Tile/><UI.ActionTile/><UI.Group.NestedTile/><UI.PrivateTile/></>
}
function AbstractApp() { return <><AbstractMenu.Item/><AbstractMenu.Instance/></> }
function HiddenUI(UI: any) { return <UI.Tile/> }
import { type /* no value */ OnlyType } from './types'
import { NonValue } from './typeOnlyList'
function TypeOnlyApp() { return <><OnlyType/><NonValue/></> }
`)

				writeFile(t, repo, "Bindings.tsx", `import type { Child as ChildType } from './library'
import { type Child as OtherType } from './library'
function Joined() { return null }
namespace Joined { export const x = 1 }
function MergedApp() { return <><Joined/><ChildType/><OtherType/></> }
function ShadowJoined(Joined: any) { return <Joined/> }
`)
				writeFile(t, repo, "Overload.tsx", `function Overloaded(): any;
function Overloaded() { return null }
function OverloadApp() { return <Overloaded/> }
`)
				for _, base := range []string{"App", "library", "Card", "Toolbar"} {
					if err := os.Rename(filepath.Join(repo, base+".jsx"), filepath.Join(repo, base+ext)); err != nil {
						t.Fatal(err)
					}
				}
			}
			for _, profile := range []Profile{ProfileSyntaxOnly, ProfileFast, ProfileFull} {
				t.Run(string(profile), func(t *testing.T) {
					if profile != ProfileSyntaxOnly {
						checkJSXCalls(t, repo, ext, profile)
					}
					opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
					assertSnapshotWorkerOrder(t, repo, opts)
					if ext == ".tsx" && profile == ProfileFull {
						// Menu is an untyped argument shadowing a namespace import.
						// Go treats it as the exported class. Rust omits that link.
						prefix := "local/" + filepath.Base(repo) + ":TypeScript:"
						shadow := prefix + "App.tsx:function:Shadow"
						assertSignatureParity(t, repo, opts, map[signatureEdge]signatureTargets{
							{shadow, "USES_TYPE"}:  {goTarget: prefix + "library.tsx:class:Menu"},
							{shadow, "PARAM_TYPE"}: {},
						})
						return
					}
					assertRustSnapshotParity(t, repo, opts)
				})
			}
		})
	}
}

func checkJSXCalls(t *testing.T, repo, ext string, profile Profile) {
	t.Helper()
	opts := ProviderSnapshotOptions{Worktree: true, Profile: profile}
	snapshot, err := BuildProviderSnapshotWithOptions(t.Context(), repo, "test", opts)
	if err != nil {
		t.Fatal(err)
	}
	ids := map[string]string{}
	for _, s := range snapshot.Symbols {
		if s.FilePath == "objects.js" && s.Name == "Choice" {
			if s.StartLine == 1 {
				ids["objects.Menu.Choice"] = s.ID
			}
			continue
		}
		if s.QualifiedName == "Child" && s.FilePath != "library"+ext {
			continue
		}
		ids[s.QualifiedName] = s.ID
	}
	path := "App" + ext
	site := func(tag string, line int) Evidence {
		return Evidence{Kind: "render_site", FilePath: path, StartLine: line, EndLine: line, Detail: tag}
	}
	call := func(start, end int) Evidence {
		return Evidence{Kind: "call_site", FilePath: path, StartLine: start, EndLine: end, Detail: "Local"}
	}
	many := []Evidence{call(34, 37)}
	for range 7 {
		many = append(many, site("Local", 36))
	}
	expected := map[[2]string][]Evidence{
		{ids["UsingTypeName"], ids["type"]}:            {{Kind: "render_site", FilePath: "TypeAlias" + ext, StartLine: 2, EndLine: 2, Detail: "ChildAlias"}},
		{ids["ObjectApp"], ids["objects.Menu.Choice"]}: {{Kind: "render_site", FilePath: "Object" + ext, StartLine: 2, EndLine: 2, Detail: "Controls.Choice"}},
		{ids["ForwardApp"], ids["Child"]}:              {{Kind: "render_site", FilePath: "Forward" + ext, StartLine: 3, EndLine: 3, Detail: "Forwarded"}},
		{ids["ForwardApp"], ids["Heading"]}:            {{Kind: "render_site", FilePath: "Forward" + ext, StartLine: 3, EndLine: 3, Detail: "Heading"}},
		{ids["ForwardApp"], ids["Card"]}:               {{Kind: "render_site", FilePath: "Forward" + ext, StartLine: 3, EndLine: 3, Detail: "Card"}},
		{ids["Multiple"], ids["Second"]}:               {site("Menu.Second", 62)},
		{ids["Multiple"], ids["Third"]}:                {site("Menu.Third", 62)},
		{ids["App"], ids["Child"]}:                     {site("Child", 14), site("Child", 18)},
		{ids["App"], ids["Local"]}:                     {call(11, 23), site("Local", 17)},
		{ids["App"], ids["Panel"]}:                     {site("Panel", 17)},
		{ids["App"], ids["Arrow"]}:                     {site("Arrow", 17)},
		{ids["App"], ids["Action"]}:                    {site("Buttons.Action", 20)},
		{ids["App"], ids["Heading"]}:                   {site("Lead", 15)},
		{ids["App"], ids["Card"]}:                      {site("Anonymous", 20)},
		{ids["App"], ids["Label"]}:                     {site("Badge", 15), site("Glyph", 15)},
		{ids["App"], ids["Item"]}:                      {site("Menu.Item", 16)},
		{ids["Panel.render"], ids["Local"]}:            {site("Local", 7)},
		{ids["Inner"], ids["Child"]}:                   {site("Child", 31)},
		{ids["Actions"], ids["Dialog.Open"]}:           {site("Dialog.Open", 41)},
		{ids["Many"], ids["Local"]}:                    many,
		{ids["MemberCalls"], ids["Dialog.Open"]}:       {{Kind: "call_site", FilePath: path, StartLine: 49, EndLine: 52, Detail: "Dialog.Open"}, site("Dialog.Open", 51)},
		{ids["Fields"], ids["Tabs.Tab"]}:               {site("Tabs.Tab", 53)},
		{ids["Fields"], ids["Tabs.Pane"]}:              {site("Tabs.Pane", 53)},
		{ids["Namespace"], ids["Menu.Entry"]}:          {site("UI.Menu.Entry", 66), site("UI.Menu.Entry", 67)},
		{ids["Namespace"], ids["Menu.Button"]}:         {site("UI.Menu.Button", 66)},
		{ids["Imported"], ids["Menu.Entry"]}:           {site("List.Entry", 56)},
		{ids["Imported"], ids["Menu.Button"]}:          {site("List.Button", 56)},
		{ids["Imported"], ids["Toolbar.Entry"]}:        {site("Tools.Entry", 57)},
		{ids["Imported"], ids["Toolbar.Button"]}:       {site("Tools.Button", 57)},
	}
	for tag, target := range map[string]string{"Inline": "Inline", "BlockEnd": "BlockEnd", "InlineButton": "LocalButton", "Adjacent": "Adjacent"} {
		expected[[2]string{ids["InlineApp"], ids[target]}] = []Evidence{{Kind: "render_site", FilePath: "InlineApp" + ext, StartLine: 2, EndLine: 2, Detail: tag}}
	}
	for _, target := range []string{"InnerCard", "InnerCard.Heading"} {
		expected[[2]string{ids["InnerCard.render"], ids[target]}] = []Evidence{{Kind: "render_site", FilePath: "Expression" + ext, StartLine: 4, EndLine: 4, Detail: target}}
	}
	if ext == ".tsx" {
		for _, s := range snapshot.Symbols {
			if s.Name == "Overloaded" && s.StartLine == 2 {
				ids["Overloaded"] = s.ID
			}
		}
		for _, tc := range []struct {
			from, to, tag string
			line          int
		}{
			{"NamespaceApp", "Tile", "UI.Tile", 9},
			{"NamespaceApp", "ActionTile", "UI.ActionTile", 9},
			{"NamespaceApp", "NestedTile", "UI.Group.NestedTile", 9},
			{"AbstractApp", "AbstractMenu.Item", "AbstractMenu.Item", 11},
		} {
			expected[[2]string{ids[tc.from], ids[tc.to]}] = []Evidence{{Kind: "render_site", FilePath: "Namespace.tsx", StartLine: tc.line, EndLine: tc.line, Detail: tc.tag}}
		}
		expected[[2]string{ids["MergedApp"], ids["Joined"]}] = []Evidence{{Kind: "render_site", FilePath: "Bindings.tsx", StartLine: 5, EndLine: 5, Detail: "Joined"}}
		expected[[2]string{ids["OverloadApp"], ids["Overloaded"]}] = []Evidence{{Kind: "render_site", FilePath: "Overload.tsx", StartLine: 3, EndLine: 3, Detail: "Overloaded"}}
	}
	for _, r := range snapshot.Relations {
		switch r.Type {
		case "CALLS":
			pair := [2]string{r.FromID, r.ToID}
			want, ok := expected[pair]
			if profile == ProfileFast {
				want = nil
			}
			if !ok || !slices.Equal(r.Evidence, want) {
				t.Errorf("unexpected call or evidence %+v, want %+v", r, want)
			}
			delete(expected, pair)
			if profile == ProfileFull && r.FromID == ids["Many"] && (r.EvidenceDropped != 2 || !slices.Equal(r.WarningCodes, []string{"EVIDENCE_TRUNCATED"})) {
				t.Errorf("missing evidence disclosure %+v", r)
			}
		case "ACCESSES", "RENDERS", "CONSTRUCTS":
			t.Errorf("wrong render relation %+v", r)
		}
	}
	if len(expected) > 0 {
		t.Errorf("missing CALLS: %+v", expected)
	}
}
