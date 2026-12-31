//! Calls through values whose class follows from other code: the element of
//! a collection, a loop variable, a private member, a superclass method.
//! Each case lists every CALLS edge, so an edge too many fails as well.
use super::*;

fn check(sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: match path.rsplit('.').next() {
                Some("ts") => "TypeScript",
                Some("js") => "JavaScript",
                Some("py") => "Python",
                Some("go") => "Go",
                Some("cs") => "C#",
                Some("fs") => "F#",
                Some("rs") => "Rust",
                Some("rb") => "Ruby",
                _ => "",
            }
            .into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let names = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut found = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            let name = |id: &str| names.get(id).copied().unwrap_or("").to_owned();
            found.push((name(&r.from_id), name(&r.to_id)));
        }
    });
    let mut expected: Vec<_> = expected
        .iter()
        .map(|&(from, to)| (from.to_owned(), to.to_owned()))
        .collect();
    found.sort();
    found.dedup();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn text_with_code_in_it_holds_calls() {
    check(
        &[(
            "a.ts",
            "function name() { return ''; }\n\
             export function greet() { return `hi ${name()} ${`${name()}`}`; }\n\
             export function plain() { return '${name()}'; }\n",
        )],
        &[("greet", "name")],
    );
    check(
        &[(
            "a.py",
            "def name():\n    pass\ndef greet():\n    return f'hi {name()!r:>{4}}'\n\
             def plain():\n    return '{name()}'\n",
        )],
        &[("greet", "name")],
    );
}

#[test]
fn a_function_calls_the_functions_nested_in_it() {
    check(
        &[(
            "a.js",
            "function outer() {\n  function inner() {}\n  inner();\n}\n\
             function shadowed(step) { step(); }\n\
             function hoisted() {\n  step();\n  function step() {}\n}\n",
        )],
        &[("outer", "inner"), ("hoisted", "step")],
    );
    check(
        &[(
            "a.py",
            "def outer(flag):\n    def inner():\n        pass\n    return inner()\n\
             def replaced(other):\n    def local():\n        pass\n    local = other\n    local()\n",
        )],
        &[("outer", "inner")],
    );
}

#[test]
fn private_members_resolve_in_their_own_class_only() {
    check(
        &[(
            "a.ts",
            "class Line { close() {} }\n\
             class Cache {\n\
             \x20 #items = new Map<string, number>();\n\
             \x20 #line = new Line();\n\
             \x20 #arrow = () => {};\n\
             \x20 static #made() {}\n\
             \x20 #sweep() {}\n\
             \x20 delete(key: string) {}\n\
             \x20 prune(key: string) { this.#items.delete(key); }\n\
             \x20 run() { this.#sweep(); this.#arrow(); this.#line.close(); Cache.#made(); }\n\
             }\n\
             class Other extends Cache {\n  #sweep() {}\n  go() { this.#sweep(); }\n}\n",
        )],
        &[
            ("Cache.run", "Cache.#arrow"),
            ("Cache.run", "Cache.#made"),
            ("Cache.run", "Cache.#sweep"),
            ("Cache.run", "Line.close"),
            ("Other.go", "Other.#sweep"),
        ],
    );
}

#[test]
fn elements_of_a_typed_typescript_collection_have_its_type() {
    check(
        &[(
            "a.ts",
            "class Order { settle() {} }\n\
             export function mapped(xs: Order[]) { xs.map(x => x.settle()); }\n\
             export function kept(xs: Order[]) { xs.filter(Boolean).forEach(x => x.settle()); }\n\
             export function looped(xs: Set<Order>) { for (const x of xs) x.settle(); }\n\
             export function first(xs: readonly Order[]) { xs[0].settle(); }\n\
             export function maybe(x?: Order) { x?.settle(); }\n\
             export function typed(xs: any) { xs.map((x: Order) => x.settle()); }\n\
             export function any_unknown(xs: any[]) { xs.map(x => x.settle()); }\n\
             export function keys_unknown(xs: Order[]) { for (const x in xs) x.settle(); }\n\
             export function index_unknown(xs: Order[]) { xs.map((_, x) => x.settle()); }\n\
             export function generic_unknown<Order>(xs: Order[]) { xs.map(x => x.settle()); }\n\
             export function hidden_unknown(xs: Order[], ys: any) {\n\
             \x20 for (const x of xs) { ys.forEach((x) => x.settle()); }\n}\n",
        )],
        &[
            ("mapped", "Order.settle"),
            ("kept", "Order.settle"),
            ("looped", "Order.settle"),
            ("first", "Order.settle"),
            ("maybe", "Order.settle"),
            ("typed", "Order.settle"),
        ],
    );
}

#[test]
fn typescript_super_stops_at_a_base_outside_the_repository() {
    check(
        &[
            (
                "a.ts",
                "import { Remote } from 'remote';\n\
                 class Base { save() {} }\n\
                 class Middle extends Base {}\n\
                 class Local extends Middle { save() { super.save(); } }\n\
                 class Far extends Remote { save() { super.save(); } }\n",
            ),
            ("b.ts", "export class Remote { save() {} }\n"),
        ],
        &[("Local.save", "Base.save")],
    );
}

#[test]
fn a_namespace_import_reaches_names_with_a_dollar_sign() {
    check(
        &[
            (
                "lib.ts",
                "export function $create() {}\nexport type $Shape = {};\n",
            ),
            (
                "a.ts",
                "import * as lib from './lib';\n\
                 export function make() { lib.$create(); }\n\
                 export function not() { lib.$Shape(); }\n",
            ),
        ],
        &[("make", "$create")],
    );
}

#[test]
fn a_function_returned_by_another_is_not_named_at_the_call() {
    check(
        &[(
            "a.ts",
            "function run() {}\nfunction pick() { return run; }\n\
             const made = pick();\nexport function go() { made(); }\n",
        )],
        &[("", "pick")],
    );
}

#[test]
fn python_super_follows_the_method_resolution_order() {
    check(
        &[(
            "a.py",
            "from remote import Remote\n\
             class Base:\n    def save(self):\n        pass\n\
             class Left(Base):\n    pass\n\
             class Right(Base):\n    def save(self):\n        super().save()\n\
             class Both(Left, Right):\n    def save(self):\n        super().save()\n\
             class Named(Base):\n    def save(self):\n        super(Named, self).save()\n\
             class Far(Remote, Base):\n    def save(self):\n        super().save()\n",
        )],
        &[
            ("Right.save", "Base.save"),
            ("Both.save", "Right.save"),
            ("Named.save", "Base.save"),
        ],
    );
}

#[test]
fn python_annotations_in_quotes_and_elements_give_the_class() {
    check(
        &[(
            "a.py",
            "from typing import Dict, List, Optional\n\
             class Order:\n    def settle(self):\n        pass\n\
             def quoted(x: 'Order'):\n    x.settle()\n\
             def optional(x: 'Optional[Order]'):\n    x.settle()\n\
             def looped(xs: List[Order]):\n    for x in xs:\n        x.settle()\n\
             def paired(xs: Dict[str, Order]):\n    return [x.settle() for _, x in xs.items()]\n\
             def first(xs: 'list[Order]'):\n    xs[0].settle()\n\
             def untyped_unknown(xs):\n    for x in xs:\n        x.settle()\n\
             def keys_unknown(xs: Dict[str, Order]):\n    for x in xs:\n        x.settle()\n\
             def rebound_unknown(xs: List[Order], y):\n    for x in xs:\n        x = y\n        x.settle()\n\
             def hidden_unknown(xs: List[Order], ys):\n    for x in xs:\n        [x.settle() for x in ys]\n",
        )],
        &[
            ("quoted", "Order.settle"),
            ("optional", "Order.settle"),
            ("looped", "Order.settle"),
            ("paired", "Order.settle"),
            ("first", "Order.settle"),
        ],
    );
}

#[test]
fn a_common_type_name_links_when_the_repository_defines_it() {
    check(
        &[
            ("models.py", "def URL():\n    pass\n"),
            (
                "a.py",
                "from models import URL\nfrom requests import Request\n\
                 def link():\n    URL()\n\
                 def far():\n    Request()\n\
                 def given(URL):\n    URL()\n",
            ),
            ("b.py", "def Request():\n    pass\n"),
        ],
        &[("link", "URL")],
    );
}

#[test]
fn go_range_variables_and_elements_have_the_element_type() {
    check(
        &[
            ("go.mod", "module example.com/a\n"),
            (
                "a.go",
                "package a\n\
                 type Order struct{}\nfunc (o *Order) Settle() {}\n\
                 type Shop struct{ byName map[string]*Order }\n\
                 func Slice(xs []*Order) { for _, x := range xs { x.Settle() } }\n\
                 func First(xs [2]Order) { xs[0].Settle() }\n\
                 func (s Shop) Field() { s.byName[\"a\"].Settle() }\n\
                 func Received(xs chan *Order) { for x := range xs { x.Settle() } }\n\
                 func Position(xs []*Order) { for x := range xs { x.Settle() } }\n\
                 func Hidden(xs []*Order, y any) { for _, x := range xs { x := y; x.Settle() } }\n\
                 func Generic[Order any](xs []Order) { for _, x := range xs { x.Settle() } }\n",
            ),
        ],
        &[
            ("Slice", "Order.Settle"),
            ("First", "Order.Settle"),
            ("Shop.Field", "Order.Settle"),
            ("Received", "Order.Settle"),
        ],
    );
}

