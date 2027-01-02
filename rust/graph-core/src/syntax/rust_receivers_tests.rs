use super::*;

/// The facts of a file at module path `module` of its crate.
fn parse_in(module: Option<&[&str]>, src: &str) -> Facts {
    let file = File {
        path: "src/lib.rs".into(),
        language: "Rust".into(),
        ..Default::default()
    };
    let module = module.map(|m| m.iter().map(|s| (*s).to_owned()).collect());
    facts(&file, src, None, module, &|head| head == "mine").unwrap()
}

/// The facts of a crate root.
fn parse(src: &str) -> Facts {
    parse_in(Some(&[]), src)
}

/// A type as the tests spell it: `Dup@3` for the one declared on line 3 of
/// the file, `Dup in crate::m` for one of module `m` of another file of the
/// crate, `Vec3 in glam::` for one of another crate, with `only` when only
/// a type at that module will do.
fn spell(src: &str, ty: &TypeRef) -> String {
    match ty {
        TypeRef::Here { name, end } => {
            format!("{name}@{}", src[..*end].matches('\n').count() + 1)
        }
        TypeRef::Elsewhere {
            name,
            module: (root, path),
            exact,
        } => format!(
            "{name} in {}::{}{}",
            match root {
                Root::Own => "crate",
                Root::Crate(name) => name,
            },
            path.join("::"),
            if *exact { " only" } else { "" }
        ),
        TypeRef::Among { name, modules } => format!("{name} among {}", modules.len()),
    }
}

fn read_in(module: Option<&[&str]>, src: &str) -> Vec<(String, String, String)> {
    parse_in(module, src)
        .chains
        .into_iter()
        .filter_map(|c| {
            let built = match c.built {
                Built::Literal => "{}".to_owned(),
                Built::TupleField(index) => format!(".{index}"),
                Built::Call(f) => format!("::{f}()"),
                Built::Tried(f) => format!("::{f}()?"),
            };
            assert_eq!(src[c.method.clone()], c.name);
            Some((c.name, spell(src, c.ty.known()?), built))
        })
        .collect()
}

fn read(src: &str) -> Vec<(String, String, String)> {
    read_in(Some(&[]), src)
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
        read_in(Some(&["a", "b"]), src),
        [
            row("go", "Other in crate::other", "::make()"),
            row("go", "Sibling in crate::a", "{}"),
            row("go", "Foo in crate::m", "::new()"),
            row("go", "Top in crate::", "{}"),
            row("go", "Deep in crate::a::b::inner", "{}"),
            row("go", "Foo in ext::", "{}"),
            row("go", "Foo in std::", "{}"),
            row("go", "Foo in ext::", "{}"),
        ]
    );
    // Without the file's module path, `crate::`, `super::` and `mod m;`
    // name nothing; another crate still does.
    assert_eq!(
        read_in(None, src),
        [
            row("go", "Foo in ext::", "{}"),
            row("go", "Foo in std::", "{}"),
            row("go", "Foo in ext::", "{}")
        ]
    );
    // Another crate's types and its glob imports name that crate, which
    // the caller resolves; the prelude names nothing.
    let src = "use glam::Vec3; mod shapes; mod forms;
