use super::*;

fn parse(path: &str, src: &str) -> Facts {
    let file = File {
        path: path.into(),
        language: "Rust".into(),
        ..Default::default()
    };
    facts(&file, src, None).unwrap()
}

/// A type as the tests spell it: `Dup@3` for the one declared on line 3 of
/// the file, `Dup in src/::m` for one of module `m` of another file, with
/// `only` when only a type at that module will do.
fn spell(src: &str, ty: &TypeRef) -> String {
    match ty {
        TypeRef::Here { name, end } => {
            format!("{name}@{}", src[..*end].matches('\n').count() + 1)
        }
        TypeRef::Elsewhere {
            name,
            module: (krate, path),
            exact,
        } => format!(
            "{name} in {krate}::{}{}",
            path.join("::"),
            if *exact { " only" } else { "" }
        ),
    }
}

fn read_at(path: &str, src: &str) -> Vec<(String, String, String)> {
    parse(path, src)
        .chains
        .into_iter()
        .filter_map(|c| {
            let built = match c.built {
                Built::Literal => "{}".to_owned(),
                Built::Call(f) => format!("::{f}()"),
            };
            assert_eq!(src[c.method.clone()], c.name);
            Some((c.name, spell(src, c.ty.as_ref()?), built))
        })
        .collect()
}

fn read(src: &str) -> Vec<(String, String, String)> {
    read_at("src/lib.rs", src)
}

fn row(method: &str, ty: &str, built: &str) -> (String, String, String) {
    (method.into(), ty.into(), built.into())
}

#[test]
fn self_names_the_impl_type_in_literals_and_associated_calls() {
    let src = "struct Foo<T>(T);
impl<T> Foo<T> { fn f(&self) { Self {}.bar(); Self::new().baz(); let g = || Self::make::<u8>().qux(); } }";
    assert_eq!(
        read(src),
        [
            row("bar", "Foo@1", "{}"),
            row("baz", "Foo@1", "::new()"),
            row("qux", "Foo@1", "::make()"),
        ]
    );
}

#[test]
fn parentheses_references_and_paths_do_not_hide_the_type() {
    let src = "struct Baz;
struct Foo;
mod item { pub struct Item; }
fn f() { (&Baz::new()).bar(); (&mut (Baz {})).baz(); crate::item::Item::make().only_item(); Foo::<u8>::new().g::<i32>(); }";
    assert_eq!(
        read(src),
        [
            row("bar", "Baz@1", "::new()"),
            row("baz", "Baz@1", "{}"),
            row("only_item", "Item@3", "::make()"),
            row("g", "Foo@2", "::new()"),
        ]
    );
}

#[test]
fn unknown_self_variants_modules_and_other_receivers_are_not_chains() {
    let src = "struct Foo; enum Shape { Circle {} }
trait T { fn f() { Self::new().bar(); } }
impl Foo { fn f() { fn inner() { Self::new().bar(); } Self::Circle {}.area(); Shape::Circle {}.area(); } }
impl<T> Trait for &T { fn f() { Self::new().bar(); } }
fn g() { Self {}.bar(); module::make().bar(); x.new().bar(); make().bar(); <T as Tr>::new().bar(); }";
    assert_eq!(read(src), []);
}

#[test]
fn type_parameters_name_no_declared_type() {
    let src = "struct T; struct Output;
impl<T: Default> Trait for T { fn f() { Self::new().bar(); T::make().bar(); } }
fn g<T: Make>() { T::make().bar(); T {}.bar(); }
impl Output { fn h() { T::make().bar(); } }";
    assert_eq!(read(src), [row("bar", "T@1", "::make()")]);
}

#[test]
fn a_qualified_type_resolves_through_its_whole_path() {
    let src = "pub mod a {
 pub struct Dup {}
 pub fn inside_a() { Dup::make().go(); super::b::Dup {}.go(); self::Dup {}.go(); }
}
pub mod b {
 pub struct Dup {}
 use super::a;
 pub fn inside_b() { a::Dup::make().go(); crate::b::Dup::make().go(); }
}
pub fn from_root() { b::Dup::make().go(); a::Dup {}.go(); Dup::make().go(); }";
    assert_eq!(
        read(src),
        [
            row("go", "Dup@2", "::make()"),
            row("go", "Dup@6", "{}"),
            row("go", "Dup@2", "{}"),
            row("go", "Dup@2", "::make()"),
            row("go", "Dup@6", "::make()"),
            row("go", "Dup@6", "::make()"),
            row("go", "Dup@2", "{}"),
            // No `Dup` is visible at the crate root: no type.
        ]
    );
}