#[test]
fn csharp_foreach_variables_and_typed_locals_have_a_class() {
    check(
        &[(
            "A.cs",
            "class Order { public void Settle() {} }\n\
             class Shop {\n\
             \x20 void Typed(object xs) { foreach (Order x in xs) { x.Settle(); } }\n\
             \x20 void Inferred(Order[] xs) { foreach (var x in xs) { x.Settle(); } }\n\
             \x20 void Local(object y) { Order x = (Order)y; x.Settle(); }\n\
             \x20 void Unknown(dynamic xs) { foreach (var x in xs) { x.Settle(); } }\n\
             \x20 void Generic<Order>(Order[] xs) { foreach (Order x in xs) { x.Settle(); } }\n\
             }\n",
        )],
        &[
            ("Shop.Typed", "Order.Settle"),
            ("Shop.Inferred", "Order.Settle"),
            ("Shop.Local", "Order.Settle"),
        ],
    );
}

#[test]
fn rust_loop_variables_have_the_element_type() {
    check(
        &[
            ("Cargo.toml", "[package]\nname = \"a\"\n"),
            (
                "src/lib.rs",
                "pub struct Order;\nimpl Order { pub fn settle(&self) {} }\n\
                 pub struct Shop { xs: Vec<Order> }\n\
                 impl Shop { fn field(&self) { for x in &self.xs { x.settle(); } } }\n\
                 pub fn slice(xs: &[Order]) { for x in xs.iter() { x.settle(); } }\n\
                 pub fn first(xs: Vec<Order>) { xs[0].settle(); }\n\
                 pub fn part(xs: Vec<Order>) { xs[1..].settle(); }\n\
                 pub fn hidden(xs: &[Order], y: impl Fn()) { for x in xs { let x = y(); x.settle(); } }\n\
                 pub fn counted(xs: &[Order]) { for x in xs.iter().enumerate() { x.settle(); } }\n\
                 pub fn generic<Order>(xs: Vec<Order>) { for x in xs { x.settle(); } }\n",
            ),
        ],
        &[
            ("Shop.field", "Order.settle"),
            ("slice", "Order.settle"),
            ("first", "Order.settle"),
        ],
    );
}

#[test]
fn a_member_that_later_code_can_replace_is_not_certain() {
    check(
        &[(
            "a.ts",
            "function make(key: string, other: any) {\n\
             \x20 function first() {}\n  function last() {}\n\
             \x20 return { first, [key]: other, last };\n}\n\
             function spread(other: any) {\n  return { first() {}, ...other, last() {} };\n}\n\
             export function use() {\n\
             \x20 const made = make('', 0);\n  made.first();\n  made.last();\n\
             \x20 const wide = spread(0);\n  wide.first();\n}\n",
        )],
        &[("use", "make"), ("use", "last"), ("use", "spread")],
    );
    check(
        &[(
            "a.py",
            "class Order:\n    def __init__(self, other):\n        self.settle = other\n\
             \x20   def settle(self):\n        pass\n\
             def use(orders: 'list[Order]'):\n    orders[0].settle()\n",
        )],
        &[],
    );
}

#[test]
fn a_python_attribute_needs_a_write_that_has_run() {
    check(
        &[(
            "a.py",
            "class Mailer:\n    def send(self):\n        pass\n\
             class Early:\n    def __init__(self):\n        self.first = Mailer()\n\
             \x20   def start(self):\n        self.second = Mailer()\n\
             \x20   def run(self):\n        self.first.send()\n        self.second.send()\n\
             class Never:\n    def start(self):\n        self.second = Mailer()\n\
             \x20   def run(self):\n        self.second.send()\n",
        )],
        &[("Early.run", "Mailer.send")],
    );
}

#[test]
fn a_module_does_not_give_names_of_the_package_around_it() {
    check(
        &[
            ("acme/__init__.py", "def found():\n    pass\n"),
            ("acme/service.py", "def other():\n    pass\n"),
            (
                "a.py",
                "import acme.service\n\
                 def use():\n    acme.service.found()\n    acme.service.other()\n    acme.found()\n",
            ),
        ],
        &[("use", "other"), ("use", "found")],
    );
}

// Runs `sources` on another thread and fails instead of hanging.
fn within_seconds(seconds: u64, path: &'static str, text: String) {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut inv = Inventory {
            files: vec![File {
                id: format!("file:{path}"),
                path: path.into(),
                language: if path.ends_with(".py") {
                    "Python"
                } else {
                    "JavaScript"
                }
                .into(),
                content: text.into_bytes().into(),
                ..Default::default()
            }],
            full: true,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        crate::edges::resolve(&inv, &mut |_| {});
        done.send(()).ok();
    });
    let finished = finished.recv_timeout(std::time::Duration::from_secs(seconds));
    assert!(finished.is_ok(), "{path} took over {seconds} s");
}

#[test]
fn a_value_nested_in_itself_many_times_is_not_compared_in_full() {
    let mut text = String::from("class A:\n    def m(self): pass\ndef f():\n    a0 = b0 = A()\n");
    for i in 0..40 {
        let n = i + 1;
        text += &format!(
            "    a{n} = (a{i}, a{i})\n    b{n} = (b{i}, b{i})\n    a{n}.z()\n    b{n}.z()\n"
        );
    }
    text += "    [a40, b40][0].z()\n";
    within_seconds(20, "a.py", text);
}

#[test]
fn many_writes_loops_and_functions_stay_near_linear() {
    let mut writes = String::from("class A:\n    def m(self): pass\n");
    for i in 0..4000 {
        writes += &format!("a = A()\ndef f{i}():\n    a.m()\n");
    }
    within_seconds(20, "writes.py", writes);
    let mut loops = String::from("class A { m() {} }\nfunction f(xs) {\n  var x;\n");
    for _ in 0..4000 {
        loops += "  for (x of xs) { x.m(); }\n";
    }
    loops += "}\n";
    within_seconds(20, "loops.js", loops);
    let mut chain = String::from("class C0 { m() {} }\n");
    for i in 0..3000 {
        chain += &format!("class C{} extends C{i} {{ n() {{ this.m(); }} }}\n", i + 1);
    }
    within_seconds(20, "chain.js", chain);
    let spread: String = (0..20_000).map(|i| format!("  a{i}: 1, ...x,\n")).collect();
    within_seconds(
        20,
        "spread.js",
        format!("const x = {{}};\nconst o = {{\n{spread}}};\no.a1.m();\n"),
    );
}

const OTHER: &str = "class Order { settle() {} }\nclass Refund extends Order { settle() {} }\n";

#[test]
fn a_type_test_holds_only_where_its_condition_implies_it() {
    let text = format!(
        "{OTHER}export function sound(x: any, y: boolean) {{\n\
         \x20 if (x instanceof Refund) {{ x.settle(); }}\n}}\n\
         export function and(x: any, y: boolean) {{\n\
         \x20 if (y && (x instanceof Refund)) {{ x.settle(); }}\n}}\n\
         export function either(x: any, y: boolean) {{\n\
         \x20 if (x instanceof Refund || y) {{ x.settle(); }}\n}}\n\
         export function not(x: any) {{\n\
         \x20 if (x instanceof Refund !== true) {{ x.settle(); }}\n}}\n\
         export function no(x: any) {{\n\
         \x20 if (x instanceof Refund === false) {{ x.settle(); }}\n}}\n\
         export function ternary(x: any, y: boolean) {{\n\
         \x20 return x instanceof Refund || y ? x.settle() : 0;\n}}\n\
         export function negated(x: any) {{\n\
         \x20 if (!(x instanceof Refund)) {{ x.settle(); }}\n\
         \x20 if (!!(x instanceof Refund)) {{ x.settle(); }}\n}}\n\
         export function later(x: any, other: any) {{\n\
         \x20 if (x instanceof Refund) {{\n\
         \x20   const run = () => x.settle();\n    x = other;\n    run();\n  }}\n}}\n"
    );
    check(
        &[("a.ts", &text)],
        &[
            ("sound", "Refund.settle"),
            ("and", "Refund.settle"),
            ("negated", "Refund.settle"),
            ("later", "run"),
        ],
    );
}