fn f() { Vec3::new().len(); Vec::new().push(1); Box::new(1).leak(); }
fn g() -> glam::Vec3 { todo!() }
mod one { use crate::shapes::*; fn f() { Circle {}.area(); } }
mod two { use crate::shapes::*; use glam::*; fn f() { Circle {}.area(); } }
mod three { use crate::shapes::*; use crate::forms::*; fn f() { Circle {}.area(); } }
struct Circle;
fn four() { use crate::shapes::*; Circle {}.area(); }
fn five() { use glam::*; Circle {}.area(); }
mod six { use super::*; use outside::prelude::*; fn f() { Circle {}.six(); } }
mod seven { use super::*; use crate::inner::*; fn f() { Circle {}.seven(); } }
mod inner { pub struct Circle; }
mod eight { use super::*; use mine::*; fn f() { Circle {}.eight(); } }
mod nine { use mine::*; use glam::*; fn f() { Circle {}.nine(); } }";
    // A glob in a block shadows the module's own `Circle`; one that cannot
    // be followed leaves it unknown. Beside globs into other crates, the
    // one glob of this repository that supplies the name does: code that
    // compiles cannot take it from both. Of two of this repository's globs
    // the caller finds the one that supplies it, unless this file declares
    // the name, as in `seven` and `eight`, where it stays unknown.
    assert_eq!(
        read(src),
        [
            row("len", "Vec3 in glam::", "::new()"),
            row("area", "Circle in crate::shapes only", "{}"),
            row("area", "Circle in crate::shapes only", "{}"),
            row("area", "Circle among 2", "{}"),
            row("area", "Circle in crate::shapes only", "{}"),
            row("area", "Circle in glam:: only", "{}"),
            row("six", "Circle@7", "{}"),
            row("nine", "Circle in mine:: only", "{}"),
        ]
    );
    let found = parse(src);
    let named: Vec<_> = found
        .returns
        .iter()
        .filter_map(|(_, r)| match r {
            Returns::Named(ty) => Some(spell(src, ty)),
            _ => None,
        })
        .collect();
    assert_eq!(named, ["Vec3 in glam::"]);
    // From the crate root, `crate::` leads back into the file.
    let src = "mod m { pub struct Foo; }
fn f() { crate::m::Foo {}.go(); super::Foo {}.go(); }";
    assert_eq!(read(src), [row("go", "Foo@1", "{}")]);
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
            row("guard", "Baz@1", "::new()"),
            row("inner", "Foo@1", "{}"),
        ]
    );
}

#[test]
fn matches_reads_its_scrutinee_and_its_guard_not_its_pattern() {
    // The pattern `Foo {}` is no value; the guard runs, also in a nested
    // `matches!`, and each group is read on its own.
    let src = "struct Foo; struct Baz;
fn f(value: u8) {
 matches!(value, _ if Foo {}.bar());
 matches!(Baz {}.kind(), Foo {} | Foo {} if Foo::new().ok());
 assert!(matches!(value, _ if Baz {}.nested()));
 matches!(value, Foo {});
}";
    assert_eq!(
        read(src),
        [
            row("bar", "Foo@1", "{}"),
            row("kind", "Baz@1", "{}"),
            row("ok", "Foo@1", "::new()"),
            row("nested", "Baz@1", "{}"),
        ]
    );
}