#[test]
fn a_block_local_type_shadows_the_outer_one() {
    let src = "struct Gear;
fn outer() { Gear {}.go(); }
fn local() {
 struct Gear;
 Gear {}.go();
 { Gear::new().go(); }
 fn nested() { Gear {}.go(); }
}";
    assert_eq!(
        read(src),
        [
            row("go", "Gear@1", "{}"),
            row("go", "Gear@4", "{}"),
            row("go", "Gear@4", "::new()"),
            row("go", "Gear@4", "{}"),
        ]
    );
}

#[test]
fn use_declarations_bind_names_and_aliases() {
    let src = "mod m {
 pub struct Gear;
 pub mod deep { pub struct Wheel; pub struct Axle; }
}
use m::Gear as Cog;
use m::deep::{self as d, Wheel};
use crate::m::deep::*;
fn f() { Cog::new().go(); Wheel {}.go(); d::Wheel::new().go(); Axle {}.go(); Gear {}.go(); }";
    assert_eq!(
        read(src),
        [
            row("go", "Gear@2", "::new()"),
            row("go", "Wheel@3", "{}"),
            row("go", "Wheel@3", "::new()"),
            row("go", "Axle@3", "{}"),
            // `Gear` is not imported under its own name: no type.
        ]
    );
}

#[test]
fn ambiguous_names_and_aliases_name_nothing() {
    let src = "#[cfg(unix)] struct Twice;
#[cfg(not(unix))] struct Twice;
mod a { pub struct X; }
mod b { pub struct X; }
use a::*;
use b::*;
type Alias = a::X;
fn f() { Twice {}.go(); X {}.go(); Alias::new().go(); }";
    assert_eq!(read(src), []);
}

#[test]
fn paths_leaving_the_file_name_a_module_of_the_crate() {
    let src = "use crate::other::Other;
use super::Sibling;
mod inner;
fn f() {
 Other::make().go();
 Sibling {}.go();
 crate::m::Foo::new().go();
 super::super::Top {}.go();
 inner::Deep {}.go();
 ext::Foo {}.go();
 std::Foo {}.go();
 ::ext::Foo {}.go();
}";
    assert_eq!(
        read_at("crates/k/src/a/b.rs", src),
        [
            row("go", "Other in crates/k/src/::other", "::make()"),
            row("go", "Sibling in crates/k/src/::a", "{}"),
            row("go", "Foo in crates/k/src/::m", "::new()"),
            row("go", "Top in crates/k/src/::", "{}"),
            row("go", "Deep in crates/k/src/::a::b::inner", "{}"),
        ]
    );
    // Another crate's types, its glob imports and the prelude name nothing
    // a namesake of this repository could stand for.
    let src = "use glam::Vec3; mod shapes; mod forms;
fn f() { Vec3::new().len(); Vec::new().push(1); Box::new(1).leak(); }
fn g() -> glam::Vec3 { todo!() }
mod one { use crate::shapes::*; fn f() { Circle {}.area(); } }
mod two { use crate::shapes::*; use glam::*; fn f() { Circle {}.area(); } }
mod three { use crate::shapes::*; use crate::forms::*; fn f() { Circle {}.area(); } }
struct Circle;
fn four() { use crate::shapes::*; Circle {}.area(); }
fn five() { use glam::*; Circle {}.area(); }";
    // A glob in a block shadows the module's own `Circle`; one that cannot
    // be followed leaves it unknown.
    assert_eq!(
        read(src),
        [
            row("area", "Circle in src/::shapes only", "{}"),
            row("area", "Circle in src/::shapes only", "{}"),
        ]
    );
    let found = parse("src/lib.rs", src);
    assert!(found.returns.iter().all(|(_, r)| *r == Returns::Unknown));
    // From the crate root, `crate::` leads back into the file.
    let src = "mod m { pub struct Foo; }
fn f() { crate::m::Foo {}.go(); super::Foo {}.go(); }";
    assert_eq!(read(src), [row("go", "Foo@1", "{}")]);
}