#[test]
fn an_inferred_collection_that_code_adds_to_has_unknown_elements() {
    check(
        &[(
            "a.js",
            "class Order { settle() {} }\n\
             const kept = [new Order()];\n\
             const shared = [new Order()];\nshared.push(other());\n\
             function other(v) { return v; }\n\
             class Shop {\n\
             \x20 constructor() { this.orders = [new Order()]; this.fixed = [new Order()]; }\n\
             \x20 add(o) { this.orders.push(o); }\n\
             \x20 run() { this.orders[0].settle(); }\n\
             \x20 good() { this.fixed[0].settle(); }\n}\n\
             function good() { kept[0].settle(); }\n\
             function module() { shared[0].settle(); }\n\
             function write(o) { const xs = [new Order()]; xs[0] = o; xs[0].settle(); }\n\
             function mapped(o) { const xs = new Map([[1, new Order()]]); xs.set(1, o); xs.get(1).settle(); }\n\
             function alias(o) { const xs = [new Order()]; const ys = xs; ys.unshift(o); xs[0].settle(); }\n",
        )],
        &[
            ("", "other"),
            ("good", "Order.settle"),
            ("Shop.good", "Order.settle"),
        ],
    );
    check(
        &[(
            "a.py",
            "from typing import List\n\
             class Order:\n    def settle(self):\n        pass\n\
             shared = [Order()]\n\
             def add(o):\n    shared.append(o)\n\
             def module():\n    shared[0].settle()\n\
             def local(o):\n    xs = {1: Order()}\n    xs[1] = o\n    xs[1].settle()\n\
             def grown(o):\n    xs = [Order()]\n    xs += o\n    xs[0].settle()\n\
             def nested(o):\n    xs = {1: [Order()]}\n    xs[1].append(o)\n    xs[1][0].settle()\n\
             def typed(xs: List[Order], o):\n    xs.append(o)\n    xs[0].settle()\n\
             def held(o):\n    xs: List[Order] = [Order()]\n    xs.append(o)\n    xs[0].settle()\n\
             class Shop:\n    def __init__(self):\n        self.orders = [Order()]\n\
             \x20   def add(self, o):\n        self.orders.extend(o)\n\
             \x20   def run(self):\n        self.orders[0].settle()\n",
        )],
        &[("typed", "Order.settle"), ("held", "Order.settle")],
    );
}

#[test]
fn a_member_written_by_name_from_outside_is_unknown() {
    check(
        &[(
            "a.js",
            "class Order { settle() {} }\n\
             const a = { order: new Order() };\na['order'] = null;\n\
             const b = { second: new Order() };\nObject.assign(b, { second: 1 });\n\
             const c = { third: new Order() };\nObject.defineProperty(c, 'third', {});\n\
             const d = { fourth: new Order(), value: new Order() };\n\
             Object.defineProperty(d, 'fifth', { value: 1 });\n\
             function use() { a.order.settle(); b.second.settle(); c.third.settle(); }\n\
             function good() { d.fourth.settle(); }\n\
             function described() { d.value.settle(); }\n",
        )],
        &[("good", "Order.settle"), ("described", "Order.settle")],
    );
}

#[test]
fn a_typed_this_parameter_names_the_receiver() {
    check(
        &[(
            "a.ts",
            "class Order { settle() {} }\n\
             export function run(this: Order) {\n  this.settle();\n\
             \x20 const arrow = () => this.settle();\n}\n\
             export function outer(this: Order) {\n\
             \x20 function inner() { this.settle(); }\n}\n\
             class Node { walk() {} same(other: this) { other.walk(); } }\n",
        )],
        &[
            ("run", "Order.settle"),
            ("arrow", "Order.settle"),
            ("Node.same", "Node.walk"),
        ],
    );
}

#[test]
fn a_csharp_local_built_with_new_has_the_constructed_type() {
    check(
        &[(
            "a.cs",
            "using System; using System.Collections.Generic;\n\
             interface IR { void Run(); }\n\
             class Base1 { public virtual void Run() {} public void Bs() {} }\n\
             class Impl : Base1, IR, IDisposable { public override void Run() {} public void Dispose() {} }\n\
             class U {\n\
             \x20 static Base1 Get() => null;\n\
             \x20 void Interface() { IR r = new Impl(); r.Run(); }\n\
             \x20 void Base() { Base1 r = new Impl(); r.Run(); r.Bs(); }\n\
             \x20 void External() { IDisposable r = new Impl(); r.Dispose(); }\n\
             \x20 void Using() { using IDisposable r = new Impl(); r.Dispose(); }\n\
             \x20 void Block() { using (IDisposable r = new Impl()) { r.Dispose(); } }\n\
             \x20 void Implied() { Impl r = new(); r.Run(); }\n\
             \x20 void Qualified() { Ext.IThing r = new Impl(); r.Run(); }\n\
             \x20 void Dynamic() { dynamic r = new Impl(); r.Run(); }\n\
             \x20 void Later() { Base1 r = null; if (r == null) { r = new Impl(); } r.Run(); }\n\
             \x20 void Replaced() { Base1 r = new Impl(); r = Get(); r.Run(); }\n\
             \x20 void Passed() { Base1 r = new Impl(); Fill(out r); r.Run(); }\n\
             \x20 void Scoped() { { var r = new Impl(); } { Base1 r = Get(); r.Run(); } }\n\
             \x20 void Items() { var rs = new List<Impl>(); foreach (var r in rs) { r.Run(); } }\n\
             }\n",
        )],
        &[
            ("U.Interface", "Impl.Run"),
            ("U.Base", "Impl.Run"),
            ("U.Base", "Base1.Bs"),
            ("U.External", "Impl.Dispose"),
            ("U.Using", "Impl.Dispose"),
            ("U.Block", "Impl.Dispose"),
            ("U.Implied", "Impl.Run"),
            ("U.Qualified", "Impl.Run"),
            ("U.Dynamic", "Impl.Run"),
            ("U.Later", "Impl.Run"),
            ("U.Replaced", "Base1.Run"),
            ("U.Replaced", "U.Get"),
            ("U.Passed", "Base1.Run"),
            ("U.Scoped", "Base1.Run"),
            ("U.Scoped", "U.Get"),
            ("U.Items", "Impl.Run"),
        ],
    );
}

#[test]
fn a_csharp_local_meets_a_type_of_another_language() {
    check(
        &[
            (
                "a.fs",
                "module Shop\ntype Order() =\n    member this.Settle() = ()\n",
            ),
            (
                "U.cs",
                "class U { void One(object o) { Order p = (Order)o; p.Settle(); } }\n",
            ),
        ],
        &[("U.One", "Order.Settle")],
    );
}

#[test]
fn a_csharp_local_matches_the_type_of_its_arity() {
    check(
        &[
            (
                "P.cs",
                "partial class Policy { public void Plain() {} public void Go() {} }\n",
            ),
            (
                "Q.cs",
                "partial class Policy<T> { public void Typed() {} public void Go() {} }\n",
            ),
            ("R.cs", "class Other { public void Go() {} }\n"),
            ("S.cs", "class Kept : Policy { }\nclass Kept<T> : Policy<T> { }\n"),
            (
                "I.cs",
                "interface IRun { void Fire(); }\ninterface IRun<T> { void Fire(); }\n\
                 class RunA : IRun { public void Fire() {} }\n\
                 class RunB<T> : IRun<T> { public void Fire() {} }\n\
                 class V { void Plain(object o) { IRun r = (IRun)o; r.Fire(); }\n\
                 \x20 void Generic(object o) { IRun<int> r = (IRun<int>)o; r.Fire(); } }\n",
            ),
            (
                "U.cs",
                "class U {\n\
                 \x20 void One(object o) { Policy p = (Policy)o; p.Plain(); p.Typed(); }\n\
                 \x20 void Two(object o) { Policy<int> p = (Policy<int>)o; p.Typed(); p.Plain(); }\n\
                 \x20 void Made() { var p = new Policy<int>(); p.Typed(); p.Plain(); }\n\
                 \x20 void Under(object o) { Kept p = (Kept)o; p.Plain(); p.Typed(); }\n\
                 \x20 void Outside(object o) { Other<int> p = (Other<int>)o; p.Go(); }\n\
                 }\n",
            ),
        ],
        &[
            ("U.One", "Policy.Plain"),
            ("U.Two", "Policy.Typed"),
            ("U.Made", "Policy.Typed"),
            ("U.Under", "Policy.Plain"),
            ("V.Plain", "IRun.Fire"),
            ("V.Generic", "IRun.Fire"),
        ],
    );
}