#[test]
fn macros_are_standard_or_left_to_the_text_passes() {
    // `mine` is a crate of this repository, `other` is not.
    let src = "struct Foo;
macro_rules! here { ($($t:tt)*) => {}; }
mod m { pub struct Bar; }
use crate::m::local;
use other::remote;
use mine::shared;
fn f() {
 here!(Foo {}.defined());
 stringify!(Foo {}.text());
 bare!(Foo {}.bare());
 crate::m::by_path!(Foo {}.by_path());
 mine::krate!(Foo {}.krate());
 local!(Foo {}.local());
 shared!(Foo {}.shared());
 other::logged!(Foo {}.logged());
 remote!(Foo {}.remote());
 std::thread_local!(Foo {}.standard());
 println!(\"{}\", other::inner!(Foo {}.inner()), bare!(Foo {}.nested()));
}";
    assert_eq!(read(src), []);
    let facts = parse(src);
    // Unread or left to the text passes, and the bare standard names whose
    // arguments hold the offset, which a macro of the repository may shadow.
    let class = |needle: &str| {
        let at = src.find(needle).unwrap();
        let mut class = if facts.unread_at(at) {
            "unread"
        } else {
            "foreign"
        }
        .to_owned();
        for (range, name) in &facts.shadowable {
            if range.contains(&at) {
                class.push_str(&format!(" in {name}"));
            }
        }
        class
    };
    // A macro of this repository, whether this file, another file of its
    // crate or another package defines it, is not read: what it does with
    // its tokens is not in the tree.
    for (needle, want) in [
        ("Foo {}.defined", "foreign"),
        ("Foo {}.text", "unread in stringify"),
        ("Foo {}.bare", "foreign"),
        ("Foo {}.by_path", "foreign"),
        ("Foo {}.krate", "foreign"),
        ("Foo {}.local", "foreign"),
        ("Foo {}.shared", "foreign"),
        ("Foo {}.logged", "foreign"),
        ("Foo {}.remote", "foreign"),
        ("Foo {}.standard", "foreign"),
        ("Foo {}.inner", "foreign in println"),
        ("Foo {}.nested", "foreign in println"),
    ] {
        assert_eq!(class(needle), want, "{needle}");
    }
    assert_eq!(facts.macros, ["here"]);
    // Only a repository macro of a standard name undoes what the tree read
    // in a bare invocation's arguments.
    let text = src.find("Foo {}.text").unwrap();
    let names = |names: &[&str]| -> std::collections::HashSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    };
    // The answer is kept for the run, so each set of names gets its own
    // parse.
    assert!(!facts.shadowed_at(text, &names(&["here", "bare"])));
    assert!(parse(src).shadowed_at(text, &names(&["stringify"])));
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
    let facts = parse(src);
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
    let found = parse(src).chains;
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
 fn t() -> Result<Self, ()> { todo!() }
 fn u() -> std::io::Result<&'static Item> { todo!() }
 fn v() -> Option<T> { todo!() }
 fn w() -> std::sync::Arc<Self> { todo!() }
 fn x() -> Box<Self> { todo!() }
 fn y() -> Rc<&mut Self> { todo!() }
 fn z() -> Pin<Box<m::Item>> { todo!() }
 fn aa() -> Box<dyn Iterator<Item = Foo>> { todo!() }
 fn ab() -> Result<Arc<Self>, ()> { todo!() }
 fn ac() -> () { todo!() }
 fn ad() -> usize { todo!() }
 fn ae() -> (Self, Self) { todo!() }
 fn af() -> Vec<Self> { todo!() }
 fn ag() -> Result<(), ()> { todo!() }
 fn ah() -> Alias { todo!() }
}
type Alias = Other;
trait Make { type Output; type Held; fn produce() -> Self::Output; }
impl Make for Other { type Output = Box<m::Item>; type Held = Self; fn make() -> Self::Output { todo!() } fn again() -> Self::Held { todo!() } }
impl Other { fn held() -> Self::Held { todo!() } fn missing() -> Self::Gone { todo!() } }
fn j() -> Self { todo!() }";
    let found = parse(src);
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
            Returns::Tried(held) => match held.as_ref() {
                Returns::SelfType => "Self?".to_owned(),
                Returns::Named(ty) => format!("{}?", spell(src, ty)),
                _ => "??".to_owned(),
            },
            Returns::Outside => "-".to_owned(),
            Returns::Unknown => "?".to_owned(),
        })
    };
    assert_eq!(returns("a").as_deref(), Some("Self"));
    assert_eq!(returns("b").as_deref(), Some("Item@2"));
    assert_eq!(returns("c").as_deref(), Some("Wrapper@1"));
    // `Self::Output` the enclosing `impl` does not declare.
    assert_eq!(returns("d").as_deref(), Some("?"));
    // A type parameter is never a type of this repository.
    assert_eq!(returns("e").as_deref(), Some("-"));
    assert_eq!(returns("f").as_deref(), Some("-"));
    assert_eq!(returns("g").as_deref(), Some("?"));
    assert_eq!(returns("h").as_deref(), Some("-"));
    assert_eq!(returns("i").as_deref(), Some("Item@2"));
    assert_eq!(returns("k").as_deref(), Some("-"));
    // An `async fn` returns a future.
    assert_eq!(returns("l").as_deref(), Some("-"));
    assert_eq!(returns("n").as_deref(), Some("Dup@4"));
    // `?` unwraps what a `Result` or `Option` holds.
    assert_eq!(returns("t").as_deref(), Some("Self?"));
    assert_eq!(returns("u").as_deref(), Some("Item@2?"));
    assert_eq!(returns("v").as_deref(), Some("??"));
    // Smart pointers and references are seen through, nested too.
    assert_eq!(returns("w").as_deref(), Some("Self"));
    assert_eq!(returns("x").as_deref(), Some("Self"));
    assert_eq!(returns("y").as_deref(), Some("Self"));
    assert_eq!(returns("z").as_deref(), Some("Item@2"));
    assert_eq!(returns("aa").as_deref(), Some("?"));
    assert_eq!(returns("ab").as_deref(), Some("Self?"));
    // Built-in types are certainly none of this repository's.
    assert_eq!(returns("ac").as_deref(), Some("-"));
    assert_eq!(returns("ad").as_deref(), Some("-"));
    assert_eq!(returns("ae").as_deref(), Some("-"));
    // Another generic type and an alias are not followed.
    assert_eq!(returns("af").as_deref(), Some("?"));
    assert_eq!(returns("ag").as_deref(), Some("??"));
    assert_eq!(returns("ah").as_deref(), Some("?"));
    // `Self::Output` is the type the enclosing `impl` declares for it.
    assert_eq!(returns("make").as_deref(), Some("Item@2"));
    assert_eq!(returns("again").as_deref(), Some("Self"));
    // Another `impl`'s associated type, or one none declares.
    assert_eq!(returns("held").as_deref(), Some("?"));
    assert_eq!(returns("missing").as_deref(), Some("?"));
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