#[test]
fn file_paths_give_the_crate_and_module() {
    let module = |p: &str| file_module(p).map(|(k, m)| format!("{k}::{}", m.join("::")));
    assert_eq!(module("src/lib.rs").as_deref(), Some("src/::"));
    assert_eq!(module("src/a/mod.rs").as_deref(), Some("src/::a"));
    assert_eq!(module("x/src/a/b.rs").as_deref(), Some("x/src/::a::b"));
    assert_eq!(module("src/bin/tool.rs").as_deref(), Some("src/bin/tool::"));
    assert_eq!(module("main.rs").as_deref(), Some("/::"));
    assert_eq!(module("tests/it.rs"), None);
    assert_eq!(module("src/a-b.rs"), None);
}

#[test]
fn evaluating_macro_arguments_are_read_from_their_tokens() {
    let src = "struct Foo; struct Baz; mod m { pub struct Item; }
impl Foo { fn f(&self) {
 println!(\"{}\", Self::new().bar());
 assert_eq!(Foo {}.baz(), (&Baz::new()).qux(), crate::m::Item::make().only());
 std::assert!(!(Foo::new().ok()));
 let v = vec![Baz {}.one()];
 if matches!(Baz::new().kind(), K if Baz::new().guard()) {}
 write!(out, \"{}\", format_args!(\"{}\", Foo {}.inner()));
} }";
    assert_eq!(
        read(src),
        [
            row("bar", "Foo@1", "::new()"),
            row("baz", "Foo@1", "{}"),
            row("qux", "Baz@1", "::new()"),
            row("only", "Item@1", "::make()"),
            row("ok", "Foo@1", "::new()"),
            row("one", "Baz@1", "{}"),
            row("kind", "Baz@1", "::new()"),
            row("inner", "Foo@1", "{}"),
        ]
    );
}

#[test]
fn other_macro_tokens_are_never_read() {
    let src = "struct Foo; struct Holder;
impl Foo { pub fn strself(&self) -> &'static str { stringify!(Self::new().bar()) } }
pub fn stringify_make() -> &'static str { stringify!(Holder::make().hold()) }
pub fn custom_ignored() { macro_rules! drop_all { ($($t:tt)*) => {}; } drop_all!(Holder::make().hold()); }
pub fn macro_rules_def() { macro_rules! m { () => { Holder::make().hold() }; } }
macro_rules! swap { ($a:ident :: $f:ident () . $m:ident ()) => { Baz::$f().$m() }; }
pub fn m_swap() { swap!(Foo::new().bar()); }
pub fn nested() { println!(\"{}\", stringify!(Foo::new().bar())); println!(\"{}\", my::println!(Foo {}.bar())); }
pub fn qualified() { other::println!(\"{}\", Foo {}.bar()); concat!(Foo {}.bar()); }
#[derive(Holder::make().hold())]
struct Attr;";
    assert_eq!(read(src), []);
    let facts = parse("src/lib.rs", src);
    for needle in ["Self::new().bar", "Holder::make().hold", "Baz::$f"] {
        let at = src.find(needle).unwrap();
        assert!(facts.unread_at(at), "{needle}");
    }
    assert!(!facts.unread_at(src.find("struct Attr").unwrap()));
}

#[test]
fn a_macro_shadowing_a_standard_name_is_not_read() {
    let src = "struct Foo;
macro_rules! println { ($($t:tt)*) => {}; }
fn f() { println!(\"{}\", Foo {}.bar()); }";
    assert_eq!(read(src), []);
    let src = "struct Foo;
use my::assert;
use std::panic;
fn f() { assert!(Foo {}.bar()); panic!(\"{}\", Foo {}.baz()); }";
    assert_eq!(read(src), [row("baz", "Foo@1", "{}")]);
}

#[test]
fn macro_tokens_need_a_whole_receiver() {
    let src = "struct Foo; enum Shape { Circle {} }
fn f() { assert!(x.Foo::new().bar(), make(Foo {}).baz(), Shape::Circle {}.area(), x.make().bar(), Self::new().bar()); }";
    assert_eq!(read(src), []);
}

#[test]
fn calls_record_their_innermost_function_item() {
    let src = "struct Foo; fn outer() { fn inner() { Foo::new().bar(); } Foo {}.baz(); }";
    let found = parse("src/lib.rs", src).chains;
    let inner = src.find("fn inner").unwrap();
    let outer = src.find("fn outer").unwrap();
    assert_eq!(found[0].function.as_ref().unwrap().start, inner);
    assert_eq!(found[1].function, Some(outer..src.len()));
    assert_eq!(&src[found[0].call.clone()], "Foo::new().bar");
}

#[test]
fn return_types_come_from_the_declaration() {
    let src = "struct Foo<T>(T); struct Wrapper<T>(T); struct Other;
mod m { pub struct Item; }
use m::Item;
mod b { pub struct Dup; }
impl<T> Foo<T> {
 fn a() -> Self { todo!() }
 fn b() -> &'static crate::m::Item { todo!() }
 fn c() -> Wrapper<Self> { todo!() }
 fn d() -> Self::Output { todo!() }
 fn e() -> T { todo!() }
 fn f<U: Clone>(cb: fn() -> Item) -> U { todo!() }
 fn g() -> impl Iterator<Item = Foo> { todo!() }
 fn h() {}
 fn i(cb: fn() -> Other) -> Item { todo!() }
 fn k() -> T::Output { todo!() }
 async fn l() -> Self { todo!() }
 fn n() -> b::Dup { todo!() }
}
fn j() -> Self { todo!() }";
    let found = parse("src/lib.rs", src);
    let returns = |name: &str| {
        let start = src
            .find(&format!("fn {name}("))
            .or_else(|| src.find(&format!("fn {name}<")))
            .unwrap();
        // `async fn` starts at its modifiers.
        let (range, _) = found.returns.iter().find(|(r, _)| r.contains(&start))?;
        found.returns(range.clone()).map(|r| match r {
            Returns::SelfType => "Self".to_owned(),
            Returns::Named(ty) => spell(src, ty),
            Returns::Unknown => "?".to_owned(),
        })
    };
    assert_eq!(returns("a").as_deref(), Some("Self"));
    assert_eq!(returns("b").as_deref(), Some("Item@2"));
    assert_eq!(returns("c").as_deref(), Some("Wrapper@1"));
    assert_eq!(returns("d").as_deref(), Some("?"));
    assert_eq!(returns("e").as_deref(), Some("?"));
    assert_eq!(returns("f").as_deref(), Some("?"));
    assert_eq!(returns("g").as_deref(), Some("?"));
    assert_eq!(returns("h").as_deref(), Some("?"));
    assert_eq!(returns("i").as_deref(), Some("Item@2"));
    assert_eq!(returns("k").as_deref(), Some("?"));
    assert_eq!(returns("l").as_deref(), Some("?"));
    assert_eq!(returns("n").as_deref(), Some("Dup@4"));
    // `Self` outside an impl names nothing; the walk still records it.
    assert_eq!(returns("j").as_deref(), Some("Self"));
}

#[test]
fn aliases_leading_through_one_another_stay_bounded() {
    // Each alias leads back to the root through twenty of the previous
    // one: without a step budget this takes about 20^7 resolutions.
    let mut src = String::from("struct Foo;\nuse self as a7;\n");
    for n in (0..7).rev() {
        let hops = vec![format!("a{}", n + 1); 20].join("::");
        src.push_str(&format!("use self::{hops} as a{n};\n"));
    }
    src.push_str("fn f() { a0::Foo::new().bar(); Foo {}.baz(); }\n");
    // A glob the budget cannot follow must not let the outer `Foo` through.
    src.push_str("mod inner { pub struct Foo; }\nfn g() { use a0::inner::*; Foo {}.go(); }\n");
    let started = std::time::Instant::now();
    let found = read(&src);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert!(found.contains(&row("baz", "Foo@1", "{}")), "{found:?}");
    assert!(!found.iter().any(|(m, _, _)| m == "go"), "{found:?}");
}