#[test]
fn a_shadowed_builtin_is_not_the_builtin() {
    let python = |body: &str, expected: &[(&str, &str)]| {
        let source = format!(
            "class Base:\n    def save(self):\n        pass\n\
             class Child(Base):\n    def save(self):\n        pass\n{body}"
        );
        check(&[("a.py", &source)], expected);
    };
    python(
        "    def run(self, super):\n        super().save()\n\
         \x20   def local(self):\n        super = self.make\n        super().save()\n\
         \x20   def real(self):\n        super().save()\n",
        &[("Child.real", "Base.save")],
    );
    python(
        "def isinstance(a, b):\n    return True\n\
         def use(x):\n    if isinstance(x, Child):\n        f'{x.save()}'\n",
        &[("use", "isinstance")],
    );
    python(
        "def cast(a, b):\n    return b\n\
         def use(x):\n    f'{cast(Child, x).save()}'\n",
        &[("use", "cast")],
    );
    python(
        "from typing import cast\n\
         def use(x):\n    f'{cast(Child, x).save()}'\n",
        &[("use", "Child.save")],
    );
}

#[test]
fn a_private_name_belongs_to_the_class_around_it() {
    check(
        &[(
            "a.ts",
            "class Base {\n  #m() {}\n  static #s() {}\n\
             \x20 go() { const xs = [new Sub()]; xs[0].#m(); }\n\
             \x20 fn() { const xs = [new Sub()]; return function () { xs[0].#m(); }; }\n\
             \x20 st() { Base.#s(); }\n\
             \x20 other() { const xs = [new Apart()]; xs[0].#m(); }\n}\n\
             class Sub extends Base {\n  #m() {}\n  own() { this.#m(); }\n}\n\
             class Apart { #m() {} }\n",
        )],
        &[
            ("Base.go", "Base.#m"),
            ("Base.fn", "Base.#m"),
            ("Base.st", "Base.#s"),
            ("Sub.own", "Sub.#m"),
        ],
    );
}

#[test]
fn a_loop_that_may_not_run_leaves_the_value_before_it() {
    check(
        &[(
            "a.py",
            "class A:\n    def m(self):\n        pass\n\
             def after(xs: list[A], x):\n    for x in xs:\n        pass\n    f'{x.m()}'\n\
             def inside(xs: list[A], x):\n    for x in xs:\n        f'{x.m()}'\n\
             def orelse(xs: list[A], x):\n    for x in xs:\n        pass\n    else:\n        f'{x.m()}'\n\
             def either(c, x):\n    c and (x := A())\n    f'{x.m()}'\n\
             def ternary(c, x):\n    (x := A()) if c else 0\n    f'{x.m()}'\n\
             def last(xs: list[A]):\n    for x in xs:\n        pass\n    f'{x.m()}'\n",
        )],
        &[("inside", "A.m"), ("last", "A.m")],
    );
    check(
        &[(
            "a.ts",
            "class A { m() {} }\n\
             export function after(xs: A[], x: any) { for (x of xs) {} [x][0].m(); }\n\
             export function hoisted(xs: A[], y: any) { var x = y; for (var x of xs) {} [x][0].m(); }\n\
             export function either(c: any, x: any) { c && (x = new A()); [x][0].m(); }\n\
             export function inside(xs: A[]) { let x; for (x of xs) { [x][0].m(); } }\n",
        )],
        &[("inside", "A.m")],
    );
}

#[test]
fn a_method_replaced_from_outside_is_unknown() {
    check(
        &[(
            "a.ts",
            "class A { m() {} n() {} }\nclass B { m() {} }\n\
             export function use(f: any) { const xs = [new A()]; xs[0].m = f; xs[0].m(); xs[0].n(); }\n\
             export function other() { const ys = [new B()]; ys[0].m(); }\n",
        )],
        &[("use", "A.n"), ("other", "B.m")],
    );
    check(
        &[
            ("a.ts", "export class A { m() {} n() {} }\n"),
            (
                "b.ts",
                "import { A } from './a';\n\
                 export function use(f: any) { const xs = [new A()]; xs[0].m = f; xs[0].m(); xs[0].n(); }\n",
            ),
            (
                "c.py",
                "class A:\n    def m(self):\n        pass\n    def n(self):\n        pass\n",
            ),
            (
                "d.py",
                "from c import A\n\
                 def go(f):\n    xs = [A()]\n    xs[0].m = f\n    xs[0].m()\n    xs[0].n()\n",
            ),
        ],
        &[("use", "A.n"), ("go", "A.n")],
    );
}

#[test]
fn adding_an_element_of_the_same_class_keeps_the_type() {
    check(
        &[(
            "a.ts",
            "class A { m() {} }\nclass Sub extends A {}\nclass B { m() {} }\n\
             export function same() { const xs = [new A()]; xs.push(new A(), new Sub()); xs[0].m(); }\n\
             export function other() { const xs = [new A()]; xs.push(new B()); xs[0].m(); }\n\
             export function unknown(b: any) { const xs = [new A()]; xs.push(b); xs[0].m(); }\n\
             export function spread(b: any) { const xs = [new A()]; xs.push(...b); xs[0].m(); }\n\
             export function own() { const xs = [new A()]; xs.push(xs[0]); xs[0].m(); }\n\
             export function put() { const xs = [new A()]; xs[1] = new A(); xs[0].m(); }\n",
        )],
        &[("same", "A.m"), ("put", "A.m")],
    );
    check(
        &[(
            "a.py",
            "class A:\n    def m(self):\n        pass\nclass Sub(A):\n    pass\n\
             class B:\n    def m(self):\n        pass\n\
             class Box:\n    def __init__(self):\n        self.xs = [A()]\n\
             \x20   def add(self):\n        self.xs.append(Sub())\n\
             \x20   def run(self):\n        for x in self.xs:\n            f'{x.m()}'\n\
             def put():\n    d = {'a': A()}\n    d['b'] = A()\n    f\"{d['a'].m()}\"\n\
             def other():\n    d = {'a': A()}\n    d['b'] = B()\n    f\"{d['a'].m()}\"\n\
             def more(ys):\n    xs = [A()]\n    xs.extend(ys)\n    f'{xs[0].m()}'\n",
        )],
        &[("Box.run", "A.m"), ("put", "A.m")],
    );
}

#[test]
fn a_value_of_a_class_or_its_subclass_has_only_the_methods_both_share() {
    check(
        &[(
            "a.ts",
            "class Base { m() {} k() {} }\nclass Sub extends Base { m() {} }\n\
             declare const q: boolean;\n\
             export function first() { const xs = [new Base()]; xs.unshift(new Sub()); return `${xs[0].m()} ${xs[0].k()}`; }\n\
             export function put() { const xs = [new Base()]; xs[1] = new Sub(); xs[0].m(); xs[0].k(); }\n\
             export function alias() { const xs = [new Base()]; const ys = xs; ys.push(new Sub()); xs[0].m(); xs[0].k(); }\n\
             export function literal() { const xs = [new Base(), new Sub()]; xs[0].m(); xs[0].k(); }\n\
             export function choice() { const x = q ? new Base() : new Sub(); x.m(); x.k(); }\n\
             export function loop() { for (const x of [new Base(), new Sub()]) { x.m(); x.k(); } }\n\
             class Field { x = new Base(); set() { this.x = new Sub(); } run() { this.x.m(); this.x.k(); } }\n\
             class Held { xs = [new Base()]; add() { this.xs.push(new Sub()); } run() { this.xs[0].m(); this.xs[0].k(); } }\n",
        )],
        &[
            ("first", "Base.k"),
            ("put", "Base.k"),
            ("alias", "Base.k"),
            ("literal", "Base.k"),
            ("choice", "Base.k"),
            ("loop", "Base.k"),
            ("Field.run", "Base.k"),
            ("Held.run", "Base.k"),
        ],
    );
    check(
        &[(
            "a.py",
            "class Base:\n    def m(self):\n        pass\n    def k(self):\n        pass\n\
             class Sub(Base):\n    def m(self):\n        pass\n\
             def append():\n    xs = [Base()]\n    xs.append(Sub())\n    xs[0].m()\n    xs[0].k()\n\
             def insert():\n    xs = [Base()]\n    xs.insert(0, Sub())\n    xs[0].m()\n    xs[0].k()\n\
             def put():\n    xs = {1: Base()}\n    xs[2] = Sub()\n    xs[1].m()\n    xs[1].k()\n\
             def local(q):\n    x = Base()\n    if q:\n        x = Sub()\n    x.m()\n    x.k()\n\
             def choice(q):\n    x = Base() if q else Sub()\n    x.m()\n    x.k()\n\
             def loop():\n    for x in [Base(), Sub()]:\n        x.m()\n        x.k()\n\
             def empty():\n    xs = []\n    xs.append(Base())\n    xs[0].k()\n",
        )],
        &[
            ("append", "Base.k"),
            ("insert", "Base.k"),
            ("put", "Base.k"),
            ("local", "Base.k"),
            ("choice", "Base.k"),
            ("loop", "Base.k"),
        ],
    );
    // A write on either class replaces the method both share.
    check(
        &[(
            "a.py",
            "class Base:\n    def k(self):\n        pass\nclass Sub(Base):\n    pass\n\
             def replaced(f):\n    s = Sub()\n    s.k = f\n    xs = [Base(), s]\n    xs[0].k()\n",
        )],
        &[],
    );
}

