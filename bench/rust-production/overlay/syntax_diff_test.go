package sem

import (
	"context"
	"reflect"
	"strings"
	"testing"

	sitter "github.com/smacker/go-tree-sitter"
)

// Both walks see one native tree and the same original source. Compare
// private fields too, including argument names, byte ranges and local flags.
func TestRustSyntaxWalk(t *testing.T) {
	for path, content := range map[string]string{
		"demo.go":   "package x\ntype T[A any] struct{ A, B int; *Other; more struct{ nested string } }\ntype I interface{ Run() error }\nfunc (t *T[A]) Run() error {type Alias int;return nil}\nfunc main(){}",
		"demo.ts":   "export class Demo {handler = (v: string) => {function f(){}; return v}; protected work(v:string): void; work(v:string){function inner(){}}} interface I {p:string; send(s: string): void} export const v = 12, fn = () => v;",
		"view.tsx":  "export const View = () => <div/>; export default class Component { view(){return <View/>} }",
		"demo.js":   "export const a = 1; class C { field = class { run(){} }; m(){ const f = function abc(){}; function helper(){} } }",
		"broken.ts": "class Broken { f(a: {b:number}) { const z = () => 1; }",
		"empty.go":  "",
		"deep.go":   "package x\nfunc deep(){ x := " + strings.Repeat("(", maxParseWalkDepth+1) + "0" + strings.Repeat(")", maxParseWalkDepth+1) + " }",
	} {
		t.Run(path, func(t *testing.T) {
			spec, _ := languageForContent(path, content)
			p := sitter.NewParser()
			defer p.Close()
			p.SetLanguage(spec.grammar)
			src := []byte(content)
			ctx := context.Background()
			tree, err := p.ParseCtx(ctx, nil, src)
			if err != nil {
				t.Fatal(err)
			}
			defer tree.Close()
			var want, got []Entity
			d1 := goWalkEntities(ctx, tree.RootNode(), src, spec.language, "", nil, &want)
			d2 := walkEntities(ctx, tree.RootNode(), src, spec.language, "", nil, &got)
			if d1 != d2 || !reflect.DeepEqual(got, want) {
				t.Fatalf("Rust depth=%t, %+v\nGo depth=%t, %+v", d2, got, d1, want)
			}
		})
	}
}
