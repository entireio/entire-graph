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
                Some("rs") => "Rust",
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