#[test]
fn a_method_that_returns_its_receiver_returns_the_callers_class() {
    check(
        &[(
            "a.py",
            "class Base:\n    def m(self):\n        pass\n\
             \x20   def fresh(self):\n        made = Base()\n        return made\n\
             \x20   def alias(self):\n        me = self\n        return me\n\
             \x20   def either(self, q):\n        return self if q else Base()\n\
             \x20   def held(self):\n        return [self]\n\
             \x20   def same(self):\n        return type(self)()\n\
             \x20   def kind(self):\n        return self.__class__()\n\
             \x20   def again(self):\n        return self.alias()\n\
             \x20   @classmethod\n    def make(cls):\n        return cls()\n\
             \x20   @classmethod\n    def fixed(cls):\n        return Base()\n\
             class Sub(Base):\n    def m(self):\n        pass\n\
             def fresh():\n    f'{Sub().fresh().m()}'\n\
             def alias():\n    f'{Sub().alias().m()}'\n\
             def either():\n    f'{Sub().either(1).m()}'\n\
             def held():\n    f'{Sub().held()[0].m()}'\n\
             def same():\n    f'{Sub().same().m()}'\n\
             def kind():\n    f'{Sub().kind().m()}'\n\
             def again():\n    f'{Sub().again().m()}'\n\
             def make():\n    f'{Sub.make().m()}'\n\
             def fixed():\n    f'{Sub.fixed().m()}'\n\
             def on_argument():\n    f'{Base.alias(Sub()).m()}'\n",
        )],
        &[
            ("Base.again", "Base.alias"),
            ("again", "Base.again"),
            ("again", "Sub.m"),
            ("alias", "Base.alias"),
            ("alias", "Sub.m"),
            ("either", "Base.either"),
            ("fixed", "Base.fixed"),
            ("fixed", "Base.m"),
            ("fresh", "Base.fresh"),
            ("fresh", "Base.m"),
            ("held", "Base.held"),
            ("held", "Sub.m"),
            ("kind", "Base.kind"),
            ("kind", "Sub.m"),
            ("make", "Base.make"),
            ("make", "Sub.m"),
            ("on_argument", "Base.alias"),
            ("same", "Base.same"),
            ("same", "Sub.m"),
        ],
    );
    check(
        &[(
            "a.ts",
            "class Base {\n  m() {}\n  me = this;\n\
             \x20 fresh() { const made = new Base(); return made; }\n\
             \x20 alias() { const me = this; return me; }\n\
             \x20 either(q: any) { return q ? this : new Base(); }\n\
             \x20 held() { return [this]; }\n\
             \x20 static make() { return new this(); }\n\
             }\nclass Sub extends Base { m() {} }\n\
             export function fresh() { `${new Sub().fresh().m()}`; }\n\
             export function alias() { `${new Sub().alias().m()}`; }\n\
             export function either() { `${new Sub().either(1).m()}`; }\n\
             export function held() { `${new Sub().held()[0].m()}`; }\n\
             export function make() { `${Sub.make().m()}`; }\n\
             export function field() { `${new Sub().me.m()}`; }\n",
        )],
        &[
            ("alias", "Base.alias"),
            ("alias", "Sub.m"),
            ("either", "Base.either"),
            ("field", "Sub.m"),
            ("fresh", "Base.fresh"),
            ("fresh", "Base.m"),
            ("held", "Base.held"),
            ("held", "Sub.m"),
            ("make", "Base.make"),
            ("make", "Sub.m"),
        ],
    );
}

#[test]
fn a_local_given_what_a_method_returns_is_not_the_object_it_ran_on() {
    check(
        &[(
            "a.cs",
            "class Base { public virtual void M() {} public Base Fresh() { return new Base(); } }\n\
             class Sub : Base { public override void M() {} }\n\
             class U {\n\
             \x20 void Chain() { var x = new Sub() { }.Fresh(); x.M(); }\n\
             \x20 void Plain() { var x = new Sub(); x.M(); }\n}\n",
        )],
        &[("U.Plain", "Sub.M")],
    );
    // A builder method returns the class it is called on.
    check(
        &[
            (
                "Builder.cs",
                "class Steps { public Builder Add(int n) { return null; } }\n\
                 class Builder { public Steps Step; public void Build() {} }\n",
            ),
            (
                "Use.cs",
                "class U {\n\
                 \x20 void Go() { var b = new Builder().Step.Add(1); b.Build(); }\n\
                 \x20 void Text() { var b = new Builder().ToString(); b.Build(); }\n}\n",
            ),
        ],
        &[("U.Go", "Builder.Build")],
    );
    check(
        &[(
            "a.rb",
            "class Base\n  def m; end\n  def fresh\n    Base.new\n  end\nend\n\
             class Sub < Base\n  def m; end\nend\n\
             class U\n  def chain\n    x = Sub.new.fresh\n    x.m\n  end\n\
             \x20 def plain\n    x = Sub.new\n    x.m\n  end\n\
             \x20 def same\n    x = Sub.new.freeze\n    x.m\n  end\nend\n",
        )],
        &[("U.plain", "Sub.m"), ("U.same", "Sub.m")],
    );
}

#[test]
fn a_member_of_a_computed_name_can_replace_an_inherited_one() {
    check(
        &[
            ("keys.ts", "export const tag = Symbol('tag');\n"),
            (
                "a.ts",
                "import { tag } from './keys';\nconst k = 'run';\nconst own = Symbol.for('own');\n\
                 class Base { run() {} static make() {} go() { this.run(); } }\n\
                 class Method extends Base { [k]() {} }\n\
                 class Field extends Base { [k] = () => {}; }\n\
                 class Fixed extends Base { static [k]() {} }\n\
                 class Named extends Base { [tag]() {} [own]() {} [Symbol.iterator]() {} [0]() {} ['x']() {} }\n\
                 class Before { run() {} [k]() {} }\n\
                 class After { [k]() {} run() {} }\n\
                 class Later extends Base {}\n(Later.prototype as any)[k] = () => {};\n\
                 class Patched extends Base {}\nPatched.prototype[k] = () => {};\n\
                 class FieldBase { [k] = () => {}; }\nclass Hidden extends FieldBase { run() {} }\n\
                 export function method() { `${new Method().run()}`; }\n\
                 export function local() { const m = new Method(); m.run(); }\n\
                 export function typed(m: Field) { m.run(); }\n\
                 export function field() { `${new Field().run()}`; }\n\
                 export function fixed() { `${new Fixed().run()}`; }\n\
                 export function on_class() { `${Fixed.make()}`; }\n\
                 export function named() { `${new Named().run()}`; }\n\
                 export function before() { `${new Before().run()}`; }\n\
                 export function after() { `${new After().run()}`; }\n\
                 export function patched() { `${new Patched().run()}`; }\n\
                 export function later(o: Later) { `${o.run()}`; }\n\
                 export function hidden() { `${new Hidden().run()}`; }\n",
            ),
            (
                "a.py",
                "class Base:\n    def run(self):\n        pass\n\
                 class Named(Base):\n    x = 1\n\
                 class Local(Base):\n    locals()['run'] = None\n\
                 class Listed(Base):\n    for key in keys:\n        vars()[key] = None\n\
                 class Counts(Base):\n    names = {'A': 1, 'B': 2}\n\
                 \x20   for key, value in names.items():\n        vars()[key] = value\n\
                 def counts():\n    f'{Counts().run()}'\n\
                 class Quoted(Base):\n    vars()['stop'] = None\n\
                 def listed():\n    f'{Listed().run()}'\n\
                 def quoted():\n    f'{Quoted().run()}'\n\
                 class Patched(Base):\n    pass\nkey = 'run'\nsetattr(Patched, key, None)\n\
                 class Codes(Base):\n    def stop(self):\n        pass\nfor key in keys:\n    setattr(Codes, key, make(key))\n\
                 def codes():\n    f'{Codes().stop()}{Codes().run()}'\n\
                 class Other(Base):\n    pass\nsetattr(Other, 'stop', None)\n\
                 class Made(Base):\n    @classmethod\n    def make(cls, key):\n        setattr(cls, key, None)\n\
                 def named():\n    f'{Named().run()}'\n\
                 def local():\n    f'{Local().run()}'\n\
                 def patched():\n    f'{Patched().run()}'\n\
                 def other():\n    f'{Other().run()}'\n\
                 def made():\n    f'{Made().run()}'\n",
            ),
        ],
        &[
            ("Base.go", "Base.run"),
            ("after", "After.run"),
            ("codes", "Codes.stop"),
            ("counts", "Base.run"),
            ("fixed", "Base.run"),
            ("named", "Base.run"),
            ("on_class", "Base.make"),
            ("other", "Base.run"),
            ("quoted", "Base.run"),
        ],
    );
}

