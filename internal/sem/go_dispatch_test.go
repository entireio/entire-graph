package sem

import (
	"bytes"
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

// Also runs through serial and parallel streams in TestRustMixedLanguageWorkerOrder.
func writeGoDispatchFixture(t *testing.T, repo string) {
	t.Helper()
	writeFile(t, repo, "go.mod", "module example.com/evidence\n\ngo 1.21\n")
	writeFile(t, repo, "dispatch/go.mod", "module example.org/dispatch\n")
	writeFile(t, repo, "dispatch/external/use.go", unresolvedFirstResult)
	writeFile(t, repo, "dispatch/model/item.go", `package model
type Item struct{}
func (Item) Open(){}
func NewItem() Item {return Item{}}
`)
	writeFile(t, repo, "dispatch/other/alt.go", `package other
type Item struct{}
func (Item) Open(){}
`)
	writeFile(t, repo, "dispatch/view/use.go", `package view
import . "example.org/dispatch/model"
func DotType(item Item){ item.Open() }
func DotFactory(){ NewItem().Open() }
`)
	writeFile(t, repo, "dispatch/view/second.go", `package view
import (
    . "example.org/dispatch/model"
    . "example.org/dispatch/other"
)
func DotAmbiguous(item Item){item.Open()}
`)
	writeFile(t, repo, "dispatch/view/grouped.go", `package view
import (
    . "example.org/dispatch/model"
)
func DotGroup(item Item){ item.Open() }
`)
	writeFile(t, repo, "dispatch/shadow/decl.go", `package shadow
type Product struct{}
func (*Product) Work() {}
func new(any) Product {return Product{}}
`)
	writeFile(t, repo, "dispatch/shadow/use.go", `package shadow
func CustomNew() { p := new(nil); p.Work() }
`)
	// The pinned grammar recovers new(2) as an error. Preserve unrelated
	// builtin calls in this file without treating the parameter as a builtin.
	writeFile(t, repo, "dispatch/new_expr.go", `package dispatch
func AlongsideShadow() { p := new(Primary); p.Run(1) }
// Group also activates the route scanner, which must not mask the file.
func Group() { new(Primary).Reset() }
func ShadowedExpr(new func(int) *Backup) { p := new(2); p.Run(1) }
`)
	writeFile(t, repo, "dispatch/worker.go", `package dispatch
type Runner interface { Run(int) error }
type Source interface { Item() Primary; Pointer() (p *Primary) }
func ValueFromInterface(s Source) { s.Item().Run(0) }
func PointerFromInterface(s Source) { s.Pointer().Reset() }
type Primary struct{}
func (Primary) Run(n int) error { return nil }
func (Primary) Do() {}
type Backup struct{}
func (*Backup) Run(n int) error { return nil }
type Marker interface { Mark() }
type Plain struct{}
func (p /* value */ Plain) Mark() {}
type Mutable struct{}
func (p /* pointer */ *Mutable) Mark() {}
func CommentedReceivers() { Plain{}.Mark(); Mutable{}.Mark() }
type Wrong struct{}
func (Wrong) Run(n string) error { return nil }
type Both interface { Run(int) error; Reset() }
func (*Primary) Reset() {}
func (*Primary) Next() Primary { return Primary{} }
type Incomplete interface { Missing; Run(int) error }
type Child struct { worker *Backup }
type Holder struct { child *Child; service Runner }
type Left struct { choice Primary }
type Right struct { choice Backup }
type Ambiguous struct { Left; Right }
func NewPrimary() Primary {return Primary{}}
func NewBackup() (b *Backup) { return nil }
func Pair() (Primary,error) { return Primary{},nil }
type Foo struct{}
func (Foo) M() {}
func NewFoo() (Foo, error) { return Foo{}, nil }
func (Primary) Unique() {}
type Embedded struct { *Primary }
type Promoted struct { Left }
type Conflict struct { Primary; Backup }

`)
	writeFile(t, repo, "dispatch/use.go", `package dispatch
var globalOne, globalTwo = Primary{}, Backup{}
func MultiGlobal(){globalOne.Run(1);globalTwo.Run(2)}
func MultiLocal(){var p,b=Primary{},Backup{};p.Run(1);b.Run(2)}
func MultiShort(){p,b:=Primary{},Backup{};p.Run(1);b.Run(2)}
func MultiShadow(p Primary){ {p,b:=Backup{},p;p.Run(1);b.Run(2)} }
func BeforeType(p Primary) { type Primary int; p.Run(1) }
func BeforeBlockType() { var p Primary; { type Primary int; q:=p; q.Run(1) } }
func AfterType() { type Primary int; var p Primary; p.Run(1) }
func Through(r Runner) { r.Run(1) }
func ViaLocal() { var r Runner; r.Run(1) }
func ViaAddress() { (&Backup{}).Run(1) }
func Assigned() { x := NewPrimary(); x.Run(1) }
func AssignedPtr() { x := NewBackup(); x.Run(1) }
func Literal() { Primary{}.Run(1) }
func Returned() { NewPrimary().Run(1) }
func GroupedFactory() { x := (NewPrimary)(); x.Run(1) }
func NestedFactory() { ((NewPrimary))().Run(1) }
func GroupedShadow(NewPrimary func() Backup) { x := (NewPrimary)(); x.Run(1) }
func GroupedReceiver(p Primary) { ((p)).Run(1) }
func GroupedConversion(n int) { x := (Value)(n); x.Read() }
func GroupedPointerConversion(p *Primary) { (*Primary)(p).Reset() }
func GroupedGeneric(b Box[Primary]) { x := (Box[Primary])(b); x.Grow() }
func ReturnedPtr() { NewBackup().Run(1) }
func BadLiteral() { Backup{}.Run(1) }
func BadReturn() { NewPrimary().Reset() }
func Local() { x := NewPrimary(); x.Reset() }
func BuiltinNew() { p := new(Primary); p.Run(1) }
func BuiltinNewPointer() { new(Primary).Reset() }
func ShadowedNew(new func(any) Backup) { p := new(nil); p.Run(1) }
func LocalNewType() { type Primary struct{}; p := new(Primary); p.Run(1) }
func (h *Holder) Fields() { h.child.worker.Run(1) }
func ViaField(h Holder) { h.service.Run(1) }
func Unknown(h Ambiguous) { h.choice.Run(1); h.missing.Unique() }
func NoResult() { x := Pair(); x.Run(1) }
func Shadow(NewPrimary func() Backup) { x := NewPrimary(); x.Run(1) }
func MethodValue(h Holder) { _ = h.child.worker.Run }
`)
	// The switch body adds no independent scope. The over-budget
	// function falls back to the original parameter receiver inference.
	writeFile(t, repo, "dispatch/depth.go", "package dispatch\nfunc Switches(h Holder) {"+strings.Repeat("switch { default: ", 28)+"h.child.worker.Run(1)"+strings.Repeat("}", 29)+"\nfunc TooDeep(p Primary) {"+strings.Repeat("{", 65)+"p.Run(1)"+strings.Repeat("}", 66)+"\n")
	writeFile(t, repo, "dispatch/other/use.go", `package other
import d "example.org/dispatch"
type Wrapper struct { Value d.Primary }
func Qualified(w Wrapper) { w.Value.Run(1) }
func Factory() { d.NewPrimary().Run(1) }
func QualifiedFactory() { x := ((d.NewPrimary))(); x.Run(1) }
`)
	writeFile(t, repo, "dispatch/defaults.go", "package dispatch\nvar defaultHolder Holder\nvar defaultNamed Primary\nvar defaultPrimary = NewPrimary()\n")
	writeFile(t, repo, "dispatch/legacy.go", `package dispatch
import d "example.com/evidence/dependency"
func EmbeddedCall(e Embedded) { e.Run(1) }
func PromotedCall(p Promoted) { p.choice.Run(1) }
func ConflictCall(c Conflict) { c.Run(1) }
func NamedPackage() { defaultNamed.Run(1) }
func ViaPackage() { defaultHolder.child.worker.Run(1); defaultPrimary.Run(1) }
func Captured(h Holder) { defer func() { h.child.worker.Run(1) }() }
func Shadowed(r Primary) { func(r *Backup) { r.Run(1) }(nil) }
func Nested(r Primary) { go func() { defer func() { r.Run(1) }() }() }
func Imported() { go func() { d.Do() }() }
func ImportedBeforeLocal() { d.Do(); { d := defaultNamed; d.Do() } }
func ImportedAfterLocal() { { d := defaultNamed; d.Do() }; d.Do() }
func OnlyLocal() { d := defaultNamed; d.Do() }
func LocalClosure() { go func() { x := NewPrimary(); x.Run(1) }() }
func (Holder) Get() Primary { return Primary{} }
func GlobalChain() { defaultHolder.Get().Run(0) }
func GlobalStored() { p := defaultHolder.Get(); p.Reset() }
func StoredChain(h Holder) { a := h.Get(); b := a.Next(); b.Reset() }
func TemporaryChain(h Holder) { a := h.Get(); a.Next().Reset() }
func Store(h Holder) { x := h.Get(); x.Reset() }
func Temporary(h Holder) { h.Get().Reset() }
type Value int
func (Value) Read() {}
func Convert(n int) { x := Value(n); x.Read() }
type Box[T any] struct{}
func (b *Box[T]) Grow() {}
func (b *Box[Primary]) Shield(p Primary) { p.Unique() }
func (b *Box[T]) Push() { b.Grow() }
func Instantiation(b *Box[int]) { b.Grow() }
func Siblings() { { x := NewPrimary(); x.Run(1) }; { x := NewBackup(); x.Run(1) } }
func ShortShadow(m map[int]any) { if defaultNamed, ok := m[1]; ok { defaultNamed.Run(1) } }
func MultiShadow(other func() (any,error)) { defaultNamed, err := other(); if err == nil { defaultNamed.Run(1) } }
func ChannelShadow(ch chan any) { select { case defaultNamed, ok := <-ch: if ok { defaultNamed.Run(1) } } }
func Before() { x := NewPrimary(); { x.Run(1); x := NewBackup(); x.Run(1) } }
func FactoryAlias() { x := defaultPrimary; x.Run(1) }
func SpacedPointer(p * Primary) { p.Reset() }
func GroupedPointer(p (* Primary)) { p.Reset() }
func LocalPointer() { var p * (Primary); p.Reset() }
func FirstResult() {
    x, err := NewFoo()
    if err == nil { x.M() }
}
func Several() {
    p, _ := Pair()
    p.Run(1)
}
`)
	writeFile(t, repo, "dependency/do.go", "package dependency\nfunc Do() {}\n")
	writeFile(t, repo, "dispatch/recovery.go", `package dispatch
import d "example.com/evidence/dependency"
func Recovered(p Primary) { d.Do(); p.Run(1) }
func Broken( {
`)
	var src strings.Builder
	src.WriteString("package many\ntype Sender interface { Send() }\nfunc Many(s Sender) { s.Send() }\n")
	for i := 0; i < goInterfaceImplementationFanoutCap+1; i++ {
		fmt.Fprintf(&src, "type T%d struct{}\nfunc (T%d) Send() {}\n", i, i)
	}
	writeFile(t, repo, "dispatch/many/send.go", src.String())
}

func TestGoDispatch(t *testing.T) {
	repo := t.TempDir()
	writeGoDispatchFixture(t, repo)
	s, err := BuildProviderSnapshot(t.Context(), repo, "test")
	if err != nil {
		t.Fatal(err)
	}
	type edge struct{ from, to string }
	want := map[edge]string{}
	for _, from := range []string{"Through", "ViaField", "ViaLocal"} {
		for _, to := range []string{"Runner.Run", "Primary.Run", "Backup.Run"} {
			want[edge{from, to}] = ""
		}
	}
	for from, to := range map[string]string{
		"DotType": "Item.Open", "DotFactory": "Item.Open", "DotGroup": "Item.Open",
		"BeforeType": "Primary.Run", "BeforeBlockType": "Primary.Run", "NamedPackage": "Primary.Run", "EmbeddedCall": "Primary.Run", "PromotedCall": "Primary.Run", "ViaPackage": "Backup.Run",
		"Captured": "Backup.Run", "Shadowed": "Backup.Run", "Nested": "Primary.Run",
		"LocalClosure": "Primary.Run", "Store": "Primary.Reset", "Temporary": "Holder.Get",
		"Convert": "Value.Read", "Box[T.Push": "Box[T.Grow", "Instantiation": "Box[T.Grow",
		"Switches": "Backup.Run", "TooDeep": "Primary.Run", "Several": "Primary.Run", "Recovered": "Primary.Run",
		"Assigned": "Primary.Run", "AssignedPtr": "Backup.Run", "FirstResult": "Foo.M",
		"CommentedReceivers": "Plain.Mark",
		"FactoryAlias":       "Primary.Run", "SpacedPointer": "Primary.Reset", "GroupedPointer": "Primary.Reset", "LocalPointer": "Primary.Reset",
		"Literal": "Primary.Run", "ViaAddress": "Backup.Run",
		"Returned": "Primary.Run", "ReturnedPtr": "Backup.Run",
		"GroupedFactory": "Primary.Run", "NestedFactory": "Primary.Run", "QualifiedFactory": "Primary.Run",
		"GroupedReceiver": "Primary.Run", "GroupedConversion": "Value.Read",
		"GroupedPointerConversion": "Primary.Reset", "GroupedGeneric": "Box[T.Grow",
		"AlongsideShadow": "Primary.Run", "Group": "Primary.Reset",
		"BuiltinNew": "Primary.Run", "BuiltinNewPointer": "Primary.Reset", "CustomNew": "Product.Work",
		"Local": "Primary.Reset", "Holder.Fields": "Backup.Run",
		"Many": "Sender.Send", "Qualified": "Primary.Run", "Factory": "Primary.Run",
	} {
		want[edge{from, to}] = ""
	}
	for _, name := range []string{"Siblings", "Before", "MultiLocal", "MultiShort", "MultiShadow", "MultiGlobal"} {
		want[edge{name, "Primary.Run"}] = ""
		want[edge{name, "Backup.Run"}] = ""
	}
	want[edge{"ViaPackage", "Primary.Run"}] = ""
	want[edge{"Store", "Holder.Get"}] = ""
	for _, from := range []string{"StoredChain", "TemporaryChain"} {
		want[edge{from, "Holder.Get"}] = ""
		want[edge{from, "Primary.Next"}] = ""
	}
	want[edge{"GlobalChain", "Holder.Get"}] = ""
	want[edge{"GlobalChain", "Primary.Run"}] = ""
	want[edge{"GlobalStored", "Holder.Get"}] = ""
	want[edge{"GlobalStored", "Primary.Reset"}] = ""
	want[edge{"StoredChain", "Primary.Reset"}] = ""
	want[edge{"ValueFromInterface", "Source.Item"}] = ""
	want[edge{"ValueFromInterface", "Primary.Run"}] = ""
	want[edge{"PointerFromInterface", "Source.Pointer"}] = ""
	want[edge{"PointerFromInterface", "Primary.Reset"}] = ""
	for _, caller := range []string{"ImportedBeforeLocal", "ImportedAfterLocal", "OnlyLocal"} {
		want[edge{caller, "Primary.Do"}] = ""
	}
	if hasRelationByLastSegmentWithResolution(s.Relations, "CALLS", "OnlyLocal", "Do", "import_resolved") {
		t.Error("shadowed local produced an imported call")
	}
	for _, caller := range []string{"Imported", "Recovered", "ImportedBeforeLocal", "ImportedAfterLocal"} {
		if !hasRelationByLastSegmentWithResolution(s.Relations, "CALLS", caller, "Do", "import_resolved") {
			t.Errorf("missing imported call from %s", caller)
		}
	}
	want[edge{"Plain", "Marker"}] = "Plain implements Marker"
	want[edge{"Mutable", "Marker"}] = "*Mutable implements Marker"
	want[edge{"Primary", "Runner"}] = "Primary implements Runner"
	want[edge{"Backup", "Runner"}] = "*Backup implements Runner"
	want[edge{"Primary", "Both"}] = "*Primary implements Both"
	for i := 0; i < goInterfaceImplementationFanoutCap+1; i++ {
		name := fmt.Sprintf("T%d", i)
		want[edge{name, "Sender"}] = name + " implements Sender"
	}
	for _, r := range s.Relations {
		k := edge{lastSegment(r.FromID), lastSegment(r.ToID)}
		if r.Type != "IMPLEMENTS" && (r.Type != "CALLS" || !strings.Contains(r.ToID, ":method:")) {
			continue
		}
		expected, ok := want[k]
		if !ok {
			t.Errorf("unexpected %s %v (%s)", r.Type, k, r.Reason)
			continue
		}
		delete(want, k)
		if r.Resolution != "type_inferred" || len(r.Evidence) == 0 || r.Evidence[0].Detail == "" || expected != "" && r.Evidence[0].Detail != expected {
			t.Errorf("missing type evidence for %v: %#v", k, r)
		}
		if k.from == "FactoryAlias" && (r.Confidence != 0.77 || r.Reason != "method call resolved via Go receiver type") {
			t.Errorf("factory alias used direct receiver confidence: %#v", r)
		}
		if (k.from == "Through" || k.from == "ViaField") && k.to != "Runner.Run" && r.Confidence != 0.7 {
			t.Errorf("candidate %v confidence %v", k, r.Confidence)
		}
	}
	for k := range want {
		t.Errorf("missing %v", k)
	}
}

const unresolvedFirstResult = `package external
import ext "example.org/missing"
type Other struct{}
func (Other) M() {}
func Unresolved() { x, err := ext.New(); if err == nil { x.M() } }
`

func TestGoDispatchUnresolvedFirstResult(t *testing.T) {
	// No factory declaration exists, so only flat lookup can see x.M.
	// Inspect the plan directly: an eligible call need not yield an edge.
	const path = "use.go"
	files := []FileRecord{{Path: path, Language: "Go"}}
	records := map[string][]SymbolRecord{path: {
		{ID: "Other.M", FilePath: path, Kind: "method", sourceStartByte: strings.Index(unresolvedFirstResult, "func (Other)")},
		{ID: "Unresolved", FilePath: path, Kind: "function", sourceStartByte: strings.Index(unresolvedFirstResult, "func Unresolved")},
	}}
	index := newGoFileImports(func(string) (string, bool) { return unresolvedFirstResult, true }, files, goModuleIndex{})
	index.indexDispatch(t.Context(), 1, files, records, nil, nil, nil, func(RelationRecord) {}, nil)
	plan := index.dispatch.plans["Unresolved"]
	if !plan.flat["x.M"] || len(plan.calls) != 0 {
		t.Fatalf("unresolved first result should only enter flat lookup: %+v", plan)
	}
}

func TestGoDispatchWorkerOrder(t *testing.T) {
	repo := t.TempDir()
	writeGoDispatchFixture(t, repo)
	writeGoInterfaceIdentityFixture(t, repo)
	var serial []byte
	for _, workers := range []int{1, 4} {
		var out bytes.Buffer
		opts := ProviderSnapshotOptions{Worktree: true, Profile: ProfileFull}
		if err := streamSnapshotWithWorkerCount(t.Context(), repo, "test", opts, workers, json.NewEncoder(&out).Encode); err != nil {
			t.Fatal(err)
		}
		if workers == 1 {
			serial = out.Bytes()
		} else if !bytes.Equal(serial, out.Bytes()) {
			t.Fatal("worker count changed dispatch output")
		}
	}
}