#[test]
fn macros_name_the_standard_one_by_one_rule() {
    // A file-local `println` shadows the bare name only; a path through a
    // standard crate still names the standard macro, and so does one
    // nested in another standard macro's arguments.
    let src = "struct Foo;
macro_rules! println { ($($t:tt)*) => {}; }
fn f() {
 println!(\"{}\", Foo {}.shadowed());
 std::println!(\"{}\", Foo {}.qualified());
 ::core::assert!(Foo {}.absolute());
 assert!(std::format!(\"{}\", Foo {}.nested()).is_empty());
 assert!(other::format!(\"{}\", Foo {}.foreign()).is_empty());
}";
    assert_eq!(
        read(src),
        [
            row("qualified", "Foo@1", "{}"),
            row("absolute", "Foo@1", "{}"),
            row("nested", "Foo@1", "{}"),
        ]
    );
    let facts = parse(src);
    // The file's own `println!` is left to the passes that read text, as
    // is another crate's macro.
    assert!(!facts.unread_at(src.find("Foo {}.shadowed").unwrap()));
    let foreign = src.find("Foo {}.foreign").unwrap();
    assert!(!facts.unread_at(foreign));
    assert!(!facts.unread_at(src.find("Foo {}.qualified").unwrap()));
    // A module or import named like a standard crate takes its paths;
    // `::std::` still names the standard crate.
    let src = "struct Foo;
mod std { }
use other as core;
fn f() {
 std::println!(\"{}\", Foo {}.module());
 core::assert!(Foo {}.import());
 ::std::assert!(Foo {}.absolute());
}";
    assert_eq!(read(src), [row("absolute", "Foo@1", "{}")]);
}

#[test]
fn a_macro_inside_standard_arguments_is_no_receiver() {
    // `stringify!(Foo {})` is a string: neither `.len()` after it nor the
    // tokens inside it are a call on `Foo`.
    let src = "struct Foo;
fn f() {
 println!(\"{}\", stringify!(Foo {}).len());
 assert!(stringify!(Foo {}.inside()).is_empty());
 assert!(!(Foo {}).ok());
}";
    assert_eq!(read(src), [row("ok", "Foo@1", "{}")]);
    let facts = parse(src);
    assert!(facts.unread_at(src.find("Foo {}.inside").unwrap()));
    assert!(facts.unread_at(src.find("Foo {}).len").unwrap()));
}

// A type's or module's `r#name` is `name`; a method or function keeps
// the `r#`, as its declaration's symbol name does.
#[test]
fn a_raw_identifier_is_its_name() {
    let src = "struct r#Foo; mod r#m { pub struct Bar; }
fn f() { r#Foo::new().r#bar(); r#Foo {}.go(); m::Bar {}.go(); r#m::r#Bar {}.go(); }
fn g() { assert!(r#Foo {}.r#tok()); }";
    assert_eq!(
        read(src),
        [
            row("r#bar", "Foo@1", "::new()"),
            row("go", "Foo@1", "{}"),
            row("go", "Bar@1", "{}"),
            row("go", "Bar@1", "{}"),
            row("r#tok", "Foo@1", "{}"),
        ]
    );
}

// Input nested 10,000 deep, past the walk limit, must not exhaust a small
// thread stack (the Windows default is 1 MiB): no walk here recurses over
// the input's depth. Calls nearer the top are still read.
#[test]
fn deep_nesting_fits_a_small_stack() {
    let depth = 10_000;
    let mut src = String::from("struct Foo;\nfn top() { Foo {}.ok(); }\n");
    let open = |s: &str| s.repeat(depth);
    // Token trees in an evaluating macro's arguments.
    src.push_str(&format!(
        "fn a() {{ println!(\"{{}}\", {}0{}); }}\n",
        open("["),
        open("]")
    ));
    // Parentheses around a receiver among those tokens.
    src.push_str(&format!(
        "fn b() {{ assert!({}Foo {{}}{}.go()); }}\n",
        open("("),
        open(")")
    ));
    // Parentheses around a receiver in the tree.
    src.push_str(&format!(
        "fn c() {{ {}Foo {{}}{}.go(); }}\n",
        open("("),
        open(")")
    ));
    // Nested `use` lists, inline modules, blocks and a long path.
    src.push_str(&format!("use {}Foo{};\n", open("a::{"), open("}")));
    src.push_str(&format!("{}{}\n", open("mod m { "), open("}")));
    src.push_str(&format!(
        "fn d() {{ {}Foo {{}}.go();{} }}\n",
        open("{ "),
        open(" }")
    ));
    src.push_str(&format!("fn e() {{ {}Foo {{}}.go(); }}\n", open("self::")));
    src.push_str(&format!("fn g() -> {}Foo {{ todo!() }}\n", open("self::")));
    let found = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || read(&src))
        .unwrap()
        .join()
        .unwrap();
    assert!(found.contains(&row("ok", "Foo@1", "{}")), "{found:?}");
}

#[test]
fn a_call_unwrapped_by_question_mark_is_recorded() {
    let src = "struct Foo;
impl Foo { fn open() -> Result<Self, ()> { todo!() } }
fn f() -> Result<(), ()> { Foo::open()?.bar(); let x = Foo::open()?; (&Foo::open()?).baz(); Foo {}.ok(); Ok(()) }
fn g() { let y = Foo::open().unwrap(); let z = Foo::open().expect(\"z\"); let w = Foo {}; let v = Foo::open(); }";
    assert_eq!(
        read(src),
        [
            row("bar", "Foo@1", "::open()?"),
            row("baz", "Foo@1", "::open()?"),
            row("ok", "Foo@1", "{}"),
            // Calls on the `Result` itself; the resolver gives them no type.
            row("unwrap", "Foo@1", "::open()"),
            row("expect", "Foo@1", "::open()"),
        ]
    );
    // A `let` value is read as a receiver is, `.unwrap()` and `.expect(..)`
    // unwrapping as `?` does.
    let facts = parse(src);
    let bound = |at: &str| {
        let at = src.find(at).unwrap();
        facts.bound(at).map(|b| {
            let built = match &b.built {
                Built::Literal => "{}".to_owned(),
                Built::TupleField(index) => format!(".{index}"),
                Built::Call(f) => format!("::{f}()"),
                Built::Tried(f) => format!("::{f}()?"),
            };
            format!("{} {built}", spell(src, b.ty.known().unwrap()))
        })
    };
    for (at, want) in [
        ("Foo::open()?; (&", "Foo@1 ::open()?"),
        ("Foo::open().unwrap()", "Foo@1 ::open()?"),
        ("Foo::open().expect", "Foo@1 ::open()?"),
        ("Foo {}; let v", "Foo@1 {}"),
        ("Foo::open(); }", "Foo@1 ::open()"),
    ] {
        assert_eq!(bound(at).as_deref(), Some(want), "{at}");
    }
    assert_eq!(bound("Foo::open()?.bar"), None);
}

// Each method call inside a long evaluating macro reads only back to its
// receiver: no copy of the tokens before it.
#[test]
fn many_calls_in_one_macro_stay_linear() {
    let mut src = String::from("struct Foo;\nfn f() { let v = vec![");
    for _ in 0..20_000 {
        src.push_str("x.to_string(), ");
    }
    src.push_str("Foo {}.last()]; }\n");
    let started = std::time::Instant::now();
    let found = read(&src);
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(found, [row("last", "Foo@1", "{}")]);
}

#[test]
fn an_associated_type_is_no_item_of_the_module() {
    // `type Output` in a trait or an `impl` does not make the module's
    // `Output` ambiguous.
    let src = "struct Output; struct Baz;
trait Make { type Output; }
impl Make for Baz { type Output = Baz; }
fn f() { Output {}.go(); }";
    assert_eq!(read(src), [row("go", "Output@1", "{}")]);
}

#[test]
fn a_glob_this_module_cannot_follow_leaves_the_name_unknown() {
    // `super::*` supplies what the parent's own glob brings in, which the
    // test module does not follow: beside another crate's glob, the name
    // is not certainly that crate's.
    let src = "use crate::models::*;
mod tests { use super::*; use outside::prelude::*; fn t() { Widget::new().spin(); } }";
    let found = parse(src).chains;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].ty, Owner::Unknown);
}

#[test]
fn an_extern_crate_alias_names_its_crate() {
    let src = "extern crate mine as m;
fn f() { m::Widget::new().spin(); }";
    assert_eq!(read(src), [row("spin", "Widget in mine::", "::new()")]);
}

#[test]
fn another_crates_generic_type_is_unknown_not_outside() {
    // `Cow<Foo>` dereferences to `Foo`; a generic type of this repository
    // is that type.
    let src = "use std::borrow::Cow; struct Foo; struct Wrapper<T>(T);
impl Foo {
 fn cow() -> Cow<'static, Foo> { todo!() }
 fn guard() -> std::sync::MutexGuard<'static, Foo> { todo!() }
 fn plain() -> other::Handle { todo!() }
 fn wrapped() -> Wrapper<Self> { todo!() }
}";
    let found = parse(src);
    let returns = |name: &str| {
        let start = src.find(&format!("fn {name}(")).unwrap();
        let (range, _) = found
            .returns
            .iter()
            .find(|(r, _)| r.contains(&start))
            .unwrap();
        found.returns(range.clone()).cloned()
    };
    assert_eq!(returns("cow"), Some(Returns::Unknown));
    assert_eq!(returns("guard"), Some(Returns::Unknown));
    assert!(matches!(returns("plain"), Some(Returns::Named(_))));
    assert!(matches!(
        returns("wrapped"),
        Some(Returns::Named(TypeRef::Here { .. }))
    ));
}