#[test]
fn a_computed_name_replaces_only_the_method_it_spells() {
    check(
        &[
            (
                "keys.ts",
                "export const stop = 'stop';\nexport const run = 'run';\n",
            ),
            (
                "a.ts",
                "import { stop, run } from './keys';\nconst near = 'stop';\nlet twice = 'stop';\ntwice = 'run';\n\
                 const made = 'st' + 'op';\n\
                 class Base { run() {} }\n\
                 class Near { run() {} [near]() {} }\nclass Far extends Base { [stop]() {} }\n\
                 class Same extends Base { [run]() {} }\nclass Twice extends Base { [twice]() {} }\n\
                 class Made extends Base { [made]() {} }\n\
                 export function near_() { const s = new Near(); s.run(); }\n\
                 export function far() { const s = new Far(); s.run(); `${new Far().run()}`; }\n\
                 export function same() { const s = new Same(); s.run(); `${new Same().run()}`; }\n\
                 export function twice_() { const s = new Twice(); s.run(); }\n\
                 export function in_text() { `${new Twice().run()}`; }\n\
                 export function made_() { const s = new Made(); s.run(); }\n",
            ),
        ],
        &[
            ("far", "Base.run"),
            ("near_", "Near.run"),
        ],
    );
}

#[test]
fn new_gives_the_object_a_constructor_returns() {
    check(
        &[(
            "a.js",
            "class B { run() {} }\n\
             class A { constructor() { return new B(); } run() {} }\n\
             class Sub extends A { constructor() { super(); } run() {} }\n\
             class Plain extends A { run() {} }\n\
             class Maybe { constructor(x) { if (x) return new B(); } run() {} }\n\
             class Unsure { constructor(x) { return x; } run() {} }\n\
             class Own { constructor(x) { if (x) return; this.x = () => { return new B(); }; return this; } run() {} }\n\
             class Kept extends Own { constructor() { super(); } }\n\
             export function other() { `${new A().run()}`; }\n\
             export function sub() { `${new Sub().run()}`; }\n\
             export function plain() { `${new Plain().run()}`; }\n\
             export function maybe() { `${new Maybe().run()}`; }\n\
             export function unsure() { `${new Unsure().run()}`; }\n\
             export function own() { `${new Own().run()}`; }\n\
             export function kept() { `${new Kept().run()}`; }\n",
        )],
        &[
            ("kept", "Own.run"),
            ("other", "B.run"),
            ("own", "Own.run"),
            ("plain", "B.run"),
            ("sub", "B.run"),
        ],
    );
}

#[test]
fn with_and_async_with_enter_by_their_own_method() {
    check(
        &[(
            "a.py",
            "class A:\n    def run(self):\n        pass\n\
             class B:\n    def run(self):\n        pass\n\
             class Both:\n    def __enter__(self):\n        return A()\n    async def __aenter__(self):\n        return B()\n\
             class Sync:\n    def __enter__(self):\n        return A()\n\
             class Late:\n    async def __aenter__(self):\n        return B()\n\
             def plain():\n    with Both() as v:\n        v.run()\n\
             async def later():\n    async with Both() as v:\n        v.run()\n\
             async def nested():\n    async with Both():\n        with Both() as v:\n            v.run()\n\
             async def no_later():\n    async with Sync() as v:\n        v.run()\n\
             def no_plain():\n    with Late() as v:\n        v.run()\n",
        )],
        &[("later", "B.run"), ("nested", "A.run"), ("plain", "A.run")],
    );
}

#[test]
fn super_never_reads_a_field_of_the_instance() {
    check(
        &[
            ("a.js", "function replacement() {}\n\
                 class Root { ping() {} static make() {} }\n\
                 class Parent extends Root { ping = replacement; static make = replacement; }\n\
                 class Child extends Parent { run() { super.ping(); } static go() { super.make(); } }\n"),
        ],
        &[
            ("Child.go", "replacement"),
            ("Child.run", "Root.ping"),
        ],
    );
}

#[test]
fn a_csharp_collection_of_the_repository_can_yield_anything() {
    check(
        &[
            ("a.cs", "public class Item { public void Ping() {} }\n\
                 public class Other { public void Ping() {} }\n\
                 public class List<T> { public IEnumerator<Other> GetEnumerator() { yield return new Other(); } }\n\
                 public class Queue { }\n\
                 public class App {\n\
                 \x20   public void Run(List<Item> items) { foreach (var item in items) { item.Ping(); } }\n\
                 \x20   public void Standard(Queue<Item> items) { foreach (var item in items) { item.Ping(); } }\n\
                 }\n"),
        ],
        &[
            ("App.Standard", "Item.Ping"),
        ],
    );
}

#[test]
fn a_rust_trait_that_gives_its_collection_iter_can_yield_anything() {
    check(
        &[
            ("src/lib.rs", "pub struct Item;\n\
                 impl Item { pub fn ping(&self) {} }\n\
                 pub struct Other;\n\
                 pub trait Iter { fn iter(self) -> std::option::IntoIter<Other>; }\n\
                 impl Iter for Vec<Item> { fn iter(self) -> std::option::IntoIter<Other> { Some(Other).into_iter() } }\n\
                 pub struct Shelf;\n\
                 impl Shelf { pub fn iter_mut(&self) {} }\n\
                 pub fn run(items: Vec<Item>) { for item in items.iter() { item.ping(); } }\n\
                 pub fn plain(items: Vec<Item>) { for item in &items { item.ping(); } }\n\
                 pub fn other(mut items: Vec<Item>) { for item in items.iter_mut() { item.ping(); } }\n"),
        ],
        &[
            ("other", "Item.ping"),
            ("plain", "Item.ping"),
        ],
    );
}

#[test]
fn a_rust_trait_that_gives_every_type_iter_can_yield_anything() {
    for every in [
        "<T> Iter for T",
        "<Coll: Seq> Iter for Coll",
        "<T> Iter for &T",
    ] {
        let code = "pub struct Item;\n\
                 impl Item { pub fn ping(&self) {} }\n\
                 pub struct Other;\n\
                 pub trait Iter { fn iter(self) -> std::option::IntoIter<Other>; }\n\
                 impl<T> Iter for T { fn iter(self) -> std::option::IntoIter<Other> { Some(Other).into_iter() } }\n\
                 pub struct Shelf;\n\
                 impl Shelf { pub fn iter_mut(&self) {} }\n\
                 pub fn run(items: Vec<Item>) { for item in items.iter() { item.ping(); } }\n\
                 pub fn plain(items: Vec<Item>) { for item in &items { item.ping(); } }\n\
                 pub fn other(mut items: Vec<Item>) { for item in items.iter_mut() { item.ping(); } }\n"
            .replace("<T> Iter for T", every);
        check(
            &[("src/lib.rs", &code)],
            &[("other", "Item.ping"), ("plain", "Item.ping")],
        );
    }
    // A type of two letters from another crate is no type parameter.
    check(
        &[(
            "src/lib.rs",
            "use far::Io;\npub struct Item;\nimpl Item { pub fn ping(&self) {} }\n\
             pub trait Iter { fn iter(self); }\nimpl Iter for Io { fn iter(self) {} }\n\
             pub fn run(items: Vec<Item>) { for item in items.iter() { item.ping(); } }\n",
        )],
        &[("run", "Item.ping")],
    );
}

#[test]
fn a_python_object_that_can_be_false_is_kept_by_and() {
    let classes = "class A:\n    def run(self):\n        pass\n\
                   class Off(A):\n    def __bool__(self):\n        return False\n\
                   class Empty(A):\n    def __len__(self):\n        return 0\n    def run(self):\n        pass\n\
                   class B:\n    def run(self):\n        pass\n";
    let uses = "def plain():\n    return (A() and B()).run()\n\
                def off():\n    return (Off() and B()).run()\n\
                def empty():\n    return (Empty() and B()).run()\n\
                def test(n: int):\n    return (n > 1 and B()).run()\n\
                def any(x):\n    return (x and B()).run()\n";
    check(
        &[("a.py", &format!("{classes}{uses}"))],
        &[("plain", "B.run"), ("test", "B.run")],
    );
}

#[test]
fn a_python_copy_gives_what_its_hook_returns() {
    check(
        &[(
            "a.py",
            "import copy\nfrom copy import deepcopy\n\
             class B:\n    def run(self):\n        pass\n\
             class Plain:\n    def run(self):\n        pass\n\
             class A:\n    def run(self):\n        pass\n    def __copy__(self):\n        return B()\n\
             class C:\n    def run(self):\n        pass\n    def __deepcopy__(self, memo):\n        return make(memo)\n\
             def plain():\n    copy.copy(Plain()).run()\n\
             def shallow():\n    copy.copy(A()).run()\n\
             def deep():\n    deepcopy(A()).run()\n\
             def unknown():\n    deepcopy(C()).run()\n\
             from far import Base\nclass D(Base):\n    def run(self):\n        pass\n\
             def outside():\n    f'{copy.copy(D()).run()}'\n",
        )],
        &[
            // The calls of the library itself have no name here.
            ("deep", ""),
            ("deep", "A.run"),
            ("plain", ""),
            ("plain", "Plain.run"),
            ("shallow", ""),
            ("shallow", "B.run"),
            ("unknown", ""),
        ],
    );
}

#[test]
fn a_python_call_gives_what_new_returns_when_that_is_known() {
    check(
        &[(
            "a.py",
            "class Actual:\n\
                 \x20   def ping(self):\n\
                 \x20       pass\n\
                 class Factory:\n\
                 \x20   def __new__(cls):\n\
                 \x20       return Actual()\n\
                 \x20   def ping(self):\n\
                 \x20       pass\n\
                 class Cached:\n\
                 \x20   kept = None\n\
                 \x20   def __new__(cls):\n\
                 \x20       if cls.kept is None:\n\
                 \x20           cls.kept = super().__new__(cls)\n\
                 \x20       return cls.kept\n\
                 \x20   def ping(self):\n\
                 \x20       pass\n\
                 class Sub(Cached):\n\
                 \x20   pass\n\
                 class Chosen:\n\
                 \x20   def __new__(cls, name) -> \"Chosen\":\n\
                 \x20       return LOADED[name]\n\
                 \x20   def ping(self):\n\
                 \x20       pass\n\
                 def factory():\n\
                 \x20   f\"{Factory().ping()}\"\n\
                 def cached():\n\
                 \x20   f\"{Cached().ping()}\"\n\
                 def sub():\n\
                 \x20   f\"{Sub().ping()}\"\n\
                 def chosen():\n\
                 \x20   f\"{Chosen('a').ping()}\"\n",
        )],
        &[
            ("cached", "Cached.ping"),
            ("chosen", "Chosen.ping"),
            ("factory", "Actual.ping"),
            ("sub", "Cached.ping"),
        ],
    );
}

#[test]
fn a_ruby_object_or_its_copy_keeps_its_class() {
    check(
        &[(
            "a.rb",
            "class Item\n\
                 \x20 def ping; end\n\
                 \x20 def other; Other.new; end\n\
                 end\n\
                 class App\n\
                 \x20 def same; item = Item.new.itself; item.ping(); end\n\
                 \x20 def copy; item = Item.new.dup.freeze; item.ping(); end\n\
                 \x20 def made; item = Item.new.itself.other; item.ping(); end\n\
                 end\n",
        )],
        &[("App.copy", "Item.ping"), ("App.same", "Item.ping")],
    );
}

#[test]
fn go_ranges_over_and_indexes_a_pointer_to_an_array() {
    check(
        &[(
            "a.go",
            "package a\n\
                 type Item struct{}\n\
                 func (Item) Ping() {}\n\
                 func Range(items *[2]Item) { for _, item := range items { item.Ping() } }\n\
                 func Index(items *[2]Item) { items[0].Ping() }\n",
        )],
        &[("Index", "Item.Ping"), ("Range", "Item.Ping")],
    );
}

#[test]
fn a_default_is_one_of_the_values_a_call_returns() {
    check(
        &[
            (
                "a.py",
                "class A:\n    def run(self):\n        pass\nclass B:\n    def run(self):\n        pass\n\
                 def least(xs: list[A]):\n    f'{min(xs, default=B()).run()}'\n\
                 def most(xs: list[A]):\n    f'{max(xs, key=len, default=B()).run()}'\n\
                 def same(xs: list[A]):\n    f'{min(xs, default=A()).run()}'\n\
                 def none(xs: list[A]):\n    f'{min(xs, key=len, default=None).run()}'\n\
                 def rest(xs: list[A], *more):\n    f'{min(xs, *more).run()}'\n\
                 def options(xs: list[A], **kw):\n    f'{min(xs, **kw).run()}'\n\
                 def following(xs: list[A], *more):\n    f'{next(iter(xs), *more).run()}'\n\
                 def first(xs: list[A]):\n    f'{next(iter(xs), B()).run()}'\n\
                 def got(d: dict[str, A]):\n    f'{d.get(1, B()).run()}'\n\
                 def popped(d: dict[str, A], *more):\n    f'{d.pop(1, *more).run()}'\n\
                 def put(d: dict[str, A]):\n    f'{d.setdefault(1, B()).run()}'\n\
                 def named(o: A):\n    f'{getattr(o, \"a\", B()).run()}'\n\
                 def total(xs: list[A]):\n    f'{sum(xs, start=B()).run()}'\n",
            ),
            (
                "a.ts",
                "class C { run() {} }\n\
                 export function joined(xs: C[], ...more: any[]) { `${xs.concat(...more)[0].run()}`; }\n\
                 export function of(...more: any[]) { `${Array.of(new C(), ...more)[0].run()}`; }\n\
                 export function set(...e: any[]) { const m = new Map([[1, new C()]]); m.set(...e); `${m.get(1).run()}`; }\n\
                 export function plain(xs: C[]) { `${xs.concat(xs)[0].run()}`; }\n",
            ),
        ],
        &[
            ("none", "A.run"),
            ("plain", "C.run"),
            ("same", "A.run"),
        ],
    );
}

#[test]
fn a_name_sent_to_another_scope_is_read_there() {
    check(
        &[(
            "a.py",
            "class A:\n    def m(self):\n        pass\nclass B:\n    def m(self):\n        pass\n\
             def target():\n    pass\nv = A()\nxs = [A()]\n\
             def one():\n    def target():\n        pass\n\
             \x20   def inner1():\n        global target\n        f'{target()}'\n\
             def two():\n    v = B()\n\
             \x20   def inner2():\n        global v\n        f'{[v.m() for _ in range(2)]}'\n\
             \x20       def deep():\n            f'{v.m()}'\n\
             def three():\n    v = B()\n\
             \x20   def inner3():\n        nonlocal v\n        f'{v.m()}'\n\
             class C:\n    v = B()\n    xs = [B()]\n    got = [v.m() for _ in range(2)]\n\
             \x20   def add(self, o):\n        xs.append(o)\n\
             \x20   def read(self):\n        f'{v.m()}'\n\
             def grown():\n    f'{xs[0].m()}'\n",
        )],
        &[
            ("C", "A.m"),
            ("C.read", "A.m"),
            ("deep", "A.m"),
            ("inner1", "target"),
            ("inner2", "A.m"),
            ("inner3", "B.m"),
        ],
    );
}

// A local that can hold several classes keeps an edge to a method the call can
// run; one that never holds a class there has none to it.
#[test]
fn a_local_calls_only_methods_of_classes_it_can_hold() {
    check(
        &[
            (
                "a.ts",
                "class A { m() {} }\nclass B extends A { m() {} }\ndeclare const q: any;\n\
                 export function branch() { let x = new A(); if (q) { x = new B(); } x.m(); }\n\
                 export function loop() { let x = new A(); for (const _ of q) { x.m(); x = new B(); } }\n\
                 export function step() { for (let x = new A(); q; x = new B()) { x.m(); } }\n\
                 export function halfway() { let x = new A(); try { q(); x = new B(); } finally { x.m(); } }\n\
                 export function optional() { let x = new A(); q?.(x = new B()); x.m(); }\n\
                 export function closure() { let x = new A(); q(() => { x = new B(); }); x.m(); }\n\
                 export function tested(x: A) { if (x instanceof B) { x.m(); } }\n\
                 export function block() { let x = new A(); { x = new B(); } x.m(); }\n\
                 export function hidden(x: A) { { const x = new B(); x.m(); } }\n",
            ),
            (
                "a.py",
                "class C:\n    def m(self):\n        pass\nclass D(C):\n    def m(self):\n        pass\n\
                 def again(q):\n    x = C()\n    while q:\n        x.m()\n        x = D()\n\
                 def each():\n    for x in [C()]:\n        x.m()\n        x = D()\n\
                 def early():\n    x = C()\n    def run():\n        x.m()\n    run()\n    x = D()\n\
                 def either(x: C | D):\n    x.m()\n",
            ),
        ],
        &[
            ("again", "C.m"),
            ("block", "B.m"),
            ("branch", "B.m"),
            ("closure", "B.m"),
            ("each", "C.m"),
            ("early", "run"),
            ("either", "C.m"),
            ("halfway", "B.m"),
            ("hidden", "B.m"),
            ("loop", "B.m"),
            ("optional", "B.m"),
            ("step", "B.m"),
            ("tested", "B.m"),
        ],
    );
}

#[test]
fn a_csharp_local_written_in_a_tuple_has_its_declared_type() {
    check(
        &[(
            "a.cs",
            "class Slow { public virtual void Run() {} }\nclass Fast : Slow { public override void Run() {} }\n\
             class U {\n\
             \x20 static Slow Get() => null;\n  static void Fill(int n, ref Slow s) {}\n\
             \x20 void Tuple() { Slow r = new Fast(); int n; (r, n) = (Get(), 0); r.Run(); }\n\
             \x20 void Nested() { Slow r = new Fast(); int n; (n, (r, _)) = (0, (Get(), 1)); r.Run(); }\n\
             \x20 void Named() { Slow r = new Fast(); Fill(n: 1, s: ref r); r.Run(); }\n\
             \x20 void Alias() { Slow r = new Fast(); ref Slow q = ref r; q = Get(); r.Run(); }\n\
             \x20 void Each() { Slow r = new Fast(); foreach ((r, _) in Pairs()) { r.Run(); } }\n\
             \x20 void Var(bool q) { var r = new Slow(); if (q) { r = new Fast(); } r.Run(); }\n\
             }\n",
        )],
        &[
            ("U.Tuple", "Slow.Run"),
            ("U.Tuple", "U.Get"),
            ("U.Nested", "Slow.Run"),
            ("U.Nested", "U.Get"),
            ("U.Named", "Slow.Run"),
            ("U.Named", "U.Fill"),
            ("U.Alias", "Slow.Run"),
            ("U.Alias", "U.Get"),
            ("U.Each", "Slow.Run"),
            ("U.Var", "Slow.Run"),
        ],
    );
}

#[test]
fn a_file_whose_values_take_too_long_is_reported() {
    let failures = |scope_timeout| {
        let files = [("a.ts", "TypeScript"), ("a.py", "Python")]
            .into_iter()
            .map(|(path, language)| File {
                path: path.into(),
                language: language.into(),
                content: match language {
                    "Python" => "def f(xs):\n    xs.run()\n",
                    _ => "function f(xs) { xs.run(); }\n",
                }
                .repeat(2000)
                .into(),
                ..Default::default()
            })
            .collect();
        let mut inv = Inventory {
            files,
            full: true,
            scope_timeout,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut found: Vec<_> =
            crate::edges::resolve_masked(&inv, &mut |_| {}, &HashMap::new(), &HashSet::new())
                .into_iter()
                .filter(|d| d.code == "E_PARSE_TIMEOUT")
                .map(|d| (d.file_path, d.effect_on_semantic_completeness))
                .collect();
        found.sort_unstable();
        found
    };
    assert!(failures(None).is_empty());
    let found = failures(Some((1, "1µs".into())));
    // Another reader of the TypeScript file reports it first.
    let [(python, effect), (typescript, _)] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!((python.as_str(), typescript.as_str()), ("a.py", "a.ts"));
    assert!(effect.contains("calls through the values of variables and members"));
}

#[test]
fn a_csharp_overload_is_chosen_by_the_number_of_arguments() {
    let calls = |body: &str| {
        let source = format!(
            "class T {{\n\
             \x20 public void M(Dictionary<int, string> a, int b = 1) {{}}\n\
             \x20 public void M() {{}}\n\
             \x20 public void M(string s, int a, (int, int) b) {{}}\n\
             \x20 public void P(int a) {{}}\n\
             \x20 public void P(int a, params int[] more) {{}}\n\
             \x20 public void Q(int a) {{}}\n\
             \x20 public void Q(string a) {{}}\n\
             }}\ninterface I {{\n\
             \x20 void R(int a);\n\
             \x20 void R(int a, int b);\n\
             }}\nclass Im : I {{\n\
             \x20 public void R(int a) {{}}\n\
             \x20 public void R(int a, int b) {{}}\n\
             }}\nclass U {{ void Go(T t, I i) {{ {body} }} }}\n"
        );
        let mut inv = Inventory {
            files: vec![File {
                id: "file:a.cs".into(),
                path: "a.cs".into(),
                language: "C#".into(),
                content: source.into(),
                ..Default::default()
            }],
            full: true,
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut lines = Vec::new();
        crate::edges::resolve(&inv, &mut |r| {
            let to = inv.files[0].symbols.iter().find(|s| s.id == r.to_id);
            if let Some(to) = to.filter(|_| r.kind == "CALLS") {
                lines.push(to.start_line);
            }
        });
        lines.sort_unstable();
        lines
    };
    for (body, expected) in [
        ("t.M();", vec![3]),
        ("t.M( );", vec![3]),
        ("t.M(/* none, here */);", vec![3]),
        ("t.M(/* a */ // b, c\n  /* d */);", vec![3]),
        ("t.M(/* label */ \"value\");", vec![2]),
        ("t.M(// label\n  $\"value\");", vec![2]),
        ("t.M(\"\" /* , */);", vec![2]),
        ("t.M(\"\");", vec![2]),
        ("t.M(\"a, b\");", vec![2]),
        ("t.M(x, 2);", vec![2]),
        ("t.M(\"a, b\", F(1, 2), (1, 2));", vec![4]),
        ("t.M(); t.M(\"\", 1, x);", vec![3, 4]),
        // Not sure how many there are, or which fits: the first.
        ("t.M(new D<int, int>(), 1);", vec![2]),
        ("t.M(1, 2, 3, 4);", vec![2]),
        ("t.P(1);", vec![5]),
        ("t.P(1, 2, 3);", vec![6]),
        ("t.Q(\"\");", vec![7]),
        ("i.R(1);", vec![11, 15]),
        ("i.R(1, 2);", vec![12, 16]),
    ] {
        assert_eq!(calls(body), expected, "{body}");
    }
}

#[test]
fn a_set_gives_its_values_as_keys() {
    check(
        &[(
            "a.ts",
            "class A { run() {} toString() { return ''; } }\n\
             export function keys(xs: Set<A>) { for (const x of xs.keys()) x.run(); }\n\
             export function first(xs: ReadonlySet<A>) { for (const [x] of xs.entries()) x.run(); }\n\
             export function second(xs: Set<A>) { for (const [, x] of xs.entries()) x.run(); }\n\
             export function plain(xs: Set<A>) { for (const x of xs) x.run(); xs.forEach((v, k) => k.run()); }\n\
             export function made() { for (const x of new Set<A>()) x.run(); }\n\
             export function array(xs: A[]) { for (const x of xs.keys()) `${x.toString()}`; }\n",
        )],
        &[
            ("first", "A.run"),
            ("keys", "A.run"),
            ("made", "A.run"),
            ("plain", "A.run"),
            ("second", "A.run"),
        ],
    );
}

#[test]
fn a_python_class_is_what_its_decorator_returns() {
    check(
        &[(
            "a.py",
            "class B:\n    def run(self):\n        pass\n\
             def replace(cls):\n    return B\n\
             def keep(cls):\n    seen.append(cls)\n    return cls\n\
             @replace\nclass A:\n    def run(self):\n        pass\n\
             @keep\nclass C:\n    def run(self):\n        pass\n\
             def swapped():\n    return [A()][0].run()\n\
             def kept():\n    return [C()][0].run()\n",
        )],
        &[
            ("A", "replace"),
            ("C", "keep"),
            ("kept", "C.run"),
            ("swapped", "B.run"),
        ],
    );
}

#[test]
fn a_module_inside_a_package_is_not_the_standard_one_of_its_name() {
    let user = "import abc\nfrom copy import copy\nfrom typing import Generic, TypeVar\n\
                E = TypeVar('E')\nclass Base(Generic[E], abc.ABC):\n    pass\n\
                class A(Base[int]):\n    def run(self):\n        pass\n\
                def use(a: A):\n    x = copy(a)\n    f'{x.run()}'\n";
    for (typing, expected) in [
        ("pkg/typing.py", &[("use", "A.run")][..]),
        ("typing.py", &[][..]),
    ] {
        check(
            &[
                ("pkg/__init__.py", ""),
                (typing, "X = 1\n"),
                ("pkg/a.py", user),
            ],
            expected,
        );
    }
}

#[test]
fn a_python_metaclass_can_make_another_object() {
    let source = "class B:\n    def run(self):\n        pass\n\
                  class M(type):\n    def __call__(cls):\n        return B()\n\
                  class Once(type):\n    kept = {}\n    def __call__(cls, *args):\n\
                  \x20       if cls not in cls.kept:\n\
                  \x20           cls.kept[cls] = super().__call__(*args)\n\
                  \x20       return cls.kept[cls]\n\
                  class A(metaclass=M):\n    def run(self):\n        pass\n\
                  class Sub(A):\n    pass\n\
                  class Single(metaclass=Once):\n    def run(self):\n        pass\n\
                  class Named(kind=M):\n    def run(self):\n        pass\n\
                  def other():\n    [A()][0].run()\n\
                  def inherited():\n    [Sub()][0].run()\n\
                  def single():\n    [Single()][0].run()\n\
                  def named():\n    [Named()][0].run()\n";
    check(
        &[("a.py", source)],
        &[
            ("inherited", "B.run"),
            ("named", "Named.run"),
            ("other", "B.run"),
            ("single", "Single.run"),
        ],
    );
}
