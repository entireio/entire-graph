//! Parse real source before resolution so the tests exercise compound IDs,
//! emitted field signatures and C++ declaration/definition mapping.
use super::*;

fn check(language: &str, sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    check_resolution(language, sources, expected, "type_inferred")
}

fn check_resolution(
    language: &str,
    sources: &[(&str, &str)],
    expected: &[(&str, &str)],
    resolution: &str,
) {
    check_profile(language, sources, expected, resolution, true);
}

fn check_profile(
    language: &str,
    sources: &[(&str, &str)],
    expected: &[(&str, &str)],
    resolution: &str,
    full: bool,
) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: text.into(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
        .collect::<HashMap<_, _>>();
    let mut edges = Vec::new();
    // As in the snapshot stream, the first resolution wins for a given
    // pair of IDs. A qualified static call can precede type inference.
    let mut seen = HashSet::new();
    let mut hierarchy = HashSet::new();
    crate::edges::resolve(&inv, &mut |r| {
        if language == "Kotlin"
            && matches!(
                r.kind.as_str(),
                "EXTENDS" | "INHERITS" | "IMPLEMENTS" | "OVERRIDES"
            )
        {
            hierarchy.insert((
                r.kind.clone(),
                symbols[r.from_id.as_str()],
                symbols[r.to_id.as_str()],
            ));
        }
        if r.kind == "CALLS" && seen.insert(crate::edge_key(&r)) {
            edges.push((
                symbols.get(r.from_id.as_str()).copied().unwrap_or(""),
                symbols.get(r.to_id.as_str()).copied().unwrap_or(""),
                r.resolution,
            ));
        }
    });
    if language == "Kotlin" {
        // Resolving super.hit() must preserve the superclass, interface
        // and override relationships from the declaration pass.
        assert_eq!(
            hierarchy,
            HashSet::from([
                ("EXTENDS".into(), "Job", "Parent"),
                ("INHERITS".into(), "Job", "Parent"),
                ("IMPLEMENTS".into(), "Job", "Marker"),
                ("OVERRIDES".into(), "Job.hit", "Parent.hit"),
            ])
        );
    }
    for &(from, target) in expected {
        let actual = edges
            .iter()
            .filter(|(f, to, _)| *f == from && to.rsplit('.').next() == target.rsplit('.').next())
            .map(|(_, to, r)| (*to, r.as_str()))
            .collect::<std::collections::BTreeSet<_>>();
        let wanted = expected
            .iter()
            .filter(|(f, to)| *f == from && to.rsplit('.').next() == target.rsplit('.').next())
            .map(|(_, to)| (*to, resolution))
            .collect();
        assert_eq!(actual, wanted, "{language} {from}: {edges:?}");
    }
    assert!(
        !edges.iter().any(|(f, t, _)| f.ends_with("unknown")
            && (t.ends_with("hit") || t.ends_with("call") || t.ends_with("__init__"))),
        "{edges:?}"
    );
}

#[test]
fn java_fields_and_enum_constants() {
    check(
        "Java",
        &[(
            "Demo.java",
            r#"
class Worker {
 void hit(){}
}
class Wrong { void hit(){} }
enum Mode { READY, SLEEP; void hit(){} }
class Job {
 private final Worker worker = new Worker();
 void inside(){ worker.hit(); }
 void inside2(){ this.worker.hit(); }
 void shadow(Wrong replacement){ Wrong worker = replacement; worker.hit(); }
 void run(Job job){ job.worker.hit(); }
 void unknown(Worker worker, Object x){ x.worker.hit(); Mode.MISSING.hit(); }
 void viaEnum(){ Mode.READY.hit(); }
 Worker build(){ return new Worker(); }
 void viaReturn(){ build().hit(); }
}
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.inside2", "Worker.hit"),
            ("Job.shadow", "Wrong.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.viaEnum", "Mode.hit"),
            ("Job.viaReturn", "Worker.hit"),
        ],
    );
}

// The worker classes have identical qualified names in the symbol stream.
// Check file paths as well, so linking a namesake cannot satisfy the test.
fn check_field_owners<T: AsRef<[u8]>>(
    language: &str,
    sources: &[(&str, T)],
    expected: &[(&str, &str)],
) {
    for reverse in [false, true] {
        let mut inv = Inventory {
            files: sources
                .iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: (*path).into(),
                    language: language.into(),
                    content: text.as_ref().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        if reverse {
            inv.files.reverse();
        }
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (s.id.as_str(), s))
            .collect();
        for full in [false, true] {
            inv.full = full;
            let mut actual = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" && r.to_id.ends_with(".hit") {
                    assert_eq!(r.resolution, "type_inferred");
                    actual.push((
                        symbols[r.from_id.as_str()].name.as_str(),
                        symbols[r.to_id.as_str()].file_path.as_str(),
                    ));
                }
            });
            actual.sort_unstable();
            assert_eq!(
                actual,
                if full { expected } else { &[] },
                "{language} full={full} reverse={reverse}"
            );
        }
    }
}

#[test]
fn java_field_types_follow_their_declaration_not_the_caller() {
    check_field_owners(
        "Java",
        &[
            (
                "a/Worker.java",
                "package a; public class Worker { public void hit() {} }",
            ),
            (
                "b/Worker.java",
                "package b; public class Worker { public void hit() {} }",
            ),
            (
                "x/Worker.java",
                "package x; public class Worker { public void hit() {} }",
            ),
            (
                "a/Box.java",
                r#"package a;
public class Box {
    public a.Worker client;
    public Worker local;
    public x.Worker qualified;
    public missing.Worker missing;
}"#,
            ),
            (
                "a/Imported.java",
                "package a; import x.Worker; public class Imported { public Worker client; }",
            ),
            (
                "b/Use.java",
                r#"package b;
import a.Box;
import a.Imported;
public class Use extends Box {
    void run(Box box) { box.client.hit(); }
    void inherited() { this.client.hit(); }
    void same(Box box) { box.local.hit(); }
    void other(Box box) { box.qualified.hit(); }
    void imported(Imported box) { box.client.hit(); }
    void unknown(Box box) { box.missing.hit(); }
    void caller(Worker worker) { worker.hit(); }
}"#,
            ),
        ],
        &[
            ("caller", "b/Worker.java"),
            ("imported", "x/Worker.java"),
            ("inherited", "a/Worker.java"),
            ("other", "x/Worker.java"),
            ("run", "a/Worker.java"),
            ("same", "a/Worker.java"),
        ],
    );
}

#[test]
fn java_shadows_preserve_receiver_packages() {
    check_field_owners(
        "Java",
        &[
            (
                "a/Worker.java",
                "package a; public class Worker<T> { public void hit() {} }",
            ),
            (
                "b/Worker.java",
                "package b; public class Worker { public void hit() {} }",
            ),
            (
                "b/Use.java",
                r#"package b;
class Use {
    Worker item;
    void lambda() { run((a.Worker item) -> item.hit()); }
    void generic() { run((a . Worker<String> item) -> { item.hit(); }); }
    void caught() { try { run(); } catch (a.Worker item) { item.hit(); } }
    void after() { run((a.Worker item) -> {}); item.hit(); }
    void unknown() { run((missing.Worker item) -> item.hit()); }
    void inferred() { var item = new a . Worker<>(); item.hit(); }
    void local() { a.Worker item = get(); item.hit(); }
    void loop() { for (a.Worker item : items) { item.hit(); } }
}"#,
            ),
        ],
        &[
            ("after", "b/Worker.java"),
            ("caught", "a/Worker.java"),
            ("generic", "a/Worker.java"),
            ("inferred", "a/Worker.java"),
            ("lambda", "a/Worker.java"),
            ("local", "a/Worker.java"),
            ("loop", "a/Worker.java"),
        ],
    );
}

#[test]
fn csharp_field_chains_and_inherited_receivers_use_the_declaring_namespace() {
    check_field_owners(
        "C#",
        &[
            (
                "a/Worker.cs",
                "namespace a { public class Worker { public void hit() {} } }",
            ),
            (
                "b/Worker.cs",
                "namespace b { public class Worker { public void hit() {} } }",
            ),
            (
                "a/Box.cs",
                r#"namespace a {
    public class Box {
        public Worker client;
        public missing.Worker missing;
    }
}"#,
            ),
            (
                "b/Use.cs",
                r#"using a;
namespace b {
    public class Use : Box {
        void run(Box box) { box.client.hit(); }
        void inherited() { client.hit(); }
        void unknown(Box box) { box.missing.hit(); }
    }
}"#,
            ),
        ],
        &[("inherited", "a/Worker.cs"), ("run", "a/Worker.cs")],
    );
}

#[test]
fn rust_fields_and_constructors() {
    check(
        "Rust",
        &[(
            "demo.rs",
            r#"
struct Worker {}
impl Worker {
 fn hit(&self){}
 fn new() -> Self { Self {} }
}
struct Wrong {}
impl Wrong { fn hit(&self){} }
enum Shape { Circle { r: i32 } }
impl Shape { fn hit(&self){} }
struct Circle {}
impl Circle { fn hit(&self){} }
struct Job { worker: Worker }
impl Job {
 fn inside(&self){ self.worker.hit(); }
 fn run(&self, job: &Job){ job.worker.hit(); }
 fn literal(&self){ Worker {}.hit(); }
 fn ctor(&self){ Worker::new().hit(); }
 fn local(&self){ let x = Worker::new(); x.hit(); }
 fn variant_unknown(&self){ let x = Shape::Circle { r: 1 }; x.hit(); }
 fn shadow(&self){ let x = Worker::new(); let x = Wrong {}; x.hit(); }
 fn reverse(&self){ let x = Wrong {}; let x = Worker::new(); x.hit(); }
}
fn unknown(){ missing().hit(); }
struct Outer { job: Leaf }
struct Leaf { worker: Wrong }
fn chain(obj: &Outer, job: &Job){ obj.job.worker.hit(); }
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.literal", "Worker.hit"),
            ("Job.ctor", "Worker.hit"),
            ("Job.local", "Worker.hit"),
            ("Job.shadow", "Wrong.hit"),
            ("Job.reverse", "Worker.hit"),
            // The type of a field of a field, not the parameter's namesake.
            ("chain", "Wrong.hit"),
        ],
    );
}

#[test]
fn rust_qualified_literals_distinguish_modules_from_variants() {
    check(
        "Rust",
        &[
            (
                "models.rs",
                r#"
pub struct Worker {}
impl Worker { pub fn hit(&self){} }
pub enum Shape { Circle { r: i32 } }
impl Shape { pub fn hit(&self){} }
"#,
            ),
            (
                "lib.rs",
                r#"
mod models;
struct Circle {}
impl Circle { fn hit(&self){} }
fn local(){ let w = models::Worker {}; w.hit(); }
fn rooted(){ let mut w = crate::models :: Worker {}; w.hit(); }
fn direct(){ models::Worker {}.hit(); }
fn shadow_unknown(){ let w = models::Worker {}; let w = models::Shape::Circle { r: 1 }; w.hit(); }
fn direct_unknown(){ models::Shape::Circle { r: 1 }.hit(); }
"#,
            ),
        ],
        &[
            ("local", "Worker.hit"),
            ("rooted", "Worker.hit"),
            ("direct", "Worker.hit"),
        ],
    );
}

#[test]
fn rust_values_built_in_the_call_expression() {
    check(
        "Rust",
        &[
            (
                "src/other.rs",
                r#"
pub struct Other {}
impl Other { pub fn only_other(&self){} }
"#,
            ),
            (
                "src/item.rs",
                r#"
use crate::other::Other;
pub struct Item {}
impl Item {
 pub fn make() -> Item { Item {} }
 pub fn other() -> Other { Other {} }
 pub fn hit(&self){}
}
"#,
            ),
            (
                "src/lib.rs",
                r#"
mod item;
mod other;
use crate::item::Item;
struct Foo {}
impl Foo {
 fn new() -> Self { Foo {} }
 fn opaque() -> impl std::fmt::Debug { 0 }
 fn hit(&self){}
 fn self_literal(&self){ Self {}.hit(); }
 fn self_new(&self){ Self::new().hit(); }
 fn self_closure(&self){ let f = || Self::new().hit(); f(); }
 fn return_unknown(&self){ Self::opaque().hit(); }
 fn nested_unknown(&self){ fn inner(){ Baz::new().hit(); } inner(); }
}
struct Baz {}
impl Baz {
 fn new() -> Baz { Baz {} }
 fn hit(&self){}
}
trait Shape {
 fn new() -> Self;
 fn draw(&self){ Self::new().hit(); }
 fn hit(&self){}
}
fn reference(){ (&Baz::new()).hit(); }
fn parenthesized(){ (&mut (Baz {})).hit(); }
fn imported(){ Item::make().hit(); }
fn returned_elsewhere(){ Item::other().only_other(); }
fn function_unknown(){ Item::missing().hit(); }
impl Clone for Foo { fn clone(&self) -> Self { Self::new().hit(); Foo {} } }
trait Make { type Output; fn make() -> Self::Output; }
struct Output {}
impl Output { fn hit(&self){} }
struct T {}
impl T { fn hit(&self){} }
struct Maker {}
impl Make for Maker { type Output = Baz; fn make() -> Self::Output { Baz {} } }
impl Maker {
 fn unit() {}
 fn get<T: Default>() -> T { T::default() }
}
fn associated(){ Maker::make().hit(); }
fn unit_unknown(){ Maker::unit().hit(); }
fn generic_unknown(){ Maker::get::<Baz>().hit(); }
"#,
            ),
        ],
        &[
            ("Foo.self_literal", "Foo.hit"),
            ("Foo.self_new", "Foo.hit"),
            ("Foo.self_closure", "Foo.hit"),
            ("Foo.clone", "Foo.hit"),
            ("Foo.nested_unknown.inner", "Baz.hit"),
            // The trait's own `Self`, whichever type that is.
            ("Shape.draw", "Shape.hit"),
            ("reference", "Baz.hit"),
            ("parenthesized", "Baz.hit"),
            ("imported", "Item.hit"),
            ("returned_elsewhere", "Other.only_other"),
            // `Self::Output` is the `Baz` the impl declares for it.
            ("associated", "Baz.hit"),
        ],
    );
}

/// The Rust CALLS edges from `from` functions, each target spelled by its
/// qualified name, file and line, so that namesakes stay apart. A
/// `Cargo.toml` among the sources is a manifest.
fn rust_calls(sources: &[(&str, &[u8])]) -> Vec<(String, String)> {
    rust_call_records(sources)
        .into_iter()
        .map(|(from, to, _, _)| (from, to))
        .collect()
}

/// The Rust calls of `sources` with each edge's confidence and reason.
fn rust_call_records(sources: &[(&str, &[u8])]) -> Vec<(String, String, f64, String)> {
    let (manifests, sources): (Vec<_>, Vec<_>) = sources
        .iter()
        .partition(|(path, _)| path.ends_with("Cargo.toml"));
    let files = sources
        .iter()
        .map(|&&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "Rust".into(),
            content: text.to_vec(),
            ..Default::default()
        })
        .collect();
    let mut inv = Inventory {
        files,
        full: true,
        ..Default::default()
    };
    for &&(path, text) in &manifests {
        inv.manifests.insert(path.to_owned(), text.to_vec());
    }
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.as_str(), s))
        .collect::<HashMap<_, _>>();
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" && seen.insert(crate::edge_key(&r)) {
            let (Some(from), Some(to)) = (
                symbols.get(r.from_id.as_str()),
                symbols.get(r.to_id.as_str()),
            ) else {
                return;
            };
            edges.push((
                from.qualified_name.clone(),
                format!("{}@{}:{}", to.qualified_name, to.file_path, to.start_line),
                r.confidence,
                r.reason.clone(),
            ));
        }
    });
    edges.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    edges
}

fn calls_from(edges: &[(String, String)], from: &str) -> Vec<String> {
    edges
        .iter()
        .filter(|(f, _)| f == from)
        .map(|(_, to)| to.clone())
        .collect()
}

#[test]
fn rust_qualified_receivers_bind_the_type_their_path_names() {
    let lib = br#"
mod x;
mod y;
pub mod a {
 pub struct Dup {}
 impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
}
pub mod b {
 pub struct Dup {}
 impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
}
pub struct Foo {}
impl Foo {
 pub fn to_b() -> b::Dup { b::Dup {} }
 pub fn to_a() -> crate::a::Dup { a::Dup {} }
}
pub struct Gear {}
impl Gear { pub fn new() -> Gear { Gear {} } pub fn go(&self) {} }
mod m {
 pub struct Gear {}
 impl Gear { pub fn new() -> Gear { Gear {} } pub fn go(&self) {} }
}
use m::Gear as Cog;
pub fn dup_make_b() { b::Dup::make().go(); }
pub fn dup_make_a() { a::Dup::make().go(); }
pub fn dup_literal_b() { b::Dup {}.go(); }
pub fn returned_b() { Foo::to_b().go(); }
pub fn returned_a() { Foo::to_a().go(); }
pub fn outer_gear() { Gear::new().go(); }
pub fn local_gear() {
 struct Gear {}
 impl Gear { fn new() -> Gear { Gear {} } fn go(&self) {} }
 Gear::new().go();
}
pub fn aliased() { Cog::new().go(); }
pub fn cross_y() { crate::y::Dup::make().go(); }
pub fn cross_x() { x::Dup {}.go(); }
pub fn bare_unknown() { Dup::make().go(); }
"#;
    let x = br#"
pub struct Dup {}
impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
"#;
    let y = br#"
pub struct Dup {}
impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
"#;
    let geo = br#"
pub struct Vec3 {}
impl Vec3 { pub fn new() -> Self { Vec3 {} } pub fn len(&self) {} }
pub struct Boxed {}
"#;
    let other_crate = br#"
use glam::Vec3;
pub fn external() { Vec3::new().len(); }
pub fn prelude() { Vec::new().push(1); }
"#;
    let edges = rust_calls(&[
        ("src/lib.rs", lib),
        ("src/x.rs", x),
        ("src/y.rs", y),
        ("src/geo.rs", geo),
        ("src/ext.rs", other_crate),
    ]);
    // `glam::Vec3` is another crate's, not the repository's only `Vec3`.
    assert!(!calls_from(&edges, "external")
        .iter()
        .any(|to| to.contains(".len@")));
    let go = |from: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".go@"))
            .collect::<Vec<_>>()
    };
    assert_eq!(go("dup_make_b"), ["Dup.go@src/lib.rs:10"]);
    assert_eq!(go("dup_make_a"), ["Dup.go@src/lib.rs:6"]);
    assert_eq!(go("dup_literal_b"), ["Dup.go@src/lib.rs:10"]);
    assert_eq!(go("returned_b"), ["Dup.go@src/lib.rs:10"]);
    assert_eq!(go("returned_a"), ["Dup.go@src/lib.rs:6"]);
    assert_eq!(go("outer_gear"), ["Gear.go@src/lib.rs:18"]);
    assert_eq!(go("local_gear"), ["Gear.go@src/lib.rs:32"]);
    assert_eq!(go("aliased"), ["Gear.go@src/lib.rs:21"]);
    assert_eq!(go("cross_y"), ["Dup.go@src/y.rs:3"]);
    assert_eq!(go("cross_x"), ["Dup.go@src/x.rs:3"]);
    // No `Dup` is visible at the crate root and four are declared.
    assert_eq!(go("bare_unknown"), Vec::<String>::new());
}

#[test]
fn rust_let_bound_values_take_the_type_the_chained_call_binds() {
    let lib = br#"
pub mod a {
 pub struct Dup {}
 impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
}
pub mod b {
 pub struct Dup {}
 impl Dup { pub fn make() -> Self { Dup {} } pub fn go(&self) {} }
}
pub struct Conv {}
impl Conv { pub fn to_b() -> b::Dup { b::Dup {} } }
pub struct Gear {}
impl Gear { pub fn new() -> Gear { Gear {} } pub fn go(&self) {} }
mod m {
 pub struct Gear {}
 impl Gear { pub fn new() -> Gear { Gear {} } pub fn go(&self) {} }
}
use b as other;
use m::Gear as Cog;
pub struct Lamp {}
impl Lamp {
 pub fn make() -> Self { Lamp {} }
 pub fn go(&self) {}
 pub fn self_chain(&self) { Self::make().go(); }
 pub fn self_let(&self) { let x = Self::make(); x.go(); }
}
pub fn qualified_chain() { b::Dup::make().go(); }
pub fn qualified_let() { let x = b::Dup::make(); x.go(); }
pub fn returned_chain() { Conv::to_b().go(); }
pub fn returned_let() { let x = Conv::to_b(); x.go(); }
pub fn shadow_chain() {
 struct Gear {}
 impl Gear { fn new() -> Gear { Gear {} } fn go(&self) {} }
 Gear::new().go();
}
pub fn shadow_let() {
 struct Gear {}
 impl Gear { fn new() -> Gear { Gear {} } fn go(&self) {} }
 let x = Gear::new(); x.go();
}
pub fn alias_chain() { other::Dup::make().go(); Cog::new().go(); }
pub fn alias_let() { let x = other::Dup::make(); x.go(); let y = Cog::new(); y.go(); }
"#;
    let edges = rust_calls(&[("src/lib.rs", lib)]);
    let go = |from: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".go@"))
            .collect::<Vec<_>>()
    };
    // Each shape binds one exact target, the same chained and let-bound:
    // the path qualifier, a block-local type, a `use ... as` alias, a
    // declared return type and `Self` all count.
    for (shape, want) in [
        ("Lamp.self_", &["Lamp.go@src/lib.rs:23"][..]),
        ("qualified_", &["Dup.go@src/lib.rs:8"]),
        ("returned_", &["Dup.go@src/lib.rs:8"]),
        ("alias_", &["Dup.go@src/lib.rs:8", "Gear.go@src/lib.rs:16"]),
    ] {
        for form in ["chain", "let"] {
            assert_eq!(go(&format!("{shape}{form}")), want, "{shape}{form}");
        }
    }
    assert_eq!(go("shadow_chain"), ["Gear.go@src/lib.rs:33"]);
    assert_eq!(go("shadow_let"), ["Gear.go@src/lib.rs:38"]);
}

/// The three answers the syntax tree gives for the type of a Rust value,
/// each acted on alike in the chained form (`Foo::f().m()`) and the let
/// form (`let x = Foo::f(); x.m()`): `Known` binds that type, `Outside`
/// gives no edge, `Unknown` resolves the call as before the tree read it.
#[test]
fn rust_three_answers_act_alike_chained_and_let_bound() {
    const MANIFEST: &[u8] = br#"[package]
name = "app"
version = "0.1.0"
edition = "2021"
"#;
    const LIB: &[u8] = br#"pub mod pointers;
pub mod outside;
pub mod unknown;
pub mod macros;
"#;
    const POINTERS: &[u8] = br#"use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

pub struct Foo {}

impl Foo {
    pub fn shared() -> Arc<Self> {
        Arc::new(Foo {})
    }
    pub fn boxed() -> Box<Self> {
        Box::new(Foo {})
    }
    pub fn counted() -> Rc<Self> {
        Rc::new(Foo {})
    }
    pub fn pinned() -> Pin<Box<Self>> {
        Box::pin(Foo {})
    }
    pub fn borrowed() -> &'static Self {
        &Foo {}
    }
    pub fn bar(&self) {}
}

pub trait Make {
    type Output;
    fn make() -> Self::Output;
}

pub struct Maker {}

impl Make for Maker {
    type Output = Foo;
    fn make() -> Self::Output {
        Foo {}
    }
}

pub fn shared_chain() {
    Foo::shared().bar();
}
pub fn shared_let() {
    let x = Foo::shared();
    x.bar();
}
pub fn boxed_chain() {
    Foo::boxed().bar();
}
pub fn boxed_let() {
    let x = Foo::boxed();
    x.bar();
}
pub fn counted_chain() {
    Foo::counted().bar();
}
pub fn counted_let() {
    let x = Foo::counted();
    x.bar();
}
pub fn pinned_chain() {
    Foo::pinned().bar();
}
pub fn pinned_let() {
    let x = Foo::pinned();
    x.bar();
}
pub fn borrowed_chain() {
    Foo::borrowed().bar();
}
pub fn borrowed_let() {
    let x = Foo::borrowed();
    x.bar();
}
pub fn associated_chain() {
    Maker::make().bar();
}
pub fn associated_let() {
    let x = Maker::make();
    x.bar();
}
"#;
    const OUTSIDE: &[u8] = br#"use othercrate::Gear;

pub struct Widget {}

impl Widget {
    pub fn new() -> Self {
        Widget {}
    }
    pub fn spin(&self) {}
}

pub struct Opened {}

impl Opened {
    pub fn open() -> Result<Self, ()> {
        Ok(Opened {})
    }
    pub fn unit() {}
    pub fn count() -> usize {
        0
    }
    pub fn len(&self) -> usize {
        0
    }
}

pub struct T {}

impl T {
    pub fn create() -> T {
        T {}
    }
    pub fn poke(&self) {}
}

pub fn path_chain() {
    othercrate::Widget::new().spin();
}
pub fn path_let() {
    let x = othercrate::Widget::new();
    x.spin();
}
pub fn imported_chain() {
    Gear::new().spin();
}
pub fn imported_let() {
    let x = Gear::new();
    x.spin();
}
pub fn result_chain() {
    Opened::open().len();
}
pub fn result_let() {
    let x = Opened::open();
    x.len();
}
pub fn unit_chain() {
    Opened::unit().len();
}
pub fn unit_let() {
    let x = Opened::unit();
    x.len();
}
pub fn primitive_chain() {
    Opened::count().len();
}
pub fn primitive_let() {
    let x = Opened::count();
    x.len();
}
pub fn param_chain<T: Default>() {
    T::create().poke();
}
pub fn param_let<T: Default>() {
    let x = T::create();
    x.poke();
}
"#;
    const UNKNOWN: &[u8] = br#"pub trait Fooish {
    fn bar2(&self);
}

pub type Same = Foo;

#[derive(Default)]
pub struct Foo {}

impl Foo {
    pub fn hidden() -> impl Fooish {
        Foo {}
    }
    pub fn dynamic() -> Box<dyn Fooish> {
        Box::new(Foo {})
    }
    pub fn aliased() -> Same {
        Foo {}
    }
    pub fn all() -> Vec<Self> {
        Vec::new()
    }
    pub fn bar(&self) {}
    pub fn bar2(&self) {}
}

impl Fooish for Foo {
    fn bar2(&self) {}
}

pub fn hidden_chain() {
    Foo::hidden().bar2();
}
pub fn hidden_let() {
    let x = Foo::hidden();
    x.bar2();
}
pub fn dynamic_chain() {
    Foo::dynamic().bar2();
}
pub fn dynamic_let() {
    let x = Foo::dynamic();
    x.bar2();
}
pub fn aliased_chain() {
    Foo::aliased().bar();
}
pub fn aliased_let() {
    let x = Foo::aliased();
    x.bar();
}
pub fn generic_chain() {
    Foo::all().bar();
}
pub fn generic_let() {
    let x = Foo::all();
    x.bar();
}
pub fn derived_chain() {
    Foo::default().bar();
}
pub fn derived_let() {
    let x = Foo::default();
    x.bar();
}
"#;
    const MACROS: &[u8] = br#"pub struct Holder {}

impl Holder {
    pub fn make() -> Holder {
        Holder {}
    }
    pub fn hold(&self) {}
    pub fn ok(&self) -> bool {
        true
    }
}

macro_rules! drop_all {
    ($($t:tt)*) => {};
}

pub fn guarded(value: u8) -> bool {
    matches!(value, _ if Holder {}.ok())
}
pub fn guarded_new(value: u8) -> bool {
    matches!(value, _ if Holder::make().ok())
}
pub fn logged() {
    othercrate::debug!("{:?}", Holder {}.hold());
}
pub fn bare_unknown() {
    undefined_here!(Holder {}.hold());
}
pub fn repository_macro() {
    drop_all!(Holder {}.hold());
}
pub fn text() -> &'static str {
    stringify!(Holder {}.hold())
}
pub fn debug_asserted() {
    debug_assert!(Holder {}.ok());
}
"#;
    let edges = rust_calls(&[
        ("Cargo.toml", MANIFEST),
        ("src/lib.rs", LIB),
        ("src/pointers.rs", POINTERS),
        ("src/outside.rs", OUTSIDE),
        ("src/unknown.rs", UNKNOWN),
        ("src/macros.rs", MACROS),
    ]);
    let calls = |from: &str, method: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(&format!(".{method}@")))
            .collect::<Vec<_>>()
    };
    enum Answer {
        Known(&'static str),
        Trait(&'static [&'static str]),
        Outside,
        // What each form resolved before the tree read it, chained then
        // let-bound.
        Unknown(&'static [&'static str], &'static [&'static str]),
    }
    use Answer::*;
    const FOO_BAR: &str = "Foo.bar@src/pointers.rs:23";
    const FOOISH: &[&str] = &["Foo.bar2@src/unknown.rs:28", "Fooish.bar2@src/unknown.rs:2"];
    for (row, method, answer) in [
        // A reference and the smart pointers a method call derefs.
        ("shared", "bar", Known(FOO_BAR)),
        ("boxed", "bar", Known(FOO_BAR)),
        ("counted", "bar", Known(FOO_BAR)),
        ("pinned", "bar", Known(FOO_BAR)),
        ("borrowed", "bar", Known(FOO_BAR)),
        // `Self::Output`, which the impl declares as `Foo`.
        ("associated", "bar", Known(FOO_BAR)),
        // A path into a crate no package of this repository is, though a
        // `Widget` of this repository declares `spin`.
        ("path", "spin", Outside),
        // A `Result` not unwrapped, no return type, a primitive.
        ("result", "len", Outside),
        ("unit", "len", Outside),
        ("primitive", "len", Outside),
        // A type parameter, though a struct `T` declares `poke`.
        ("param", "poke", Outside),
        // `impl Trait` and `dyn Trait`: the trait's method and the one that
        // implements it, not the inherent one the type behind it has.
        ("hidden", "bar2", Trait(FOOISH)),
        ("dynamic", "bar2", Trait(FOOISH)),
        // An alias, another generic type and a function the owner does not
        // declare.
        (
            "aliased",
            "bar",
            Unknown(&[], &["Foo.bar@src/unknown.rs:23"]),
        ),
        (
            "generic",
            "bar",
            Unknown(&[], &["Foo.bar@src/unknown.rs:23"]),
        ),
        (
            "derived",
            "bar",
            Unknown(&[], &["Foo.bar@src/unknown.rs:23"]),
        ),
    ] {
        let chain = calls(&format!("{row}_chain"), method);
        let bound = calls(&format!("{row}_let"), method);
        match answer {
            Known(target) => {
                assert_eq!(chain, [target], "{row}_chain");
                assert_eq!(bound, chain, "{row}_let");
            }
            Trait(targets) => {
                assert_eq!(chain, targets, "{row}_chain");
                assert_eq!(bound, chain, "{row}_let");
            }
            Outside => {
                assert_eq!(chain, Vec::<String>::new(), "{row}_chain");
                assert_eq!(bound, chain, "{row}_let");
            }
            Unknown(chained, let_bound) => {
                assert_eq!(chain, chained, "{row}_chain");
                assert_eq!(bound, let_bound, "{row}_let");
            }
        }
    }
    // A standard macro's evaluated arguments, `matches!` guards included,
    // and the macros whose tokens are not known to be expressions: another
    // crate's, a name defined nowhere and a `macro_rules!` macro of this
    // repository resolve as before; `stringify!` evaluates nothing.
    for (from, method, want) in [
        ("guarded", "ok", &["Holder.ok@src/macros.rs:8"][..]),
        ("guarded_new", "ok", &["Holder.ok@src/macros.rs:8"]),
        ("debug_asserted", "ok", &["Holder.ok@src/macros.rs:8"]),
        ("logged", "hold", &["Holder.hold@src/macros.rs:7"]),
        ("bare_unknown", "hold", &["Holder.hold@src/macros.rs:7"]),
        ("repository_macro", "hold", &["Holder.hold@src/macros.rs:7"]),
        ("text", "hold", &[]),
    ] {
        assert_eq!(calls(from, method), want, "{from}");
    }
}

#[test]
fn rust_cases_the_tree_cannot_decide_resolve_as_before() {
    let app = br#"
extern crate widgets as w;
use std::borrow::Cow;
pub mod models {
 pub struct Gadget {}
 impl Gadget { pub fn new() -> Self { Gadget {} } pub fn spin(&self) {} }
}
use crate::models::*;
pub struct Foo {}
impl Foo {
 pub fn new() -> Self { Foo {} }
 pub fn cow() -> Cow<'static, Foo> { todo!() }
 pub fn bar(&self) {}
}
pub fn alias_chain() { w::Widget::new().spin(); }
pub fn alias_let() { let x = w::Widget::new(); x.spin(); }
pub fn cow_let() { let x = Foo::cow(); x.bar(); }
pub fn reference_chain() { (&Foo::new()).bar(); }
pub fn reference_let() { let x = &Foo::new(); x.bar(); }
pub fn outside_reference_let() { let x = &othercrate::Foo::new(); x.bar(); }
pub fn logged() { info!("{:?}", Foo {}.bar()); }
pub struct Held {}
impl Held { pub fn shared() -> std::sync::Arc<Self> { todo!() } pub fn touch(&self) {} }
impl Clone for Held { fn clone(&self) -> Self { Held {} } }
pub fn held_clone() { Held::shared().clone(); }
pub fn held_touch() { Held::shared().touch(); }
pub fn held_clone_let() { let x = Held::shared(); x.clone(); }
pub fn held_touch_let() { let x = Held::shared(); x.touch(); }
pub fn held_both_let() { let x = Held::shared(); x.touch(); x.clone(); }
#[cfg(test)]
mod tests {
 use super::*;
 use outside::prelude::*;
 fn tests_chain() { Gadget::new().spin(); }
 fn tests_let() { let g = Gadget::new(); g.spin(); }
}
"#;
    let widgets = br#"
pub struct Widget {}
impl Widget { pub fn new() -> Self { Widget {} } pub fn spin(&self) {} }
macro_rules! info { ($($t:tt)*) => {}; }
"#;
    let sources: &[(&str, &[u8])] = &[
        (
            "Cargo.toml",
            b"[workspace]\nmembers = [\"app\", \"widgets\"]\n",
        ),
        ("app/Cargo.toml", b"[package]\nname = \"app\"\n"),
        ("app/src/lib.rs", app),
        ("widgets/Cargo.toml", b"[package]\nname = \"widgets\"\n"),
        ("widgets/src/lib.rs", widgets),
    ];
    let edges = rust_calls(sources);
    let calls = |from: &str, method: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(&format!(".{method}@")))
            .collect::<Vec<_>>()
    };
    // `extern crate widgets as w` names the package `widgets`: Known.
    for from in ["alias_chain", "alias_let"] {
        assert_eq!(
            calls(from, "spin"),
            ["Widget.spin@widgets/src/lib.rs:3"],
            "{from}"
        );
    }
    // Another crate's generic type is Unknown: the let form binds by name.
    assert_eq!(calls("cow_let", "bar"), ["Foo.bar@app/src/lib.rs:13"]);
    // A let value read through `&` agrees with the chained form.
    for from in ["reference_chain", "reference_let"] {
        assert_eq!(calls(from, "bar"), ["Foo.bar@app/src/lib.rs:13"], "{from}");
    }
    assert_eq!(calls("outside_reference_let", "bar"), Vec::<String>::new());
    // Another crate's `info!`, though a package of the repository defines a
    // `macro_rules! info`: its tokens are resolved as before.
    assert_eq!(calls("logged", "bar"), ["Foo.bar@app/src/lib.rs:13"]);
    // `clone` on an `Arc<Held>` is the `Arc`'s own: Unknown, resolved as
    // before (no edge); a method only `Held` declares binds through it.
    assert_eq!(calls("held_clone", "clone"), Vec::<String>::new());
    assert_eq!(
        calls("held_touch", "touch"),
        ["Held.touch@app/src/lib.rs:23"]
    );
    // The let form alike: `clone` on the binding is Unknown and resolved as
    // before, by the owner's name (an edge, as the let form had), while
    // `touch` binds the Known type the chained form binds.
    let records = rust_call_records(sources);
    let record = |from: &str, method: &str| {
        records
            .iter()
            .filter(|(f, to, _, _)| f.ends_with(from) && to.contains(&format!(".{method}@")))
            .map(|(_, to, confidence, reason)| (to.as_str(), *confidence, reason.as_str()))
            .collect::<Vec<_>>()
    };
    for from in ["held_clone_let", "held_both_let"] {
        assert_eq!(
            record(from, "clone"),
            [(
                "Held.clone@app/src/lib.rs:24",
                0.85,
                "method call resolved via inferred receiver type"
            )],
            "{from}"
        );
    }
    for from in ["held_touch_let", "held_both_let"] {
        assert_eq!(
            record(from, "touch"),
            [(
                "Held.touch@app/src/lib.rs:23",
                0.77,
                "method call resolved via assigned returned receiver type"
            )],
            "{from}"
        );
    }
    // `super::*` brings what the parent's own glob supplies.
    for from in ["tests_chain", "tests_let"] {
        assert_eq!(
            calls(from, "spin"),
            ["Gadget.spin@app/src/lib.rs:6"],
            "{from}"
        );
    }
}

#[test]
fn rust_a_test_module_glob_beside_another_crates_glob_keeps_its_name() {
    let lib = br#"
pub struct Foo {}
impl Foo { pub fn new() -> Self { Foo {} } pub fn bar(&self) {} }
pub mod inner {
 pub struct Foo {}
 impl Foo { pub fn new() -> Self { Foo {} } pub fn bar(&self) {} }
}
#[cfg(test)]
mod tests {
 use super::*;
 use outside::prelude::*;
 fn tests_chained() { Foo::new().bar(); }
 fn tests_bound() { let x = Foo::new(); x.bar(); }
}
mod both {
 use super::*;
 use super::inner::*;
 fn both_chained() { Foo::new().bar(); }
}
"#;
    let edges = rust_calls(&[("src/lib.rs", lib)]);
    let bar = |from: &str| {
        edges
            .iter()
            .filter(|(f, to)| f.ends_with(from) && to.contains(".bar@"))
            .map(|(_, to)| to.clone())
            .collect::<Vec<_>>()
    };
    // `outside` is no package of this repository: `Foo` can come only from
    // `super::*`.
    assert_eq!(bar("tests_chained"), ["Foo.bar@src/lib.rs:3"]);
    assert_eq!(bar("tests_bound"), ["Foo.bar@src/lib.rs:3"]);
    // Two globs of this repository both supply a `Foo`: the tree cannot
    // decide which, so the call is resolved by name, as before it read it.
    assert_eq!(bar("both_chained"), ["Foo.bar@src/lib.rs:3"]);
}

#[test]
fn rust_tokens_a_macro_does_not_evaluate_are_no_calls() {
    let lib = br#"
pub struct Foo {}
impl Foo { pub fn new() -> Self { Foo {} } pub fn bar(&self) {} }
pub struct Holder {}
impl Holder { pub fn make() -> Holder { Holder {} } pub fn hold(&self) {} }
pub struct Baz {}
impl Baz { pub fn new() -> Self { Baz {} } pub fn bar(&self) {} }
impl Foo { pub fn strself(&self) -> &'static str { stringify!(Self::new().bar()) } }
pub fn stringify_make() -> &'static str { stringify!(Holder::make().hold()) }
pub fn macro_rules_def() { macro_rules! m { () => { Holder::make().hold() }; } }
pub fn printed() { println!("{}", Holder::make().hold()); }
pub fn asserted() { assert_eq!(Foo::new().bar(), ()); }
"#;
    let edges = rust_calls(&[("src/lib.rs", lib)]);
    for from in ["Foo.strself", "stringify_make", "macro_rules_def"] {
        let wrong = calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".bar@") || to.contains(".hold@"))
            .collect::<Vec<_>>();
        assert!(wrong.is_empty(), "{from}: {wrong:?}");
    }
    assert!(calls_from(&edges, "printed").contains(&"Holder.hold@src/lib.rs:5".to_owned()));
    assert!(calls_from(&edges, "asserted").contains(&"Foo.bar@src/lib.rs:3".to_owned()));
}

#[test]
fn rust_repository_macros_resolve_as_main() {
    // What a `macro_rules!` macro of the repository does with its tokens is
    // not read: a call in its arguments is Unknown and gets exactly the
    // edges the engine gave before the tree read macros, whether the macro
    // evaluates them, discards them or shadows a standard macro's name, in
    // this file or another. Each list below is that earlier output.
    let lib = br#"pub struct Holder {}
impl Holder { pub fn make() -> Holder { Holder {} } pub fn hold(&self) {} }
macro_rules! check { ($e:expr) => { assert!($e) }; }
macro_rules! drop_all { ($($t:tt)*) => {}; }
macro_rules! println { ($($t:tt)*) => {}; }
pub fn evaluates() { check!(Holder::make().hold() == ()); }
pub fn evaluates_literal() { check!(Holder {}.hold() == ()); }
pub fn by_path() { crate::check!(Holder::make().hold() == ()); }
pub fn discards() { drop_all!(Holder::make().hold()); }
pub fn discards_literal() { drop_all!(Holder {}.hold()); }
pub fn shadows() { println!("{:?}", Holder::make().hold()); }
pub fn shadows_literal() { println!("{:?}", Holder {}.hold()); }
pub mod defs;
pub mod uses;
"#;
    let defs = br#"macro_rules! vec { ($($t:tt)*) => {}; }
macro_rules! stringify { ($($t:tt)*) => {}; }
"#;
    let uses = br#"use crate::Holder;
pub fn far_shadow() { let _ = vec![Holder::make().hold()]; }
pub fn far_shadow_literal() { let _ = vec![Holder {}.hold()]; }
pub fn far_text() -> &'static str { stringify!(Holder::make().hold()) }
pub fn far_text_literal() -> &'static str { stringify!(Holder {}.hold()) }
pub fn standard() { dbg!(Holder::make().hold()); }
pub fn standard_literal() { dbg!(Holder {}.hold()); }
"#;
    let edges = rust_calls(&[
        ("src/lib.rs", lib),
        ("src/defs.rs", defs),
        ("src/uses.rs", uses),
    ]);
    const HOLD: &str = "Holder.hold@src/lib.rs:2";
    for (from, before) in [
        ("evaluates", &[HOLD][..]),
        ("evaluates_literal", &[HOLD]),
        ("by_path", &[HOLD]),
        ("discards", &[HOLD]),
        ("discards_literal", &[HOLD]),
        ("shadows", &[HOLD]),
        ("shadows_literal", &[HOLD]),
        // `vec!` and `stringify!` are also the names of the repository's
        // macros in `defs.rs`: which one is invoked is not known.
        ("far_shadow", &[]),
        ("far_shadow_literal", &[HOLD]),
        ("far_text", &[]),
        ("far_text_literal", &[HOLD]),
        ("standard_literal", &[HOLD]),
    ] {
        assert_eq!(calls_from(&edges, from), before, "{from}");
    }
    // Control: `dbg!`, which no macro of the repository shadows, evaluates
    // its argument, so the tree binds the call it reads there (before, none).
    assert_eq!(calls_from(&edges, "standard"), [HOLD]);
}

#[test]
fn rust_repository_types_named_like_the_standard_wrappers_resolve_as_main() {
    // A `Result` or `Box` of this repository is not the standard wrapper
    // whose name it shares: what the call is made on is Unknown, and the
    // call gets exactly the edge it had before the tree read it, the
    // owner's signature read by name. The standard wrappers, written as
    // paths into `std`, are still read through.
    let lib = br#"pub mod types;
use crate::types::{Boxed as Box, Result};
pub struct Foo {}
impl Foo { pub fn touch(&self) {} }
pub struct Maker {}
impl Maker {
    pub fn make() -> Result<Foo> { todo!() }
    pub fn boxed() -> Box<Foo> { todo!() }
    pub fn standard() -> std::result::Result<Foo, ()> { todo!() }
    pub fn pointer() -> std::boxed::Box<Foo> { todo!() }
}
pub fn result_chain() { Maker::make().touch(); }
pub fn result_let() { let x = Maker::make(); x.touch(); }
pub fn boxed_chain() { Maker::boxed().touch(); }
pub fn boxed_let() { let x = Maker::boxed(); x.touch(); }
pub fn standard_chain() -> std::result::Result<(), ()> { Maker::standard()?.touch(); Ok(()) }
pub fn pointer_chain() { Maker::pointer().touch(); }
"#;
    let types = br#"pub struct Result<T> { pub value: T }
impl<T> Result<T> { pub fn touch(&self) {} }
pub struct Boxed<T> { pub value: T }
impl<T> Boxed<T> { pub fn touch(&self) {} }
"#;
    let records = rust_call_records(&[("src/lib.rs", lib), ("src/types.rs", types)]);
    let touch = |from: &str| {
        records
            .iter()
            .filter(|(f, to, _, _)| f == from && to.contains(".touch@"))
            .map(|(_, to, confidence, reason)| (to.as_str(), *confidence, reason.as_str()))
            .collect::<Vec<_>>()
    };
    const FOO: &str = "Foo.touch@src/lib.rs:4";
    const RETURNED: &str = "method call resolved via returned receiver type";
    for (from, before) in [
        ("result_chain", vec![(FOO, 0.78, RETURNED)]),
        (
            "result_let",
            vec![(
                "Result.touch@src/types.rs:2",
                0.77,
                "method call resolved via assigned returned receiver type",
            )],
        ),
        ("boxed_chain", vec![(FOO, 0.78, RETURNED)]),
        ("boxed_let", vec![]),
    ] {
        assert_eq!(touch(from), before, "{from}");
    }
    const DECLARED: &str = "method call resolved from declared receiver type";
    for from in ["standard_chain", "pointer_chain"] {
        assert_eq!(touch(from), [(FOO, 0.81, DECLARED)], "{from}");
    }
}

#[test]
fn rust_chain_edges_respect_type_parameters_futures_and_later_hops() {
    let lib = br#"
pub struct T {}
impl T { pub fn make() -> T { T {} } pub fn bar(&self) {} }
pub struct Output {}
impl Output { pub fn bar(&self) {} }
pub trait Make { type Output; fn make() -> Self::Output; }
impl<T: Default> Make for Vec<T> { type Output = T; fn make() -> T { T::default() } }
pub struct Holder {}
impl Holder { pub fn assoc<U: Make>() -> U::Output { todo!() } }
pub struct Foo {}
impl Foo {
 pub fn build() -> Foo { Foo {} }
 pub async fn fut() -> Foo { Foo {} }
 pub fn child(&self) -> Child { Child {} }
 pub fn bar(&self) {}
}
pub struct Child {}
impl Child { pub fn leaf(&self) {} }
pub fn param<T: Make>() { T::make().bar(); }
impl Foo { pub fn open() -> Result<Self, ()> { Ok(Foo {}) } }
pub fn tried_local() -> Result<(), ()> { let x = Foo::open()?; x.bar(); Ok(()) }
pub fn tried_chain() -> Result<(), ()> { Foo::open()?.bar(); Ok(()) }
pub fn untried_local() { let x = Foo::open(); x.bar(); }
pub fn unwrapped_local() { let x = Foo::open().unwrap(); x.bar(); }
pub fn expected_local() { let x = Foo::open().expect("x"); x.bar(); }
pub fn untried_chain() { Foo::open().bar(); }
pub fn assoc_chain() { Holder::assoc::<Vec<T>>().bar(); }
pub fn assoc_local() { let x = Holder::assoc::<Vec<T>>(); x.bar(); }
pub fn future() { Foo::fut().bar(); }
pub fn future_local() { let x = Foo::fut(); x.bar(); }
pub fn hops() { Foo::build().child().leaf(); }
"#;
    let mut invalid = b"// \xff\xfe\n".to_vec();
    invalid.extend_from_slice(
        br#"pub struct Drift {}
impl Drift { pub fn make() -> Drift { Drift {} } pub fn bar(&self) {} pub fn other(&self) {} }
pub fn drifted() { Drift::make().bar(); }
"#,
    );
    let edges = rust_calls(&[("src/lib.rs", lib), ("src/drift.rs", &invalid)]);
    // A type parameter, its associated type (here `U::Output`, though a
    // struct `Output` declares `bar`) and a future name no declared type,
    // whether the call is chained or its result bound first.
    for from in [
        "param",
        "assoc_chain",
        "assoc_local",
        "future",
        "future_local",
    ] {
        let bar = calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".bar@"))
            .collect::<Vec<_>>();
        assert!(bar.is_empty(), "{from}: {bar:?}");
    }
    // `?` unwraps a declared `Result<Self, _>`; without it the value is
    // the `Result`.
    for from in [
        "tried_local",
        "tried_chain",
        "unwrapped_local",
        "expected_local",
    ] {
        let bar = calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".bar@"))
            .collect::<Vec<_>>();
        assert_eq!(bar, ["Foo.bar@src/lib.rs:15"], "{from}");
    }
    for from in ["untried_local", "untried_chain"] {
        let bar = calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".bar@"))
            .collect::<Vec<_>>();
        assert!(bar.is_empty(), "{from}: {bar:?}");
    }
    let hops = calls_from(&edges, "hops");
    assert!(
        hops.contains(&"Foo.child@src/lib.rs:14".to_owned()),
        "{hops:?}"
    );
    assert!(
        hops.contains(&"Child.leaf@src/lib.rs:18".to_owned()),
        "{hops:?}"
    );
    // Offsets read from a lossy copy of the source do not match the
    // original bytes: the tree's edge is dropped, never moved.
    let drifted = calls_from(&edges, "drifted");
    assert!(
        !drifted.iter().any(|to| to.contains(".other@")),
        "{drifted:?}"
    );
}

/// The value shapes a chained Rust call reads, each nested once in the
/// next: the shape, the chained call `V.m()` and the let form
/// `let x = V; x.m()`, for an ordinary method and for one a smart pointer
/// answers itself, each written bare and in the arguments of a macro that
/// evaluates them.
fn rust_receiver_sweep() -> Vec<(String, String, String)> {
    let bases = ["Held::new()", "Held {}", "Held::make()", "Held::shared()"];
    let wraps: [fn(&str) -> String; 6] = [
        |v| v.to_owned(),
        |v| format!("&{v}"),
        |v| format!("({v})"),
        |v| format!("&({v})"),
        |v| format!("(&{v})"),
        |v| format!("dbg!({v})"),
    ];
    let mut pairs = Vec::new();
    for base in bases {
        for wrap in wraps {
            let value = wrap(base);
            for method in ["touch", "clone"] {
                for evaluated in [false, true] {
                    let call = |receiver: &str| {
                        let call = format!("{receiver}.{method}()");
                        if evaluated {
                            format!("let _ = format!(\"{{:?}}\", {call});")
                        } else {
                            format!("{call};")
                        }
                    };
                    let shape = format!(
                        "{value}.{method}(){}",
                        if evaluated { " in format!" } else { "" }
                    );
                    pairs.push((
                        shape,
                        call(&value),
                        format!("let x = {value}; {}", call("x")),
                    ));
                }
            }
        }
    }
    pairs
}

/// The chained form and the let form give the same answer for the same
/// value: the same target with the same kind of evidence, or no edge. The
/// let form scores its evidence as a let binding does, the chained form as
/// a declared receiver; the kind is the same.
#[test]
fn rust_chained_and_let_bound_forms_agree_on_every_value_shape() {
    let pairs = rust_receiver_sweep();
    let mut lib = String::from(
        r#"use std::sync::Arc;
#[derive(Debug)]
pub struct Held {}
impl Held {
    pub fn new() -> Held { Held {} }
    pub fn make() -> Self { Held {} }
    pub fn shared() -> Arc<Self> { Arc::new(Held {}) }
    pub fn touch(&self) {}
    pub fn clone(&self) -> Held { Held {} }
}
"#,
    );
    for (i, (_, chained, bound)) in pairs.iter().enumerate() {
        lib.push_str(&format!(
            "pub fn chained_{i}() {{ {chained} }}\npub fn bound_{i}() {{ {bound} }}\n"
        ));
    }
    let records = rust_call_records(&[("src/lib.rs", lib.as_bytes())]);
    const TYPED: &[&str] = &[
        "method call resolved from declared receiver type",
        "method call resolved via inferred receiver type",
        "method call resolved via assigned returned receiver type",
    ];
    // The calls of the pair's method: the target and the kind of
    // evidence, a typed receiver whichever form typed it, or the reason.
    let answer = |from: &str, method: &str| {
        records
            .iter()
            .filter(|(f, to, _, _)| f == from && to.starts_with(&format!("Held.{method}@")))
            .map(|(_, to, _, reason)| {
                let kind = if TYPED.contains(&reason.as_str()) {
                    "typed receiver"
                } else {
                    reason.as_str()
                };
                format!("{to} {kind}")
            })
            .collect::<Vec<_>>()
    };
    let mut differ = Vec::new();
    let mut bound = HashMap::new();
    for (i, (shape, _, _)) in pairs.iter().enumerate() {
        let method = if shape.contains(".touch()") {
            "touch"
        } else {
            "clone"
        };
        let chained = answer(&format!("chained_{i}"), method);
        let let_bound = answer(&format!("bound_{i}"), method);
        if chained != let_bound {
            differ.push(format!("{shape}: chained {chained:?}, let {let_bound:?}"));
        }
        bound.insert(shape.clone(), let_bound);
    }
    assert_eq!(pairs.len(), 96);
    // `Arc` answers `clone` itself, so the tree decides neither form and
    // both resolve as before it read them, each as its own pass did: the
    // chained call has no pass for an associated call other than `new`,
    // and the let form types `x` by its owner's name, as `Arc<Self>` names
    // no type of the repository.
    assert_eq!(
        differ,
        [
            r#"Held::shared().clone(): chained [], let ["Held.clone@src/lib.rs:9 typed receiver"]"#,
            r#"Held::shared().clone() in format!: chained [], let ["Held.clone@src/lib.rs:9 typed receiver"]"#,
        ],
    );
    // Through `&` or parentheses, the pointee's methods bind its type and
    // the pointer's own methods have no edge, chained or let-bound.
    for shape in ["&Held::shared()", "(Held::shared())", "(&Held::shared())"] {
        assert_eq!(
            bound[&format!("{shape}.touch()")],
            ["Held.touch@src/lib.rs:8 typed receiver"],
            "{shape}"
        );
        assert!(bound[&format!("{shape}.clone()")].is_empty(), "{shape}");
    }
}

/// A binding through `&` or parentheses beside other bindings of its name:
/// a name the name scan also types, a parameter, an inner block. Each call
/// keeps main's edge, a pointee method binds the pointee, and no pointer
/// method binds `Held.clone`.
#[test]
fn rust_bindings_through_a_reference_keep_their_neighbours_main_edges() {
    let lib = br#"use std::sync::Arc;
pub struct Held {}
impl Held {
    pub fn new() -> Held { Held {} }
    pub fn shared() -> Arc<Self> { Arc::new(Held {}) }
    pub fn touch(&self) {}
    pub fn clone(&self) -> Held { Held {} }
}
pub struct Other {}
impl Other {
    pub fn touch(&self) {}
    pub fn clone(&self) -> Other { Other {} }
}
pub fn mixed() { let x = Held::new(); x.touch(); let x = &Held::shared(); x.touch(); x.clone(); }
pub fn param(x: &Other) { x.touch(); let x = &Held::new(); x.touch(); }
pub fn param_own(x: &Other) { x.clone(); let x = &Held::shared(); x.clone(); }
pub fn nested() { let x = &Held::shared(); { let x = Other {}; x.touch(); } x.touch(); x.clone(); }
pub fn later() { let y = Other {}; y.touch(); let y = (Held::shared()); y.touch(); y.clone(); }
"#;
    let edges = rust_calls(&[("src/lib.rs", lib)]);
    let methods = |from: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(".touch@") || to.contains(".clone@"))
            .collect::<Vec<_>>()
    };
    const HELD: &str = "Held.touch@src/lib.rs:6";
    const OTHER: &str = "Other.touch@src/lib.rs:11";
    assert_eq!(methods("mixed"), [HELD]);
    assert_eq!(methods("param"), [HELD, OTHER]);
    assert_eq!(methods("param_own"), ["Other.clone@src/lib.rs:12"]);
    assert_eq!(methods("nested"), [HELD, OTHER]);
    assert_eq!(methods("later"), [HELD, OTHER]);
}

#[test]
fn cpp_references_and_out_of_line_members() {
    check(
        "C++",
        &[(
            "demo.cpp",
            r#"
class Worker { public: void hit(); };
void Worker::hit(){}
class Wrong { public: void hit(){} };
class Job {
 Worker worker;
 public:
 void inside();
 void run(const Worker& item) { item.hit(); }
 void nested(Job& job) { job.worker.hit(); }
};
void Job::inside(){ this->worker.hit(); }
Worker& make() { static Worker w; return w; }
void returned(){ make().hit(); }
"#,
        )],
        &[
            ("Job.run", "hit"),
            ("Job.nested", "hit"),
            ("inside", "hit"),
            ("returned", "hit"),
        ],
    );
}

#[test]
fn objective_c_typed_message_receivers() {
    check(
        "Objective-C",
        &[(
            "demo.m",
            r#"
@interface Worker : NSObject
- (void)hit;
@end
@implementation Worker
- (void)hit {}
@end
@implementation Wrong
- (void)hit {}
@end
@interface Job : NSObject
@property (nonatomic, strong) Worker *worker;
@end
@implementation Job
- (void)run:(Worker *)worker { [worker hit]; }
- (void)inside { Worker *x = [Worker new]; [x hit]; }
- (void)property { [self.worker hit]; }
- (void)restored:(Worker *)item { { Wrong *item = nil; } [item hit]; }
- (void)before:(Worker *)item { [item hit]; { Wrong *item = nil; } }
- (void)shadow:(Worker *)item { { Wrong *item = nil; [item hit]; } }
- (void)local { Worker *item = nil; { Wrong *item = nil; } [item hit]; }
- (void)nested { Wrong *item = nil; { Worker *item = nil; [item hit]; } }
- (void)sibling { { Wrong *item = nil; } { Worker *item = nil; [item hit]; } }
- (void)both:(Worker *)item { [item hit]; { Wrong *item = nil; [item hit]; } }
- (void)block:(Worker *)item { void (^f)(Wrong *) = ^(Wrong *item) { [item hit]; }; }
- (void)afterBlock:(Worker *)item { void (^f)(Wrong *) = ^(Wrong *item) {}; [item hit]; }
- (void)opaque_unknown:(Worker *)item { { id item = nil; [item hit]; } }
- (void)inLoop:(Worker *)item { for (Wrong *item in items) { [item hit]; } }
- (void)afterLoop:(Worker *)item { for (Wrong *item in items) {} [item hit]; }
- (void)afterCatch:(Worker *)item { @try {} @catch (Wrong *item) {} [item hit]; }
- (void)inCatch:(Worker *)item { @try {} @catch (Wrong *item) { [item hit]; } }
- (void)masked:(Worker *)item { /* Wrong *item = nil; { */ [item hit]; }
- (void)expired_unknown { { Wrong *item = nil; } [item hit]; }
@end
"#,
        )],
        &[
            ("Job.run:", "Worker.hit"),
            ("Job.inside", "Worker.hit"),
            ("Job.property", "Worker.hit"),
            ("Job.restored:", "Worker.hit"),
            ("Job.before:", "Worker.hit"),
            ("Job.shadow:", "Wrong.hit"),
            ("Job.local", "Worker.hit"),
            ("Job.nested", "Worker.hit"),
            ("Job.sibling", "Worker.hit"),
            ("Job.both:", "Worker.hit"),
            ("Job.both:", "Wrong.hit"),
            ("Job.block:", "Wrong.hit"),
            ("Job.afterBlock:", "Worker.hit"),
            ("Job.inLoop:", "Wrong.hit"),
            ("Job.afterLoop:", "Worker.hit"),
            ("Job.afterCatch:", "Worker.hit"),
            ("Job.inCatch:", "Wrong.hit"),
            ("Job.masked:", "Worker.hit"),
        ],
    );
}

#[test]
fn csharp_generic_and_base() {
    check(
        "C#",
        &[(
            "demo.cs",
            r#"
class Worker<T> { public void Hit(){} }
class Wrong { public void Hit(){} }
class Parent { public void Hit(){} }
class Job : Parent {
 private Worker<int> worker;
 void Inside() { worker.Hit(); }
 void Nested(Job job) { job.worker.Hit(); }
 void Generic() { new Worker<int>().Hit(); }
 void ParentCall() { base.Hit(); }
}
"#,
        )],
        &[
            ("Job.Inside", "Worker.Hit"),
            ("Job.Nested", "Worker.Hit"),
            ("Job.Generic", "Worker.Hit"),
            ("Job.ParentCall", "Parent.Hit"),
        ],
    );
}

#[test]
fn php_docblock_receivers_keep_qualified_type_names() {
    check_field_owners(
        "PHP",
        &[
            (
                "good.php",
                r"<?php namespace Good; class Client { function hit(){} }",
            ),
            (
                "relative.php",
                r"<?php namespace Jobs\Nested; class Client { function hit(){} }",
            ),
            (
                "bad.php",
                r"<?php namespace Bad; class Client { function hit(){} }",
            ),
            (
                "jobs.php",
                r"<?php namespace Jobs;
use Bad\Client;
use Good as Vendor;
use Good\Client as Alias;
/** @param \Good\Client $item */
function absolute($item) { $item->hit(); }
/** @param ?Nested\Client $item */
function relative($item) { $item->hit(); }
/** @param Alias $item */
function aliasType($item) { $item->hit(); }
/** @param \Missing\Client $item */
function missing($item) { $item->hit(); }
function local() {
    /** @var \Good\Client|null $item */
    $item = make();
    $item->hit();
}
function prefix() {
    /** @var Vendor\Client $item */
    $item = make();
    $item->hit();
}
function unknown() {
    /** @var Missing\Client $item */
    $item = make();
    $item->hit();
}",
            ),
        ],
        &[
            ("absolute", "good.php"),
            ("aliasType", "good.php"),
            ("local", "good.php"),
            ("prefix", "good.php"),
            ("relative", "relative.php"),
        ],
    );
}

#[test]
fn php_comments_attach_only_to_their_own_declarations() {
    check(
        "PHP",
        &[(
            "docs.php",
            r#"<?php
class Worker { function hit(){} }
class Wrong { function hit(){} }
class Job {
    /** @param Wrong $item */
    function earlier($item) {}
    /* plain comment */
    function detached_unknown($item) { $item->hit(); }
    /** @param Worker $item */
    function outer($item) {
        /** @param Wrong $item */
        function nested($item) {}
        $item->hit();
    }
    /** @param Worker $item */
    function closure($item) {
        $closure = function () {
            /** @var Wrong $item */
            $item = make();
        };
        $item->hit();
    }
    function local() {
        /** @var Worker $item */
        $item = make();
        $item->hit();
    }
    function nestedDoc($items) {
        if (enabled()) {
            /** @var Worker $item */
            $item = make();
            $item->hit();
        }
    }
    function iteration($items) {
        /** @var Worker $item */
        foreach ($items as $item) { $item->hit(); }
    }
    /** @param Worker $item */ function inline($item) { $item->hit(); }
}
"#,
        )],
        &[
            ("Job.outer", "Worker.hit"),
            ("Job.closure", "Worker.hit"),
            ("Job.local", "Worker.hit"),
            ("Job.inline", "Worker.hit"),
            ("Job.nestedDoc", "Worker.hit"),
            ("Job.iteration", "Worker.hit"),
        ],
    );
}

#[test]
fn php_conditional_declarations_keep_their_scopes() {
    check(
        "PHP",
        &[(
            "polyfills.php",
            r#"<?php
class Worker { function hit(){} }
class Wrong { function hit(){} }
trait Actions { function call(){} }
enum Mode {
    case Demo;
    /** @param Worker $item */
    function choose($item) { $item->hit(); }
}
if (!function_exists('run')) {
    /** @param Worker $item */
    function run($item) { $item->hit(); }
} elseif (enabled()) {
    /** @param Wrong $item */
    function alternate($item) { $item->hit(); }
}
if (!class_exists('Job')) {
    class Job {
        use Actions;
        protected Worker $client;
        function direct() { $this->client->hit(); }
        function viaTrait() { $this->call(); }
        /** @param Wrong $item */
        function doc($item) { $item->hit(); }
        function make() { return new class { protected Wrong $client; }; }
    }
}
"#,
        )],
        &[
            ("run", "Worker.hit"),
            ("alternate", "Wrong.hit"),
            ("Mode.choose", "Worker.hit"),
            ("Job.direct", "Worker.hit"),
            ("Job.viaTrait", "Actions.call"),
            ("Job.doc", "Wrong.hit"),
        ],
    );
}

#[test]
fn php_traits_belong_to_the_declaring_class() {
    check(
        "PHP",
        &[(
            "traits.php",
            r#"<?php
class Worker { function hit(){} }
class Wrong { function hit(){} }
trait Actions { function call(){} }
trait Props { protected Worker $worker; }
trait Composite { use Props; }
class Job {
    use Composite;
    function __construct(Worker $service) {
        $anonymous = new class { use Actions; private Wrong $worker; };
        try { $this->service = $service; } finally {}
    }
    function make() { return new class { use Actions; private Wrong $worker; }; }
    function assigned() { $this->service->hit(); }
    function leak_unknown() { $this->call(); }
    function inherited() { $this->worker->hit(); }
}
class Other { use Actions; function direct() { $this->call(); } }
"#,
        )],
        &[
            ("Job.inherited", "Worker.hit"),
            ("Job.assigned", "Worker.hit"),
            ("Other.direct", "Actions.call"),
        ],
    );
}

#[test]
fn java_and_cpp_fields_yield_to_untyped_locals() {
    check(
        "Java",
        &[(
            "Job.java",
            r#"
package pkg;
class Worker { void hit(){} }
class Wrong { void hit(){} }
class Job {
    Worker client;
    void factory_unknown(){ var client = service.Wrong(); client.hit(); }
    void qualified(){ var client = new pkg.Wrong(); client.hit(); }
    void qualified_unknown(){ var client = new missing.Wrong(); client.hit(); }
    void shadow_unknown(Wrong other){ var client = other; client.hit(); }
    void lambda_unknown(){ items.forEach(client -> client.hit()); }
    void inferred_unknown(){ items.forEach((item, client) -> { client.hit(); }); }
    void var_unknown(){ items.forEach((var client) -> client.hit()); }
    void typedLambda(){ items.forEach((Wrong client) -> client.hit()); }
    void afterLambda(){ items.forEach(client -> {}); client.hit(); }
    void lambdaField(){ items.forEach(client -> this.client.hit()); }
    void caught(){ try { run(); } catch (Wrong client) { client.hit(); } }
    void union_unknown(){ try { run(); } catch (Wrong | Other client) { client.hit(); } }
    void afterCatch(){ try { run(); } catch (Wrong client) {} client.hit(); }
    void typed(){ var client = new Wrong(); client.hit(); }
    void explicit(Wrong other){ var client = other; this.client.hit(); }
    void after(Wrong other){ { var client = other; } client.hit(); }
    void afterTyped(){ { var client = new Wrong(); } client.hit(); }
}
"#,
        )],
        &[
            ("Job.typed", "Wrong.hit"),
            ("Job.explicit", "Worker.hit"),
            ("Job.typedLambda", "Wrong.hit"),
            ("Job.qualified", "Wrong.hit"),
            ("Job.afterLambda", "Worker.hit"),
            ("Job.lambdaField", "Worker.hit"),
            ("Job.caught", "Wrong.hit"),
            ("Job.afterCatch", "Worker.hit"),
            ("Job.after", "Worker.hit"),
            ("Job.afterTyped", "Worker.hit"),
        ],
    );
    check(
        "C++",
        &[(
            "Job.cpp",
            r#"
class Worker { public: void hit(){} };
class Wrong { public: void hit(){} };
class Job {
    Worker client;
public:
    void factory_unknown(){ auto client = service.Wrong(); client.hit(); }
    void shadow_unknown(Wrong& other){ auto client = other; client.hit(); }
    void typed(){ auto client = Wrong{}; client.hit(); }
    void explicit_field(Wrong& other){ auto client = other; this->client.hit(); }
    void after(Wrong& other){ { auto client = other; } client.hit(); }
    void afterTyped(){ { auto client = Wrong{}; } client.hit(); }
};
"#,
        )],
        &[
            ("Job.typed", "Wrong.hit"),
            ("Job.explicit_field", "Worker.hit"),
            ("Job.after", "Worker.hit"),
            ("Job.afterTyped", "Worker.hit"),
        ],
    );
}

#[test]
fn field_chains_cannot_start_at_an_intermediate_receiver() {
    check(
        "Java",
        &[(
            "Job.java",
            r#"
class Worker { void hit(){} }
class Wrong { void hit(){} }
class Leaf { Worker client; }
class Outer { Leaf middle; }
class Decoy { Wrong client; }
class Job {
    void chain_unknown(Outer a, Decoy middle){ a.middle.client.hit(); }
    void pair(Decoy middle){ middle.client.hit(); }
}
"#,
        )],
        &[("Job.pair", "Wrong.hit")],
    );
    check(
        "C++",
        &[(
            "Job.cpp",
            r#"
class Worker { public: void hit(){} };
class Wrong { public: void hit(){} };
struct Leaf { Worker client; };
struct Outer { Leaf middle; };
struct Decoy { Wrong client; };
void chain_unknown(Outer* a, Decoy& middle){ a->middle.client.hit(); }
void pair(Decoy& middle){ middle.client.hit(); }
"#,
        )],
        &[("pair", "Wrong.hit")],
    );
}

#[test]
fn php_annotations_nullsafe_trait_and_late_static() {
    check(
        "PHP",
        &[(
            "demo.php",
            r#"
<?php
class Worker {
 function hit(){}
 static function make(){ return new static(); }
}
class Wrong { function hit(){} }
trait Actions { function start(){} }
class Job {
 use Actions;
 /** @var Worker */
 private $worker;
 function inside(){ $this->worker->hit(); }
 function guarded(){ $this->worker?->hit(); }
 /** @param Worker $item */
 function run($item){ $item->hit(); }
 function maybe(?Worker $item){ $item?->hit(); }
 function mix(){ $this->start(); }
 function create(){ Worker::make()->hit(); }
}
"#,
        )],
        &[
            ("Job.inside", "Worker.hit"),
            ("Job.run", "Worker.hit"),
            ("Job.maybe", "Worker.hit"),
            ("Job.guarded", "Worker.hit"),
            ("Job.mix", "Actions.start"),
            ("Job.create", "Worker.hit"),
        ],
    );
}

#[test]
fn kotlin_super() {
    check(
        "Kotlin",
        &[(
            "demo.kt",
            r#"
open class Parent {
 open fun hit(){}
}
class Wrong {
 fun hit(){}
}
interface Marker
class Job(val cb: Wrong = Wrong()): Marker, Parent() {
 override fun hit(){ super.hit() }
}
"#,
        )],
        &[("Job.hit", "Parent.hit")],
    );
}

#[test]
fn python_inherited_initializer() {
    check(
        "Python",
        &[(
            "demo.py",
            r#"
class Worker:
    def hit(self): pass
class Wrong:
    def hit(self): pass
class Parent:
    def __init__(self):
        self.worker = Worker()
class Job(Parent):
    def run(self):
        self.worker.hit()
def make():
    Job()
class Other(Parent):
    def __init__(self): pass
    def unknown(self): self.worker.hit()
class Multiple(Job, Other): pass
class Subclass(Multiple): pass
def diamond_unknown(): Multiple()
def transitive_unknown(): Subclass()
class Further(Job): pass
def further(): Further()
"#,
        )],
        &[
            ("Job.run", "Worker.hit"),
            ("make", "Parent.__init__"),
            ("further", "Parent.__init__"),
        ],
    );
}

#[test]
fn javascript_imported_singleton_and_this_alias() {
    check(
        "JavaScript",
        &[
            (
                "api.js",
                r#"
export class Worker { hit(){} }
export class Wrong { hit(){} }
export const singleton = new Worker();

"#,
            ),
            (
                "demo.js",
                r#"
import {singleton} from './api';
function run(){ singleton.hit(); }
function unknown(singleton){ singleton.hit(); }
function local_unknown(){ const singleton = something(); singleton.hit(); }
class Job {
 hit(){}
 inside(){ const that = this; that.hit(); }
}
"#,
            ),
        ],
        &[("run", "Worker.hit"), ("Job.inside", "Job.hit")],
    );
}

#[test]
fn python_singleton_uses_the_import_at_the_call_site() {
    check("Python", &[
        ("worker.py", "class Client:\n    def hit(self): pass\n"),
        ("api.py", "from worker import Client\nclient = Client()\n"),
        ("other.py", "class Wrong:\n    def hit(self): pass\ndef make(): return Wrong()\nclient = make()\n"),
        ("second.py", "class Second:\n    def hit(self): pass\nclient = Second()\nbackup = Second()\n"),
        ("use.py", r#"
def first():
    from api import client
    client.hit()
def other_unknown():
    from other import client
    client.hit()
def second():
    from second import client
    client.hit()
def aliased():
    from api import client as local
    local.hit()
def different():
    from second import backup as local
    local.hit()
def changed():
    from api import client
    client.hit()
    from second import client
    client.hit()
def parameter_unknown(client):
    client.hit()
def shadow_unknown():
    from api import client
    client = make()
    client.hit()
def loop_unknown(items):
    from api import client
    for client in items:
        client.hit()
"#),
    ], &[("first", "Client.hit"), ("second", "Second.hit"), ("aliased", "Client.hit"),
        ("different", "Second.hit"), ("changed", "Client.hit"), ("changed", "Second.hit")]);
}

#[test]
fn python_singleton_does_not_borrow_a_sibling_module_or_class_alias() {
    let sources = [
        (
            "api.py",
            "class Worker:\n    def hit(self): pass\nclient = Worker()\n",
        ),
        ("tools.py", "def hit(): pass\n"),
        (
            "other.py",
            "class Other:\n    @staticmethod\n    def hit(): pass\n",
        ),
        (
            "use.py",
            r#"
def object_call():
    from api import client
    client.hit()
def class_call():
    from other import Other as client
    client.hit()
def module_call():
    import tools as client
    client.hit()
"#,
        ),
    ];
    check("Python", &sources, &[("object_call", "Worker.hit")]);
    check_resolution(
        "Python",
        &sources,
        &[("class_call", "Other.hit"), ("module_call", "hit")],
        "import_resolved",
    );
}

#[test]
fn python_singleton_distinguishes_dotted_sibling_modules() {
    check(
        "Python",
        &[
            (
                "pkg/api.py",
                "class Client:\n    def hit(self): pass\nclient = Client()\n",
            ),
            (
                "pkg/other.py",
                "class Second:\n    def hit(self): pass\nclient = Second()\n",
            ),
            (
                "pkg/use.py",
                r#"
from pkg.api import client
def first():
    client.hit()
def second():
    from pkg.other import client
    client.hit()
def relative():
    from .other import client
    client.hit()
def again():
    client.hit()
"#,
            ),
        ],
        &[
            ("first", "Client.hit"),
            ("second", "Second.hit"),
            ("relative", "Second.hit"),
            ("again", "Client.hit"),
        ],
    );
}

#[test]
fn python_singleton_import_alias_belongs_to_exporter() {
    check(
        "Python",
        &[
            ("worker.py", "class Worker:\n    def hit(self): pass\n"),
            (
                "api.py",
                "from worker import Worker as Client\nclient = Client()\n",
            ),
            (
                "other.py",
                "class Client:\n    def hit(self): pass\nclass Worker:\n    def hit(self): pass\n",
            ),
            (
                "use.py",
                "from api import client\ndef run():\n    client.hit()\n",
            ),
        ],
        &[("run", "Worker.hit")],
    );
}

#[test]
fn python_imported_singleton() {
    check(
        "Python",
        &[
            (
                "api.py",
                r#"
class Client:
    def call(self): pass
class Decoy:
    def call(self): pass
client = Client()
"#,
            ),
            (
                "use.py",
                r#"
from api import client
def use():
    client.call()
def local_unknown():
    client = make()
    client.call()
def parameter_unknown(client):
    client.call()
def loop_unknown(items):
    for client in items:
        client.call()
"#,
            ),
        ],
        &[("use", "Client.call")],
    );
}

#[test]
fn unknown_rust_return_does_not_guess_a_unique_method() {
    check(
        "Rust",
        &[(
            "lib.rs",
            "struct Decoy;\nimpl Decoy {fn hit(&self){}}\nfn unknown(){ missing().hit(); }
struct Outer { job: Leaf }
struct Leaf { worker: Wrong }
fn chain_unknown(obj: &Outer, job: &Job){ obj.job.worker.hit(); }",
        )],
        &[],
    );
}

#[test]
fn cpp_extern_singleton_uses_the_declared_type() {
    check("C++",&[
        ("api.cpp","class Worker { public: void hit(){} };\nclass Wrong { public: void hit(){} };\nWorker singleton;"),
        ("use.cpp","extern Worker singleton;\nvoid use() {singleton.hit();}")
    ],&[("use","Worker.hit")]);
}

#[test]
fn qualified_static_types_remain_receivers() {
    let sources = &[(
        "Use.java",
        r#"
class Outer {
    static class Inner {
        static void hit(){}
    }
}
class Util { static void run(){} }
class Use {
    void nested(){ Outer.Inner.hit(); }
    void qualified(){ com.acme.Util.run(); }
}
"#,
    )];
    // The type-import resolver identifies nested declarations by owner.
    // An ordinary same-file class keeps its exact qualified method lookup.
    check("Java", sources, &[("Use.nested", "Outer.Inner.hit")]);
    check_resolution("Java", sources, &[("Use.qualified", "Util.run")], "exact");
}

#[test]
fn rust_ranges_and_declared_new_return_type() {
    check(
        "Rust",
        &[(
            "lib.rs",
            r#"
struct Worker;
impl Worker {
    fn hit(&self) {}
    fn len(&self) -> usize { 3 }
}
struct Factory;
impl Factory {
    fn new() -> Worker { Worker }
    fn hit(&self) {}
}
fn from_new() { Factory::new().hit(); }
fn assigned() { let worker = Factory::new(); worker.hit(); }
fn range(items: Worker) { for _ in 0..items.len() {} }
"#,
        )],
        &[
            ("from_new", "Worker.hit"),
            ("assigned", "Worker.hit"),
            ("range", "Worker.len"),
        ],
    );
}

#[test]
fn php_property_types_keep_the_declaring_class_or_trait_scope() {
    check_field_owners(
        "PHP",
        &[
            (
                "good.php",
                r"<?php namespace Good; class Client { function hit(){} }",
            ),
            (
                "other.php",
                r"<?php namespace Other; class Client { function hit(){} }",
            ),
            (
                "bad.php",
                r"<?php namespace Bad; class Client { function hit(){} }",
            ),
            (
                "base.php",
                r"<?php namespace Jobs;
use Good\Client;
use Missing\Client as Missing;
trait One { /** @var Client */ protected $shared; }
class BaseJob {
    use HasClient;
    protected Client $worker;
    protected ClientFactory $factory;
    protected Missing $missing;
}",
            ),
            (
                "trait.php",
                r"<?php namespace Jobs;
use Other\Client;
trait HasClient { /** @var Client */ protected $member; }
trait Two { /** @var Client */ protected $shared; }",
            ),
            (
                "job.php",
                r"<?php namespace Jobs;
use Bad\Client;
use Bad\Client as Missing;
class Job extends BaseJob {
    protected Client $local;
    function own(){ $this->local->hit(); }
    function inherited(){ $this->worker->hit(); }
    function viaTrait(){ $this->member?->hit(); }
    function generated(){ $this->factory->create()->hit(); }
    function unknown(){ $this->missing->hit(); }
}
class Conflicted {
    use One, Two;
    function ambiguous(){ $this->shared->hit(); }
}
namespace More;
use Good\Client;
class ParentJob { protected Client $worker; }
namespace Last;
use Bad\Client;
class ChildJob extends \More\ParentJob {
    function sameFile(){ $this->worker->hit(); }
}",
            ),
        ],
        &[
            ("generated", "good.php"),
            ("inherited", "good.php"),
            ("own", "bad.php"),
            ("sameFile", "good.php"),
            ("viaTrait", "other.php"),
        ],
    );
}

#[test]
fn php_property_offsets_survive_invalid_utf8_before_declaration() {
    let legacy = [
        "<?php // café ".as_bytes(),
        &[0xe9, 0xff],
        br"
namespace Jobs;
use Good\Client;
class Job {
    /** @var Client */ protected $worker;
    function run(){ $this->worker->hit(); }
}",
    ]
    .concat();
    check_field_owners(
        "PHP",
        &[
            (
                "good.php",
                br"<?php namespace Good; class Client { function hit(){} }".as_slice(),
            ),
            ("job.php", legacy.as_slice()),
        ],
        &[("run", "good.php")],
    );
}

#[test]
fn php_inherited_properties_and_concatenation() {
    check(
        "PHP",
        &[(
            "Api.php",
            r#"
<?php
class Worker { function hit() {} }
class Wrong { function hit() {} }
trait HasWorker {
    protected Worker $member;
}
class BaseJob {
    use HasWorker;
    protected Worker $worker;
    protected WorkerFactory $factory;
}
class Job extends BaseJob {
    function inherited(){ $this->worker->hit(); }
    function fromTrait(){ $this->member->hit(); }
    function generated(){ $this->factory->create()->hit(); }
    function concat(Worker $item){ return "prefix" . $item->hit(); }
}
"#,
        )],
        &[
            ("Job.inherited", "Worker.hit"),
            ("Job.fromTrait", "Worker.hit"),
            ("Job.generated", "Worker.hit"),
            ("Job.concat", "Worker.hit"),
        ],
    );
}

#[test]
fn namespace_does_not_alias_a_same_named_instance() {
    check_resolution(
        "JavaScript",
        &[
            (
                "api.js",
                r#"
export class Client { call(){} }
export const api = new Client();
export function call(){}
"#,
            ),
            (
                "use.js",
                r#"
import * as api from './api';
function use(){ api.call(); }
"#,
            ),
        ],
        &[("use", "call")],
        "import_resolved",
    );
}

#[test]
fn cpp_extern_from_included_header_only() {
    check(
        "C++",
        &[
            (
                "lib/worker.hpp",
                "class Worker { public: void hit(){} };\nextern Worker worker;\n",
            ),
            (
                "app/main.cpp",
                "#include \"../lib/worker.hpp\"\nvoid run() {worker.hit();}",
            ),
            ("app/other.cpp", "void unknown() {worker.hit();}"),
        ],
        &[("run", "Worker.hit")],
    );
}

#[test]
fn python_singleton_constructor_requires_a_stable_binding_at_creation() {
    check(
        "Python",
        &[
            ("clients.py", "class Client:\n    def hit(self): pass\nclass Replacement:\n    def hit(self): pass\n"),
            ("api.py", r#"
from clients import Client, Replacement
original = Client()
Client = Replacement
client = Client()
unbound = Missing()
class Missing:
    def hit(self): pass
"#),
            ("use.py", r#"
from api import client, original, unbound
def first_unknown():
    client.hit()
def second_unknown():
    unbound.hit()
def use():
    original.hit()
"#),
        ],
        &[("use", "Client.hit")],
    );
}

#[test]
fn python_singleton_requires_one_module_binding() {
    check(
        "Python",
        &[
            ("clients.py", "class Client:\n    def hit(self): pass\n"),
            (
                "api.py",
                r#"
from clients import Client
client = Client()
client = make_other()
other = Client()
if condition:
    other = None
stable = Client()
def unrelated():
    stable = make_other()
"#,
            ),
            (
                "use.py",
                r#"
from api import client, other, stable
def first_unknown():
    client.hit()
def second_unknown():
    other.hit()
def use():
    stable.hit()
"#,
            ),
        ],
        &[("use", "Client.hit")],
    );
}

#[test]
fn dynamic_import_is_a_namespace_even_when_a_singleton_has_its_name() {
    check_resolution(
        "JavaScript",
        &[
            ("worker.js", "export class Worker { hit(){} }"),
            (
                "api.js",
                r#"
import {Worker} from './worker';
export const api = new Worker();
export function hit(){}
"#,
            ),
            (
                "use.js",
                r#"
const api = await import('./api');
function use(){ api.hit(); }
"#,
            ),
        ],
        &[("use", "hit")],
        "import_resolved",
    );
}

#[test]
fn rust_field_lookup_uses_new_result_before_scanning_the_field() {
    check(
        "Rust",
        &[(
            "lib.rs",
            r#"
struct Job { worker: Worker }
struct Factory { worker: Wrong }
struct Worker;
struct Wrong;
impl Worker { fn hit(&self){} }
impl Wrong { fn hit(&self){} }
impl Factory {
    fn new() -> Job { Job { worker: Worker } }
}
fn run() { let obj = Factory::new(); obj.worker.hit(); }
"#,
        )],
        &[("run", "Worker.hit")],
    );
}

#[test]
fn exported_instance_uses_its_defining_import_alias() {
    check(
        "JavaScript",
        &[
            ("worker.js", "export class Worker { hit(){} }"),
            (
                "api.js",
                "import {Worker as Client} from './worker';\nexport const client = new Client();\nexport let mutable = new Client();\nmutable = new Other();",
            ),
            ("unrelated.js", "export class Client { hit(){} }"),
            (
                "use.js",
                "import {client, mutable} from './api';\nfunction run(){client.hit()}
function reassigned_unknown(){ mutable.hit(); }
function object_unknown({client}){ client.hit(); }
function array_unknown([client]){ client.hit(); }
function alias_unknown({other: client}){ client.hit(); }",
            ),
        ],
        &[("run", "Worker.hit")],
    );
}

#[test]
fn cpp_inner_local_only_shadows_the_reference_inside_its_block() {
    check(
        "C++",
        &[(
            "scope.cpp",
            r#"
class Worker { public: void hit(){} void done(){} };
class Wrong { public: void hit(){} void done(){} };
void run(Worker& item) { { Wrong item; item.hit(); } item.done(); }
void second(Worker* item) { item->hit(); { Wrong item; item.done(); } }
"#,
        )],
        &[
            ("run", "Wrong.hit"),
            ("run", "Worker.done"),
            ("second", "Worker.hit"),
            ("second", "Wrong.done"),
        ],
    );
}

#[test]
fn js_singleton_uses_the_binding_at_each_call() {
    check(
        "JavaScript",
        &[
            ("worker.js", "export class Worker { hit(){} }"),
            (
                "api.js",
                "import {Worker} from './worker';\nexport const client = new Worker();",
            ),
            (
                "use.js",
                r#"import {client} from './api';
function object_unknown(other){ const {client} = other; client.hit(); }
function alias_unknown(other){ const {name: client = null} = other; client.hit(); }
function array_unknown(other){ const [client] = other; client.hit(); }
function nested_unknown(other){ const {value: {client}} = other; client.hit(); }
function loop_unknown(other){ for (const {client} of other) client.hit(); }
function catch_unknown(){ try {} catch (client) { client.hit(); } }
function after(other){ { const {client} = other; } client.hit(); }
function ordinary(other){ { const client = other; } client.hit(); }
function alias(other){ const {client: renamed} = other; client.hit(); }
function hoisted_unknown(other){ if(other) { var {client} = other; } client.hit(); }
"#,
            ),
        ],
        &[
            ("after", "Worker.hit"),
            ("ordinary", "Worker.hit"),
            ("alias", "Worker.hit"),
        ],
    );
}

#[test]
fn js_singleton_constructor_writes_before_creation() {
    check(
        "JavaScript",
        &[
            (
                "clients.js",
                "export class Client { hit(){} }\nexport class Replacement { hit(){} }",
            ),
            (
                "api.js",
                r#"let {Client, Replacement} = require('./clients');
{ let Client; Client = Replacement; }
const before = new Client();
Client = Replacement;
const client = new Client();
module.exports = {client, before};"#,
            ),
            (
                "use.js",
                r#"const {client, before} = require('./api');
function rebound_unknown(){ client.hit(); }
function original(){ before.hit(); }
"#,
            ),
        ],
        &[("original", "Client.hit")],
    );
}

#[test]
fn cpp_field_chains_use_the_innermost_binding() {
    check(
        "C++",
        &[(
            "scope.cpp",
            r#"
class Worker { public: void hit(){} void done(){} };
class Wrong { public: void hit(){} void done(){} };
struct Job { Worker worker; };
struct Other { Wrong worker; };
void run(Job& job) { { Other job; job.worker.hit(); } job.worker.done(); }
void second(Job* job) { job->worker.hit(); { Other job; job.worker.done(); } }
"#,
        )],
        &[
            ("run", "Wrong.hit"),
            ("run", "Worker.done"),
            ("second", "Worker.hit"),
            ("second", "Wrong.done"),
        ],
    );
}

#[test]
fn javascript_exports_instances_through_local_clauses() {
    check(
        "JavaScript",
        &[
            ("worker.js", "export class Worker { hit(){} }"),
            (
                "api.js",
                r#"import {Worker} from './worker';
const client = new Worker();
const renamed = new Worker();
const privateOnly = new Worker();
export { client };
export { renamed as api };
export { privateOnly as ignored } from './missing';
"#,
            ),
            ("bridge.js", "export { api as forwarded } from './api';"),
            (
                "use.js",
                r#"import {client, api as selected, ignored} from './api';
import {forwarded} from './bridge';
function plain(){client.hit();}
function alias(){selected.hit();}
function viaBridge(){forwarded.hit();}
function unrelated_unknown(){ignored.hit();}
"#,
            ),
        ],
        &[
            ("plain", "Worker.hit"),
            ("alias", "Worker.hit"),
            ("viaBridge", "Worker.hit"),
        ],
    );
}

#[test]
fn commonjs_namespace_does_not_use_the_same_named_instance() {
    let files = [
        (
            "api.js",
            r#"
class Client { call(){} }
function call(){}
const api = new Client();
module.exports = {api, call};
module.exports == other;
"#,
        ),
        (
            "use.js",
            r#"
const api = require('./api');
const {api: selected} = require('./api');
const direct = require('./api').api;
function run(){ api.call(); }
function alias(){ selected.call(); }
function member(){ direct.call(); }
"#,
        ),
    ];
    check_resolution("JavaScript", &files, &[("run", "call")], "import_resolved");
    check(
        "JavaScript",
        &files,
        &[("alias", "Client.call"), ("member", "Client.call")],
    );
}

#[test]
fn rust_receiver_binding_is_selected_at_the_call_site() {
    check(
        "Rust",
        &[(
            "example.rs",
            r#"
struct Worker {}
impl Worker { fn hit(&self){} fn done(&self){} fn new() -> Self { Self {} } }
struct Wrong {}
impl Wrong { fn hit(&self){} fn done(&self){} }
fn run(){ let x = Worker {}; x.hit(); let x = Wrong {}; x.done(); }
fn nested(){ let x = Worker::new(); { let x = Wrong {}; x.hit(); } x.done(); }
fn method(){ let x = Wrong {}; { let x = Worker::new(); x.done(); } x.hit(); }
fn parameter(x: Worker){ { let x = Wrong {}; x.hit(); } x.done(); }
struct Embedded {value: ()}
impl Embedded { fn done(&self){} }
fn initializer(){ let x = Worker {}; let x = Embedded { value: x.hit() }; x.done(); }
fn blocked_unknown(){ let x = Worker {}; { let x = unresolved(); x.hit(); } x.done(); }
impl Worker { fn make() -> Self { Self {} } }
fn make_worker() -> Worker { Worker {} }
fn associated(){ let x = Worker::make(); x.hit(); let x = Wrong {}; x.done(); }
fn factory(){ let x = make_worker(); x.hit(); let x = Wrong {}; x.done(); }
"#,
        )],
        &[
            ("run", "Worker.hit"),
            ("run", "Wrong.done"),
            ("nested", "Wrong.hit"),
            ("nested", "Worker.done"),
            ("method", "Worker.done"),
            ("method", "Wrong.hit"),
            ("parameter", "Wrong.hit"),
            ("parameter", "Worker.done"),
            ("initializer", "Worker.hit"),
            ("initializer", "Embedded.done"),
            ("blocked_unknown", "Worker.done"),
            ("associated", "Worker.hit"),
            ("associated", "Wrong.done"),
            ("factory", "Worker.hit"),
            ("factory", "Wrong.done"),
        ],
    );
}

#[test]
fn commonjs_direct_exports_retain_instance_and_class_calls() {
    check_resolution(
        "JavaScript",
        &[
            (
                "logger.js",
                "class Logger { hit(){} }\nmodule.exports = new Logger();",
            ),
            (
                "client.js",
                r#"class Client { static hit(){} }
module.exports = Client;
function reset(){
    module.exports = {};
}"#,
            ),
            (
                "use.js",
                r#"
const logger = require('./logger');
const Service = require('./client');
function instance(){ logger.hit(); }
function klass(){ Service.hit(); }
"#,
            ),
        ],
        &[("instance", "Logger.hit"), ("klass", "Client.hit")],
        "import_resolved",
    );
}

#[test]
fn commonjs_vue_component_is_a_default_binding() {
    for full in [false, true] {
        check_profile(
            "Vue",
            &[
                ("Foo.vue", "<template><p>child</p></template>"),
                (
                    "App.vue",
                    r#"<template><Foo /></template>
<script>
const Foo = require('./Foo.vue');
export default { components: { Foo } };
</script>"#,
                ),
            ],
            &[("App", "Foo")],
            "import_resolved",
            full,
        );
    }
}

#[test]
fn commonjs_export_properties_follow_the_last_write() {
    check(
        "JavaScript",
        &[
            (
                "api.js",
                r#"
class Client { hit(){} }
class Replacement { hit(){} }
const client = new Client();
const newer = new Replacement();
module.exports = {client, alias: client, gone: client, removed: client, stable: client};
module.exports.client = new Replacement();
module.exports['alias'] = newer;
module.exports.gone = unknown();
delete module.exports.removed;
"#,
            ),
            (
                "use.js",
                r#"
const {client, alias, gone, removed, stable} = require('./api');
function run(){ client.hit(); }
function renamed(){ alias.hit(); }
function changed_unknown(){ gone.hit(); }
function deleted_unknown(){ removed.hit(); }
function untouched(){ stable.hit(); }
"#,
            ),
        ],
        &[
            ("run", "Replacement.hit"),
            ("renamed", "Replacement.hit"),
            ("untouched", "Client.hit"),
        ],
    );
}

#[test]
fn commonjs_computed_overwrite_invalidates_only_earlier_values() {
    check(
        "JavaScript",
        &[
            (
                "lib.js",
                r#"
class Client { hit(){} }
const client = new Client();
module.exports = {client};
module.exports[key] = unknown();
module.exports.restored = new Client();
"#,
            ),
            (
                "use.js",
                r#"
const {client, restored} = require('./lib');
function changed_unknown(){ client.hit(); }
function known(){ restored.hit(); }
"#,
            ),
        ],
        &[("known", "Client.hit")],
    );
}

#[test]
fn commonjs_object_methods_bind_to_the_exported_definition() {
    let exporter = r#"
class Private { hit() {} }
function hit() {}
const hidden = { hit() {} };
module.exports = { nested: { hit() {} }, hit() {} };
"#;
    let user = r#"
const api = require('./api');
const Private = require('./api');
api.hit();
function run(){ api.hit(); }
function collision(){ Private.hit(); }
function shadow(api){ api.hit(); }
function nested(){ other.api.hit(); }
function local(){ const inner = require('./api'); inner.hit(); }
function sibling(){ inner.hit(); }
"#;
    for reverse in [false, true] {
        let mut inv = Inventory {
            files: [("api.js", exporter), ("use.js", user)]
                .into_iter()
                .map(|(path, src)| File {
                    path: path.into(),
                    id: format!("file:{path}"),
                    language: "JavaScript".into(),
                    content: src.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        if reverse {
            inv.files.reverse();
        }
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let target = inv
            .files
            .iter()
            .find(|f| f.path == "api.js")
            .unwrap()
            .symbols
            .iter()
            .find(|s| s.kind == "method" && s.source_start_byte == exporter.rfind("hit()").unwrap())
            .unwrap();
        for full in [false, true] {
            inv.full = full;
            let mut callers = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" && r.from_id.contains("use.js") {
                    assert_eq!(r.to_id, target.id, "{r:?}");
                    assert_eq!(r.resolution, "import_resolved");
                    callers.push(r.from_id.rsplit(':').next().unwrap().to_owned());
                }
            });
            callers.sort_unstable();
            if full {
                assert_eq!(callers, ["collision", "local", "run", "use.js"]);
            } else {
                assert!(callers.is_empty(), "{callers:?}");
            }
        }
    }
}

#[test]
fn commonjs_object_yields_to_the_local_constructor_at_each_call() {
    let api = "class api { hit() {} work() {} } module.exports = { hit() {} };";
    let user = r#"
const api = require('./api');
class Local { work() {} hit() {} }
class Other { hit() {} }
function run() { const api = new Local(); api.work(); api.hit(); }
function before() { api.hit(); { const api = new Local(); api.hit(); } }
function after() { { const api = new Local(); api.hit(); } api.hit(); }
function blocks() {
    { const api = new Local(); api.hit(); }
    { const api = new Other(); api.hit(); }
    { const api = unknown; api.work(); }
}
function parameter(api) { api.hit(); }
function uninitialized() { api.hit(); const api = new Local(); }
function plain() { api.hit(); }
"#;
    for (language, source, target) in [
        ("JavaScript", "use.js", "api.js"),
        ("TypeScript", "use.ts", "api.ts"),
    ] {
        let mut inv = Inventory {
            files: [(source, user), (target, api)]
                .into_iter()
                .map(|(path, text)| File {
                    id: format!("file:{path}"),
                    path: path.into(),
                    language: language.into(),
                    content: text.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (s.id.as_str(), s.qualified_name.as_str()))
            .collect::<HashMap<_, _>>();
        for full in [false, true] {
            inv.full = full;
            let mut calls = Vec::new();
            crate::edges::resolve(&inv, &mut |r| {
                if r.kind == "CALLS" && (r.to_id.ends_with("hit") || r.to_id.ends_with("work")) {
                    let to = symbols[r.to_id.as_str()];
                    assert_eq!(
                        r.resolution,
                        if to == "hit" {
                            "import_resolved"
                        } else {
                            "type_inferred"
                        }
                    );
                    calls.push((symbols[r.from_id.as_str()], to));
                }
            });
            calls.sort_unstable();
            if full {
                assert_eq!(
                    calls,
                    [
                        ("after", "Local.hit"),
                        ("after", "hit"),
                        ("before", "Local.hit"),
                        ("before", "hit"),
                        ("blocks", "Local.hit"),
                        ("blocks", "Other.hit"),
                        ("plain", "hit"),
                        ("run", "Local.hit"),
                        ("run", "Local.work"),
                    ],
                    "{language}"
                );
            } else {
                assert!(calls.is_empty(), "{calls:?}");
            }
        }
    }
}

#[test]
fn commonjs_methods_follow_property_and_object_replacements() {
    for source in [
        "module.exports = { nested: { hit(){} } };",
        "module.exports = { get hit(){} };",
        "module.exports = { hit(){} }; delete module.exports.hit;",
        "module.exports = { hit(){} }; module.exports.hit = other;",
        "module.exports = { hit(){}, ...unknown };",
        "module.exports = { hit(){} }; module.exports = {};",
        "module.exports = { hit(){} }; module.exports = null;",
        "class Private { hit(){} } module.exports = {};",
    ] {
        check(
            "JavaScript",
            &[
                ("api.js", source),
                (
                    "use.js",
                    "const Private = require('./api'); function unknown() { Private.hit(); }",
                ),
            ],
            &[],
        );
    }
}

#[test]
fn commonjs_object_without_constructors_still_excludes_class_methods() {
    check_resolution(
        "JavaScript",
        &[
            (
                "use.js",
                "const client = require('./api');\nfunction run(){ client.call(); }",
            ),
            (
                "api.js",
                r#"
class Private { call(){} }
function call(){}
module.exports = { call };
"#,
            ),
        ],
        &[("run", "call")],
        "import_resolved",
    );
}

#[test]
fn javascript_this_alias_tracks_the_binding_at_each_call() {
    check(
        "JavaScript",
        &[(
            "job.js",
            r#"
class Wrong { hit(){} done(){} }
class Job {
 hit(){}
 done(){}
 run(){ const that = this; { const that = new Wrong(); that.hit(); } that.done(); }
 inverse(){ const that = new Wrong(); { const that = this; that.hit(); } that.done(); }
 escape_unknown(){ { const that = this; that.done(); } that.hit(); }
 shadow_unknown(){ const that = this; { let that = mystery(); that.hit(); } that.done(); }
 destructured_unknown(other){ const that = this; { const {that} = other; that.hit(); } that.done(); }
 parameter_unknown(){ const that = this; [1].forEach(that => that.hit()); that.done(); }
}
"#,
        )],
        &[
            ("Job.run", "Wrong.hit"),
            ("Job.run", "Job.done"),
            ("Job.inverse", "Job.hit"),
            ("Job.inverse", "Wrong.done"),
            ("Job.escape_unknown", "Job.done"),
            ("Job.shadow_unknown", "Job.done"),
            ("Job.destructured_unknown", "Job.done"),
            ("Job.parameter_unknown", "Job.done"),
        ],
    );
}

#[test]
fn imported_receivers_must_start_a_javascript_expression() {
    let files = [
        ("worker.js", "export class Worker { hit(){} }"),
        (
            "api.js",
            "import {Worker} from './worker';\nexport const client = new Worker();",
        ),
        ("other.js", "export function call(){}"),
        (
            "use.js",
            r#"
import {client} from './api';
import * as api from './other';
class Wrong { hit(){} }
function plain_unknown(obj){ obj.client.hit(); }
function optional_unknown(obj){ obj?.client.hit(); obj.client?.hit?.(); }
function trivia_unknown(obj){ obj /* comment */ . /* comment */ client.hit(); }
function lines_unknown(obj){ obj. // comment
 client.hit(); }
function nested_unknown(obj){ obj.nested?.client.hit(); }
function namespace_unknown(obj){ obj.api.call(); }
function local_unknown(obj){ const local = new Wrong(); obj.local.hit(); }
function alias_unknown(obj){ obj.$client.hit(); }
function this_unknown(){ this.client.hit(); }
class Box { #client; private_unknown(){ this.#client.hit(); } }
function dollar_unknown(){ $client.hit(); }
function ctor_unknown(obj){ obj.Wrong().hit(); }
function constructed(){ new Wrong().hit(); }
function direct(){ client.hit(); }
function optional(){ client?.hit?.(); }
function spaced(){ client /* comment */ . hit(); }
function spread(){ return [...client.hit()]; }
function mixed(obj){ obj.client.hit(); client.hit(); }
function bareModule(){ api.call(); }
"#,
        ),
    ];
    check(
        "JavaScript",
        &files,
        &[
            ("direct", "Worker.hit"),
            ("constructed", "Wrong.hit"),
            ("optional", "Worker.hit"),
            ("spaced", "Worker.hit"),
            ("spread", "Worker.hit"),
            ("mixed", "Worker.hit"),
        ],
    );
    check_resolution(
        "JavaScript",
        &files,
        &[("bareModule", "call")],
        "import_resolved",
    );
}

#[test]
fn selector_guard_preserves_typed_properties_and_python_imports() {
    check(
        "TypeScript",
        &[(
            "job.ts",
            r#"
class Worker { hit(){} }
class Job {
    private client: Worker;
    run(){ this.client.hit(); }
}
"#,
        )],
        &[("Job.run", "Worker.hit")],
    );
    check("Python", &[
        ("api.py", "class Client:\n    def hit(self): pass\nclient = Client()\n"),
        ("use.py", "from api import client\ndef run(): client.hit()\ndef nested_unknown(obj): obj.client.hit()\n"),
    ], &[("run", "Client.hit")]);
}

#[test]
fn cpp_externs_respect_auto_and_nested_local_receivers() {
    check(
        "C++",
        &[(
            "scope.cpp",
            r#"
class Worker { public: void hit(){} void done(){} };
class Wrong { public: void hit(){} void done(){} };
extern Worker client;
void plain(){ client.hit(); }
void alias_unknown(Wrong& replacement){ auto client = replacement; client.hit(); }
void ref_unknown(Wrong& replacement){ const auto& client = replacement; client.hit(); }
void ptr_unknown(Wrong* replacement){ auto *client = replacement; client->hit(); }
void const_unknown(Wrong& replacement){ auto const& client = replacement; client.hit(); }
void decltype_unknown(Wrong& replacement){ decltype(auto) client = replacement; client.hit(); }
void loop_unknown(Wrong *items){ for (auto& client : items) { client.hit(); } }
void typed_loop(Wrong *items){ for (Wrong& client : items) { client.hit(); } client.done(); }
void typed_condition(){ if (Wrong* client = get()) { client->hit(); } client.done(); }
void typed_lambda(){ auto consume = [](int n, const Wrong& client){ client.hit(); }; client.done(); }
void after_loop(Wrong *items){ for (auto& client : items) { } client.hit(); }
void condition_unknown(Wrong *replacement){ if (auto client = replacement) { client->hit(); } }
void lambda_unknown(){ auto consume = [](auto& client){ client.hit(); }; }
void nested(Wrong& replacement){ { auto client = replacement; client.hit(); } client.done(); }
void restored(Wrong& replacement){ { auto client = replacement; } client.hit(); }
void before(Wrong& replacement){ client.hit(); { auto client = replacement; } }
void typed(){ { Wrong client; client.hit(); } client.done(); }
void constructor(){ { auto client = Wrong{}; client.hit(); } client.done(); }
void explicit_global(Wrong& replacement){ auto client = replacement; ::client.hit(); }
void typed_sibling(){ { Wrong client; } { client.hit(); } }
void masked(){ /* auto client = replacement; */ client.hit(); }
"#,
        )],
        &[
            ("plain", "Worker.hit"),
            ("after_loop", "Worker.hit"),
            ("typed_loop", "Wrong.hit"),
            ("typed_loop", "Worker.done"),
            ("typed_condition", "Wrong.hit"),
            ("typed_condition", "Worker.done"),
            ("typed_lambda", "Wrong.hit"),
            ("typed_lambda", "Worker.done"),
            ("nested", "Worker.done"),
            ("restored", "Worker.hit"),
            ("before", "Worker.hit"),
            ("typed", "Wrong.hit"),
            ("typed", "Worker.done"),
            ("constructor", "Wrong.hit"),
            ("constructor", "Worker.done"),
            ("explicit_global", "Worker.hit"),
            ("typed_sibling", "Worker.hit"),
            ("masked", "Worker.hit"),
        ],
    );
}

#[test]
fn cpp_externs_distinguish_namespace_bindings() {
    check(
        "C++",
        &[(
            "module.cpp",
            r#"
class Worker { public: void hit(){} };
class Wrong { public: void hit(){} };
namespace A {
extern Worker client;
void first(){ client.hit(); }
}
namespace B {
extern Wrong client;
void second(){ client.hit(); }
}
namespace A {
void reopened(){ client.hit(); }
}
void outside_unknown(){ client.hit(); }
"#,
        )],
        &[
            ("A.first", "Worker.hit"),
            ("B.second", "Wrong.hit"),
            ("A.reopened", "Worker.hit"),
        ],
    );
}

#[test]
fn javascript_this_alias_uses_the_receiver_of_the_declaring_function() {
    check(
        "JavaScript",
        &[(
            "job.js",
            r#"
class Wrong { hit(){} }
class Job {
 hit(){}
 direct_unknown(){ (function(){ this.hit(); }).call(new Wrong()); }
 directArrow(){ (() => this.hit())(); }
 dynamic_unknown(){ (function(){ const that = this; that.hit(); }).call(new Wrong()); }
 nested_unknown(){ (function(){ (() => { const that = this; that.hit(); })(); }).call(new Wrong()); }
 inner_unknown(){ const that = this; (function(){ const that = this; that.hit(); }).call(new Wrong()); }
 callback_unknown(){ [1].map(function(item){ const that = this; that.hit(); }); }
 asyncArrow(){ (async () => { const that = this; that.hit(); })(); }
 arrow(){ (() => { const that = this; that.hit(); })(); }
 captured(){ const that = this; (function(){ that.hit(); }).call(new Wrong()); }
 restored(){ (function(){ const that = this; that.hit(); }).call(new Wrong()); const that = this; that.hit(); }
}
"#,
        )],
        &[
            ("Job.directArrow", "Job.hit"),
            ("Job.arrow", "Job.hit"),
            ("Job.asyncArrow", "Job.hit"),
            ("Job.captured", "Job.hit"),
            ("Job.restored", "Job.hit"),
        ],
    );
}

#[test]
fn class_field_arrows_inherit_this_but_functions_bind_their_own_receiver() {
    for (language, path) in [("JavaScript", "job.js"), ("TypeScript", "job.ts")] {
        check(
            language,
            &[(
                path,
                r#"
class Job {
 hit(){}
 static call(){}
 direct = () => { this.hit(); };
 alias = () => { const that = this; that.hit(); };
 save = () => { (() => this.hit())(); };
 static directStatic = () => { this.call(); };
 static aliasStatic = () => { const that = this; that.call(); };
 captured = () => { const that = this; (function named(){ that.hit(); })(); };
 named_unknown = function callback(){ const that = this; that.hit(); };
 dynamic_unknown = () => { (function(){ this.hit(); })(); };
 inner_unknown = () => { (function(){ const that = this; that.hit(); })(); };
}
"#,
            )],
            &[
                ("Job.direct", "Job.hit"),
                ("Job.alias", "Job.hit"),
                ("Job.save", "Job.hit"),
                ("Job.directStatic", "Job.call"),
                ("Job.aliasStatic", "Job.call"),
                ("Job.captured", "Job.hit"),
            ],
        );
    }
    check(
        "TypeScript",
        &[(
            "handler.ts",
            r#"
class Client { hit(){} }
class Job {
 private client: Client;
 public handle = () => { this.client.hit(); };
 dynamic_unknown = () => { (function(){ this.client.hit(); })(); };
 optional_unknown = () => { (function(){ this?.client.hit(); })(); };
}
"#,
        )],
        &[("Job.handle", "Client.hit")],
    );
}

#[test]
fn typescript_class_field_explicit_this_alias() {
    check(
        "TypeScript",
        &[(
            "job.ts",
            r#"
class Job {
 hit(){}
 public handle = () => { const that: this = this; that.hit(); };
}
"#,
        )],
        &[("Job.handle", "Job.hit")],
    );
}

#[test]
fn javascript_dollar_prefixes_distinguish_receiver_names() {
    check(
        "JavaScript",
        &[(
            "worker.js",
            r#"
class Worker { hit(){} }
class Wrong { hit(){} }
function run(){ const $client = new Worker(); $client.hit(); }
function plain(){ const client = new Wrong(); const $client = new Worker(); client.hit(); }
function prefixed(){ const $client = new Worker(); const client = new Wrong(); $client?.hit(); }
function missing_unknown(){ const $client = new Worker(); client.hit(); }
"#,
        )],
        &[
            ("run", "Worker.hit"),
            ("plain", "Wrong.hit"),
            ("prefixed", "Worker.hit"),
        ],
    );
}

#[test]
fn cpp_extern_scopes_apply_to_headers_and_qualified_calls() {
    check(
        "C++",
        &[
            (
                "api.hpp",
                r#"
class Worker { public: void hit(){} };
class Wrong { public: void hit(){} };
namespace A { extern Worker client; }
namespace B { extern Wrong client; }
// namespace A { extern Wrong client; }
/* namespace B { extern Worker client; } */
"#,
            ),
            (
                "app.cpp",
                r#"
#include "api.hpp"
namespace A::inner {
 void nested(){ client.hit(); }
 void explicitB(){ B::client.hit(); }
}
void explicitA(){ A :: client.hit(); }
namespace {
 extern Wrong client;
 void unnamed(){ client.hit(); }
}
"#,
            ),
        ],
        &[
            ("A.inner.nested", "Worker.hit"),
            ("A.inner.explicitB", "Wrong.hit"),
            ("explicitA", "Worker.hit"),
            ("unnamed", "Wrong.hit"),
        ],
    );
}

#[test]
fn cpp_extern_scope_budget_discards_partial_results() {
    let code = format!("class Worker {{ public: void hit(){{}} }};\nextern Worker client;\n{}{}\nvoid outside_unknown(){{ client.hit(); }}", "namespace N {".repeat(65), "}".repeat(65));
    check("C++", &[("deep.cpp", &code)], &[]);
}

#[test]
fn typescript_dollar_prefixes_are_part_of_typed_names() {
    check(
        "TypeScript",
        &[(
            "typed.ts",
            r#"
class Worker { hit(){} }
class Wrong { hit(){} }
function local(){ const $client = new Worker(); $client.hit(); }
function arg($client: Worker, client: Wrong){ $client.hit(); }
function other($client: Worker, client: Wrong){ client.hit(); }
"#,
        )],
        &[
            ("local", "Worker.hit"),
            ("arg", "Worker.hit"),
            ("other", "Wrong.hit"),
        ],
    );
}

#[test]
fn php_trait_uses_bind_at_each_declaration() {
    check_field_owners(
        "PHP",
        &[
            (
                "good.php",
                r"<?php namespace Good;
trait Actual { function hit() {} protected Client $client; }
class Client { function hit() {} }",
            ),
            (
                "bad.php",
                r"<?php namespace Bad;
trait Alias { function hit() {} protected Client $client; }
trait Actual { function hit() {} }
class Client { function hit() {} }",
            ),
            (
                "middle.php",
                r"<?php namespace Middle;
use Good\{Actual as Alias};
trait Composite { use /* declaring scope */ ALIAS; }
trait Left { use namespace\Composite; }
trait Right { use Composite; }",
            ),
            (
                "owner.php",
                r"<?php namespace App;
use Good\Actual as Alias;
class User { use Alias; }
namespace More;
use Middle as Alias;
class Base { use Alias\Left, Alias\Right; }
class Qualified { use \Good\Actual; }
namespace Bad;
class Local { use Actual; }",
            ),
            (
                "calls.php",
                r"<?php namespace Client;
use Bad\Alias;
class Child extends \More\Base {
    function property() { $this->client->hit(); }
}
function direct(\App\User $u) { $u->hit(); }
function qualified(\More\Qualified $u) { $u->hit(); }
function local(\Bad\Local $u) { $u->hit(); }
function nested(Child $u) { $u->hit(); }",
            ),
        ],
        &[
            ("direct", "good.php"),
            ("local", "bad.php"),
            ("nested", "good.php"),
            ("property", "good.php"),
            ("qualified", "good.php"),
        ],
    );
}

#[test]
fn php_incomplete_trait_compositions_never_guess_a_target() {
    check_field_owners(
        "PHP",
        &[
            (
                "bad.php",
                r"<?php namespace Bad;
trait Alias { function hit() {} }
trait Missing { function hit() {} }
trait Local { function hit() {} }
trait Impostor { function hit() {} }",
            ),
            (
                "app/dup.php",
                r"<?php namespace Dup; trait Actual { function hit() {} }",
            ),
            (
                "other/dup.php",
                r"<?php namespace DUP; trait actual { function hit() {} }",
            ),
            (
                "app/owner.php",
                r"<?php namespace App;
use Unknown\Actual as Alias;
class Absent { use Alias; }
class Foreign { use Local; }
class WrongPath { use \Other\Missing; }
class Impostor { function hit() {} }
class NotTrait { use Impostor; }
class Fallback { function hit() {} }
class Duplicate extends Fallback { use \Dup\Actual; }
trait CycleA { use CycleB; function hit() {} }
trait CycleB { use CycleA; }
class Recursive { use CycleB; }
trait Known { function hit() {} }
trait Second { function hit() {} }
class Conflict extends Fallback { use Known, Second; }
class Incomplete { use Known, Alias; }
function one(Absent $v) { $v->hit(); }
function two(Foreign $v) { $v->hit(); }
function three(WrongPath $v) { $v->hit(); }
function four(NotTrait $v) { $v->hit(); }
function five(Duplicate $v) { $v->hit(); }
function six(Recursive $v) { $v->hit(); }
function seven(Conflict $v) { $v->hit(); }
function eight(Incomplete $v) { $v->hit(); }",
            ),
        ],
        &[("eight", "app/owner.php")],
    );
}

#[test]
fn php_trait_aliases_take_precedence_before_the_next_parent() {
    check_field_owners(
        "PHP",
        &[
            (
                "trait.php",
                r"<?php namespace Good; trait Actual { function hit() {} }",
            ),
            (
                "base.php",
                r"<?php namespace App; class Base { function hit() {} }",
            ),
            (
                "owners.php",
                r"<?php namespace App;
use Good\Actual as Alias;
class User extends Base { use Alias; }
class Child extends User {}
class Own extends User { use Alias; function hit() {} }
class Plain extends Base {}
class Missing extends Base { use \Missing\Alias; }",
            ),
            (
                "caller.php",
                r"<?php namespace App;
function run(User $u) { $u->hit(); }
function derived(Child $u) { $u->hit(); }
function explicit(Own $u) { $u->hit(); }
function plain(Plain $u) { $u->hit(); }
function unresolved(Missing $u) { $u->hit(); }
class Wrapper {
    protected User $target;
    function viaProperty() { $this->target->hit(); }
}",
            ),
        ],
        &[
            ("derived", "trait.php"),
            ("explicit", "owners.php"),
            ("plain", "base.php"),
            ("run", "trait.php"),
            ("unresolved", "base.php"),
            ("viaProperty", "trait.php"),
        ],
    );
}

#[test]
fn php_vendor_traits_and_requirements_preserve_known_implementations() {
    check_field_owners(
        "PHP",
        &[
            (
                "base.php",
                r"<?php namespace App;
class BaseModel {
    protected Worker $worker;
    function hit() {}
}",
            ),
            (
                "worker.php",
                r"<?php namespace App; class Worker { function hit() {} }",
            ),
            (
                "traits.php",
                r"<?php namespace App;
trait Requirement { abstract public function hit(); }
trait Composite { use Requirement, \Vendor\Other; }",
            ),
            (
                "concrete.php",
                r"<?php namespace App; trait Concrete { function hit() {} }",
            ),
            (
                "unrelated.php",
                r"<?php namespace Other;
trait HasFactory { function hit() {} protected Worker $worker; }
class Worker { function hit() {} }",
            ),
            (
                "user.php",
                r"<?php namespace App;
use Vendor\HasFactory;
class User extends BaseModel { use HasFactory; }
class Child extends User { function property() { $this->worker->hit(); } }
class Needs extends BaseModel { use Requirement; }
class Nested extends BaseModel { use Composite; }
class Provided extends BaseModel { use Requirement, Concrete; }
abstract class NoImplementation { use Requirement; }
function userCall(User $u) { $u->hit(); }
function childCall(Child $c) { $c->hit(); }
function requirement(Needs $n) { $n->hit(); }
function nested(Nested $n) { $n->hit(); }
function provided(Provided $p) { $p->hit(); }
function absent(NoImplementation $n) { $n->hit(); }",
            ),
        ],
        &[
            ("childCall", "base.php"),
            ("nested", "base.php"),
            ("property", "worker.php"),
            ("provided", "concrete.php"),
            ("requirement", "base.php"),
            ("userCall", "base.php"),
        ],
    );
}

#[test]
fn rust_paths_into_workspace_crates_name_their_types() {
    let app = br#"
use other_crate::Widget;
use kernel::Engine;
use serde::Gear;
use twin::Cog;
pub fn imported() { Widget::new().spin(); }
pub fn qualified() { other_crate::Widget {}.spin(); }
pub fn absolute() { ::other_crate::Widget::new().spin(); }
pub fn by_lib_name() { Engine::new().run(); }
pub fn outside_crate() { Gear::new().turn(); }
pub fn twin_crate() { Cog::new().turn(); }
pub fn local_binding() { let w = Widget::new(); w.spin(); }
pub fn reexported() { kernel::Motor::new().hum(); }
"#;
    let widget = br#"
pub struct Widget {}
impl Widget { pub fn new() -> Self { Widget {} } pub fn spin(&self) {} }
pub struct Gear {}
impl Gear { pub fn new() -> Self { Gear {} } pub fn turn(&self) {} }
"#;
    let engine = br#"
pub use dependency::Motor;
pub struct Engine {}
impl Engine { pub fn new() -> Self { Engine {} } pub fn run(&self) {} }
"#;
    let cog = br#"
pub struct Cog {}
impl Cog { pub fn new() -> Self { Cog {} } pub fn turn(&self) {} }
pub struct Motor {}
impl Motor { pub fn new() -> Self { Motor {} } pub fn hum(&self) {} }
"#;
    let edges = rust_calls(&[
        (
            "Cargo.toml",
            b"[workspace]\nmembers = [\"app\", \"other\", \"core\", \"t1\", \"t2\"]\n",
        ),
        ("app/Cargo.toml", b"[package]\nname = \"app\"\n"),
        ("app/src/lib.rs", app),
        ("other/Cargo.toml", b"[package]\nname = \"other-crate\"\n"),
        ("other/src/lib.rs", widget),
        (
            "core/Cargo.toml",
            b"[package]\nname = \"engine-core\"\n[lib]\nname = \"kernel\"\n",
        ),
        ("core/src/lib.rs", engine),
        ("t1/Cargo.toml", b"[package]\nname = \"twin\"\n"),
        ("t1/src/lib.rs", cog),
        ("t2/Cargo.toml", b"[package]\nname = \"twin\"\n"),
        ("t2/src/lib.rs", b"pub fn nothing() {}\n"),
    ]);
    let to = |from: &str, method: &str| {
        calls_from(&edges, from)
            .into_iter()
            .filter(|to| to.contains(&format!(".{method}@")))
            .collect::<Vec<_>>()
    };
    for from in ["imported", "qualified", "absolute", "local_binding"] {
        assert_eq!(
            to(from, "spin"),
            ["Widget.spin@other/src/lib.rs:3"],
            "{from}"
        );
    }
    assert_eq!(to("by_lib_name", "run"), ["Engine.run@core/src/lib.rs:4"]);
    // `serde` is no package of this repository, though one declares a
    // `Gear`: certainly none of its types.
    assert_eq!(to("outside_crate", "turn"), Vec::<String>::new());
    // A re-export the tree does not follow, and a crate two packages are
    // named: it cannot decide the type, so the call is resolved by name,
    // as before it read it.
    assert_eq!(to("reexported", "hum"), ["Motor.hum@t1/src/lib.rs:5"]);
    assert_eq!(to("twin_crate", "turn"), ["Cog.turn@t1/src/lib.rs:3"]);
}

#[test]
fn rust_raw_identifiers_name_the_same_type() {
    let lib = br#"
pub struct Gear {}
impl Gear { pub fn new() -> Self { Gear {} } pub fn spin(&self) {} }
pub struct r#Cog {}
impl r#Cog { pub fn new() -> Self { r#Cog {} } pub fn turn(&self) {} }
pub fn raw_call() { r#Gear::new().spin(); }
pub fn raw_declared() { Cog::new().turn(); }
pub struct Kind {}
impl Kind { pub fn r#new() -> Self { Kind {} } pub fn r#type(&self) {} pub fn go(&self) {} }
pub fn raw_method() { Kind {}.r#type(); }
pub fn raw_function() { Kind::r#new().go(); }
"#;
    let edges = rust_calls(&[("src/lib.rs", lib)]);
    assert!(
        calls_from(&edges, "raw_method").contains(&"Kind.r#type@src/lib.rs:9".to_owned()),
        "{edges:?}"
    );
    assert!(
        calls_from(&edges, "raw_function").contains(&"Kind.go@src/lib.rs:9".to_owned()),
        "{edges:?}"
    );
    assert!(calls_from(&edges, "raw_call").contains(&"Gear.spin@src/lib.rs:3".to_owned()));
    assert!(calls_from(&edges, "raw_declared").contains(&"r#Cog.turn@src/lib.rs:5".to_owned()));
}

#[test]
fn rust_chain_facts_are_parsed_once_per_run() {
    // Every file refers to `Item` and `Error`, declared in other files and
    // under the same name in several: each file is still parsed once.
    let mut sources = vec![(
        "parsecount/Cargo.toml".to_owned(),
        "[package]\nname = \"parsecount\"\n".to_owned(),
    ), (
        "parsecount/src/item.rs".to_owned(),
        "pub struct Item {}\nimpl Item { pub fn make() -> crate::error::Error { todo!() } pub fn go(&self) {} }\n"
            .to_owned(),
    )];
    for n in 0..3 {
        sources.push((
            format!("parsecount/src/error{n}.rs"),
            "pub struct Error {}\nimpl Error { pub fn go(&self) {} }\n".to_owned(),
        ));
    }
    sources.push((
        "parsecount/src/error.rs".to_owned(),
        "pub struct Error {}\nimpl Error { pub fn go(&self) {} }\n".to_owned(),
    ));
    let mut lib = String::from("mod item; mod error; mod error0; mod error1; mod error2;\n");
    for n in 0..4 {
        lib.push_str(&format!(
            "pub fn user{n}() {{ crate::item::Item::make().go(); crate::item::Item {{}}.go(); crate::error::Error {{}}.go(); }}\n"
        ));
    }
    sources.push(("parsecount/src/lib.rs".to_owned(), lib));
    for n in 0..4 {
        sources.push((
            format!("parsecount/src/caller{n}.rs"),
            "use crate::item::Item;\npub fn call() { Item::make().go(); crate::error::Error {}.go(); }\n".to_owned(),
        ));
    }
    let borrowed: Vec<(&str, &[u8])> = sources
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_bytes()))
        .collect();
    let edges = rust_calls(&borrowed);
    assert!(
        calls_from(&edges, "user0").contains(&"Error.go@parsecount/src/error.rs:2".to_owned()),
        "{edges:?}"
    );
    let parses = crate::edges::rust_world::RUST_FACT_PARSES
        .lock()
        .unwrap()
        .clone();
    let mut counts = HashMap::new();
    for path in parses.iter().filter(|p| p.starts_with("parsecount/")) {
        *counts.entry(path.as_str()).or_insert(0) += 1;
    }
    assert!(!counts.is_empty());
    assert!(counts.values().all(|&n| n == 1), "{counts:?}");
}

#[test]
fn rust_chain_facts_that_cannot_be_parsed_in_time_report_it_and_resolve_as_before() {
    let src = format!(
        "pub struct Foo {{}}\nimpl Foo {{ pub fn new() -> Self {{ Foo {{}} }} pub fn bar(&self) {{}} }}\npub fn user() {{\n{}}}\n",
        "Foo::new().bar();\n".repeat(4000)
    );
    let mut inv = Inventory {
        key: "local/unit".into(),
        full: true,
        files: vec![File {
            path: "src/lib.rs".into(),
            language: "Rust".into(),
            content: src.into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv.scope_timeout = Some((1, "1µs".into()));
    let mut chained = 0;
    let failures = crate::edges::resolve_masked(
        &inv,
        &mut |r| {
            if r.kind == "CALLS"
                && r.from_id.ends_with(":function:user")
                && r.to_id.ends_with("Foo.bar")
            {
                chained += 1;
            }
        },
        &Default::default(),
        &Default::default(),
    );
    // Without the tree, each call is resolved by name, as before it read it.
    assert_eq!(chained, 4000);
    let failure = failures
        .iter()
        .find(|f| f.code == "E_PARSE_TIMEOUT" && f.file_path == "src/lib.rs")
        .unwrap_or_else(|| panic!("{failures:?}"));
    assert!(
        failure
            .effect_on_semantic_completeness
            .contains("Rust method calls on a struct literal or an associated call's result"),
        "{failure:?}"
    );
}

/// The methods called `name` that `from` calls, by qualified name.
fn rust_targets(sources: &[(&str, &[u8])], from: &str, name: &str) -> Vec<String> {
    let mut found: Vec<String> = rust_calls(sources)
        .into_iter()
        .filter(|(f, _)| f == from)
        .filter_map(|(_, to)| Some(to.split_once('@')?.0.to_owned()))
        .filter(|to| to.rsplit('.').next() == Some(name))
        .collect();
    found.sort();
    found
}

#[test]
fn rust_several_bounds_name_one_trait_or_none() {
    let lib = b"
pub trait Base { fn base(&self); fn next(&self); }
pub trait Store: Base { fn load(&self); }
pub trait Close: Base { fn close(&self); }
pub trait Rival { fn load(&self); }
pub struct Mem;
impl Base for Mem { fn base(&self) {} fn next(&self) {} }
impl Store for Mem { fn load(&self) {} }
impl Close for Mem { fn close(&self) {} }
pub struct Tape;
impl Base for Tape { fn base(&self) {} fn next(&self) {} }
impl Store for Tape { fn load(&self) {} }
pub fn shared_supertrait<T: Store + Close>(x: T) { x.base(); }
pub fn only_types_of_every_bound<T: Store + Close>(x: T) { x.load(); }
pub fn rivals<T: Store + Rival>(x: T) { x.load(); }
pub fn outside_name<T: Store + Iterator>(x: T) { x.next(); }
pub fn marker_beside<T: Store + Send + 'static>(x: T) { x.next(); }
pub fn defaulted<T: Store = Mem>(x: T) { x.load(); }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for (from, name, expected) in [
        ("shared_supertrait", "base", &["Base.base", "Mem.base"][..]),
        (
            "only_types_of_every_bound",
            "load",
            &["Mem.load", "Store.load"],
        ),
        ("rivals", "load", &[]),
        ("outside_name", "next", &[]),
        (
            "marker_beside",
            "next",
            &["Base.next", "Mem.next", "Tape.next"],
        ),
        (
            "defaulted",
            "load",
            &["Mem.load", "Store.load", "Tape.load"],
        ),
    ] {
        assert_eq!(rust_targets(sources, from, name), expected, "{from}");
    }
}

#[test]
fn rust_trait_implemented_too_often_keeps_only_its_own_method() {
    let source = |count: usize| {
        let mut text = String::from("pub trait T { fn go(&self); }\n");
        for i in 0..count {
            text.push_str(&format!(
                "pub struct S{i};\nimpl T for S{i} {{ fn go(&self) {{}} }}\n"
            ));
        }
        text + "pub fn run(x: &dyn T) { x.go(); }\n"
    };
    let targets = |count| {
        let text = source(count);
        rust_targets(&[("src/lib.rs", text.as_bytes())], "run", "go").len()
    };
    assert_eq!(targets(8), 9);
    assert_eq!(targets(9), 1);
}

#[test]
fn rust_impl_belongs_to_the_type_its_path_names() {
    let sources: &[(&str, &[u8])] = &[
        ("src/lib.rs", b"pub mod a; pub mod b; pub mod c; pub mod d;"),
        ("src/a.rs", b"pub struct Calls;"),
        (
            "src/c.rs",
            b"pub struct Calls;\nimpl Calls { pub fn other(&self) {} }",
        ),
        (
            "src/b.rs",
            b"use crate::a::Calls;
impl Calls { pub fn go(&self) { self.mine(); self.other(); } fn mine(&self) {} }
pub fn by_parameter(x: &Calls) { x.go(); }",
        ),
        // Re-exported under another name.
        (
            "src/d.rs",
            b"pub use crate::a::Calls as Renamed;\npub fn by_alias(x: &Renamed) { x.go(); }",
        ),
    ];
    assert_eq!(rust_targets(sources, "Calls.go", "mine"), ["Calls.mine"]);
    assert!(rust_targets(sources, "Calls.go", "other").is_empty());
    assert_eq!(rust_targets(sources, "by_parameter", "go"), ["Calls.go"]);
    assert_eq!(rust_targets(sources, "by_alias", "go"), ["Calls.go"]);
}

#[test]
fn rust_nested_function_makes_its_own_trait_calls() {
    let lib = b"
pub trait Store { fn load(&self); }
pub trait Other { fn load(&self); }
pub struct T;
impl T { pub fn load(&self) {} }
pub fn outer<T: Store>(t: T) {
    fn inner<T: Other>(t: T) { t.load(); }
    t.load();
}
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    assert_eq!(rust_targets(sources, "outer", "load"), ["Store.load"]);
    assert_eq!(rust_targets(sources, "inner", "load"), ["Other.load"]);
}

#[test]
fn rust_outside_supertrait_blocks_only_the_names_it_supplies() {
    let lib = b"
use std::fmt::Debug;
use outside::prelude::*;
pub trait Shape: Debug {
    fn len(&self) -> usize;
    fn fmt(&self);
    fn is_empty(&self) -> bool { self.fmt(); self.len() == 0 }
}
pub fn debug<T: Shape>(x: T) { x.len(); x.fmt(); }
pub fn prelude<T: Shape + Clone>(x: T) { x.len(); }
pub fn unknown<T: Shape + outside::Weird>(x: T) { x.len(); }
pub fn namesake<T: Shape + outside::Clone>(x: T) { x.len(); }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for (from, name, expected) in [
        ("Shape.is_empty", "len", &["Shape.len"][..]),
        ("Shape.is_empty", "fmt", &["Shape.fmt"]),
        ("debug", "len", &["Shape.len"]),
        ("debug", "fmt", &[]),
        ("prelude", "len", &["Shape.len"]),
        ("unknown", "len", &[]),
        ("namesake", "len", &[]),
    ] {
        assert_eq!(rust_targets(sources, from, name), expected, "{from} {name}");
    }
}

#[test]
fn rust_range_takes_a_slice_and_not_an_element() {
    let lib = b"
pub trait Tr { fn len(&self) -> usize; }
pub struct Own;
impl Own { pub fn get(&self, r: std::ops::Range<usize>) -> Box<dyn Tr> { todo!() } }
pub fn one(v: Vec<Box<dyn Tr>>) { v.get(0).unwrap().len(); }
pub fn slice(v: Vec<Box<dyn Tr>>) { v.get(1..).unwrap().len(); }
pub fn whole(v: &Vec<Box<dyn Tr>>) { v.get(..).unwrap().len(); }
pub fn wrapped(v: Vec<Box<dyn Tr>>) { v.get_mut((0..2)).unwrap().len(); }
pub fn index(v: Vec<Box<dyn Tr>>) { v[(0..2)].len(); }
pub fn element(v: Vec<Box<dyn Tr>>) { v.get(1..).unwrap()[0].len(); }
pub fn first(v: Vec<Box<dyn Tr>>) { v.get(1..).unwrap().first().unwrap().len(); }
pub fn bound(v: Vec<Box<dyn Tr>>) { if let Some(s) = v.get(..2) { s.len(); } }
pub fn round(v: Vec<Box<dyn Tr>>) { for x in v.get(..2).unwrap() { x.len(); } }
pub fn own(o: Own) { o.get(0..2).len(); }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for (from, expected) in [
        ("one", &["Tr.len"][..]),
        ("slice", &[]),
        ("whole", &[]),
        ("wrapped", &[]),
        ("index", &[]),
        ("element", &["Tr.len"]),
        ("first", &["Tr.len"]),
        ("bound", &[]),
        ("round", &["Tr.len"]),
        ("own", &["Tr.len"]),
    ] {
        assert_eq!(rust_targets(sources, from, "len"), expected, "{from}");
    }
}

#[test]
fn rust_macro_tokens_that_bind_the_name_hide_the_outer_value() {
    for (tokens, expected) in [
        ("x.load()", 1),
        ("v.iter().any(|y| x.load())", 1),
        ("a | b == x.load()", 1),
        ("match v { 1 | 2 => x.load(), _ => false }", 1),
        ("match v { y if x.load() => true, _ => false }", 1),
        ("v.iter().any(|x| x.load())", 0),
        ("v.iter().any(|(i, x)| x.load())", 0),
        ("v.iter().any(move |x: &Item| x.load())", 0),
        ("match v { Some(x) => x.load(), None => false }", 0),
        ("match v { None => false, Item { x, .. } => x.load() }", 0),
        ("matches!(v, Some(x) if x.load())", 0),
        ("{ let Some(x) = v else { return }; x.load() }", 0),
        ("{ for x in v { x.load(); } true }", 0),
        ("{ fn f(x: Item) { x.load(); } true }", 0),
    ] {
        let lib = format!(
            "pub trait Store {{ fn load(&self) -> bool; }}
pub fn run(x: &dyn Store, v: Items) {{ assert!({tokens}); }}"
        );
        let found = rust_targets(&[("src/lib.rs", lib.as_bytes())], "run", "load");
        assert_eq!(found.len(), expected, "{tokens}");
    }
}

#[test]
fn rust_unplaced_trait_leaves_the_call_to_the_name() {
    // No crate root leads to these files, so the glob import names nothing.
    let sources: &[(&str, &[u8])] = &[
        ("shared/num.rs", b"pub trait Cast { fn as_cast(n: u8) -> Self; }\npub trait Float: Cast {}\n"),
        ("shared/alg.rs", b"use super::num::*;\nuse super::other::*;\npub fn fast<F: Float>(n: u8) -> F {\n    F::as_cast(n)\n}\n"),
    ];
    assert_eq!(rust_targets(sources, "fast", "as_cast"), ["Cast.as_cast"]);
}

#[test]
fn rust_function_calls_the_functions_nested_in_it() {
    let lib = b"
use std::fmt;
pub fn helper(x: u8) {}
pub fn called() {
    fn helper(x: u8) {}
    helper(1);
}
pub fn turbofish() {
    fn helper<T>(x: T) {}
    helper::<u8>(1);
}
pub fn passed(v: Vec<u8>) {
    fn helper(x: u8) {}
    v.into_iter().for_each(helper);
}
pub fn only_declared(helper: u8) {
    fn helper(x: u8) { helper(x) }
}
pub fn another(x: Other) {
    fn helper(x: u8) {}
    x.helper(1);
    other::helper(1);
}
pub fn beside_a_module() -> fmt::Result {
    fn fmt(x: u8) {}
    fmt::write(1)
}
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let called = |from: &str| calls.iter().filter(|(f, _)| f == from).count();
    for (from, expected) in [
        ("called", 1),
        ("turbofish", 1),
        ("passed", 1),
        ("only_declared", 0),
        ("another", 0),
        ("beside_a_module", 0),
    ] {
        assert_eq!(called(from), expected, "{from}: {calls:?}");
    }
}

#[test]
fn rust_hostile_traits_and_types_stay_bounded() {
    let mut text = String::new();
    // Supertraits in a circle.
    for i in 0..40 {
        let next = (i + 1) % 40;
        text.push_str(&format!("pub trait C{i}: C{next} {{ fn c{i}(&self); }}\n"));
    }
    text.push_str("pub fn circle(x: &dyn C0) { x.c39(); x.missing(); }\n");
    // More supertraits than are followed.
    text.push_str("pub trait D0 { fn deep(&self); }\n");
    for i in 1..1000 {
        text.push_str(&format!("pub trait D{i}: D{} {{}}\n", i - 1));
    }
    text.push_str("pub fn near(x: &dyn D9) { x.deep(); }\n");
    text.push_str("pub fn far(x: &dyn D999) { x.deep(); }\n");
    // A type that doubles at each call.
    text.push_str("pub struct P<A, B> { a: A, b: B }\nimpl<A, B> P<A, B> {\n");
    text.push_str("pub fn dup(self) -> P<P<A, B>, P<A, B>> { todo!() }\npub fn go(&self) {}\n}\n");
    text.push_str("pub fn grow(p: P<u8, u8>) {\n");
    for _ in 0..40 {
        text.push_str("let p = p.dup().dup().dup().dup().dup().dup();\n");
    }
    text.push_str("p.go();\n}\n");
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", text.as_bytes())];
    assert_eq!(rust_targets(sources, "circle", "c39"), ["C39.c39"]);
    assert_eq!(rust_targets(sources, "near", "deep"), ["D0.deep"]);
    assert!(rust_targets(sources, "far", "deep").is_empty());
}

#[test]
fn rust_nested_functions_are_called_only_where_their_name_is_theirs() {
    let lib = b"
pub fn helper(x: u8) {}
pub fn closure() {
    fn helper(x: u8) {}
    let helper = |x: u8| {};
    helper(1);
}
pub fn before_the_let() {
    fn helper(x: u8) {}
    helper(1);
    let helper = |x: u8| {};
}
pub fn after_an_inner_let() {
    fn helper(x: u8) {}
    { let helper = |x: u8| {}; helper(1); }
    if true {
        helper(1);
    }
}
pub fn in_an_inner_block(helper: fn(u8)) {
    {
        fn helper(x: u8) {}
        helper(1);
    }
}
pub fn parameter(helper: fn(u8)) {
    { fn helper(x: u8) {} }
    helper(1);
}
pub fn outside_the_block() {
    { fn helper(x: u8) {} }
    helper(1);
}
pub fn arm(o: Option<fn(u8)>) {
    fn helper(x: u8) {}
    match o { Some(helper) => helper(1), None => {} }
}
pub fn guard(o: Option<u8>) {
    fn helper(x: u8) -> bool { true }
    match o { _ if helper(1) => {}, _ => {} }
}
pub fn if_let(o: Option<fn(u8)>) {
    fn helper(x: u8) {}
    if let Some(helper) = o { helper(1) }
}
pub fn if_let_else(o: Option<fn(u8)>) {
    fn helper(x: u8) {}
    if let Some(helper) = o {} else { helper(1) }
}
pub fn looped(o: Vec<(u8, fn(u8))>) {
    fn helper(x: u8) {}
    for (i, helper) in o { helper(1) }
}
pub fn closure_parameter() {
    fn helper(x: u8) {}
    let f = |a: u8, helper: fn(u8)| helper(a);
}
pub fn imported() {
    fn helper(x: u8) {}
    { use crate::other::helper; helper(1); }
}
pub fn macro_tokens() {
    fn helper(x: u8) {}
    assert!({ let helper = |x: u8| true; helper(1) });
}
pub fn read_macro() {
    fn helper(x: u8) -> bool { true }
    assert!(helper(1));
}
pub fn two_blocks() {
    fn helper(x: u8) {}
    {
        fn helper(x: u16) {}
        helper(2);
    }
    helper(1);
}
pub fn selected() {
    async fn helper(x: u8) {}
    tokio::select!(_ = helper(1) => {}, other = foo() => {});
}
pub fn foreign_items() {
    extern \"C\" { fn helper(x: u8); }
    helper(1);
}
pub fn variants() {
    #[cfg(unix)]
    fn helper(x: u8) {}
    #[cfg(windows)]
    fn helper(x: u8) {}
    helper(1);
}
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    for (from, lines) in [
        ("closure", &[][..]),
        ("before_the_let", &["9"]),
        ("after_an_inner_let", &["14"]),
        ("in_an_inner_block", &["22"]),
        ("parameter", &[]),
        ("outside_the_block", &["2"]),
        ("arm", &[]),
        ("guard", &["39"]),
        ("if_let", &[]),
        ("if_let_else", &["47"]),
        ("looped", &[]),
        ("closure_parameter", &[]),
        ("imported", &[]),
        ("macro_tokens", &[]),
        ("read_macro", &["67"]),
        ("two_blocks", &["71", "73"]),
        ("selected", &["79"]),
        ("foreign_items", &["83"]),
        ("variants", &[]),
    ] {
        let of = calls.iter().filter(|(f, _)| f == from);
        let mut found: Vec<&str> = of
            .filter_map(|(_, to)| Some(to.rsplit_once(':')?.1))
            .collect();
        found.sort_unstable();
        assert_eq!(found, lines, "{from}: {calls:?}");
    }
}

#[test]
fn rust_dereferenced_pointer_with_its_own_method_is_left_open() {
    let lib = b"
use std::sync::Arc;
pub trait Tr { fn go(&self); }
pub struct Foo;
pub struct Bar;
impl Tr for Foo { fn go(&self) {} }
impl Tr for Arc<Foo> { fn go(&self) {} }
impl Tr for Bar { fn go(&self) {} }
pub fn plain(x: Arc<Foo>) { x.go() }
pub fn dereferenced(x: Arc<Foo>) { (*x).go() }
pub fn borrowed(x: Arc<Foo>) { let y = &*x; y.go() }
pub fn other(x: Arc<Bar>) { (*x).go() }
pub fn path(x: Arc<Foo>) { Tr::go(&x) }
pub fn path_dereferenced(x: Arc<Foo>) { Tr::go(&*x) }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    assert_eq!(rust_targets(sources, "plain", "go"), ["Arc.go"]);
    assert!(rust_targets(sources, "dereferenced", "go").is_empty());
    assert!(rust_targets(sources, "borrowed", "go").is_empty());
    assert_eq!(rust_targets(sources, "other", "go"), ["Bar.go"]);
    assert_eq!(rust_targets(sources, "path", "go"), ["Arc.go", "Tr.go"]);
    assert_eq!(rust_targets(sources, "path_dereferenced", "go"), ["Tr.go"]);
}

#[test]
fn rust_pointer_with_its_own_method_comes_before_the_bounds_it_holds() {
    let lib = b"
use std::rc::Rc;
use std::sync::Arc;
pub trait Tr { fn go(&self); }
pub trait Sub: Tr { fn sub(&self); }
pub trait Other { fn other(&self); }
pub struct Foo;
impl Tr for Foo { fn go(&self) {} }
impl<T: Tr + ?Sized> Tr for Rc<T> { fn go(&self) { (**self).go() } }
impl<T: Tr> Tr for Arc<T> { fn go(&self) { self.as_ref().go() } }
impl Tr for Box<dyn Tr> { fn go(&self) { (**self).go() } }
impl<T: Other> Tr for std::pin::Pin<T> { fn go(&self) {} }
pub fn generic<T: Tr>(x: Rc<T>) { x.go() }
pub fn by_super<T: Sub>(x: Rc<T>) { x.go() }
pub fn erased(x: Rc<dyn Tr>) { x.go() }
pub fn cloned<T: Tr>(x: Rc<T>) { x.clone().go() }
pub fn sized<T: Tr>(x: Arc<T>) { x.go() }
pub fn not_sized(x: Arc<dyn Tr>) { x.go() }
pub fn boxed(x: Box<dyn Tr>) { x.go() }
pub fn sent(x: Box<dyn Tr + Send>) { x.go() }
pub fn boxed_generic<T: Tr>(x: Box<T>) { x.go() }
pub fn unmet<T: Tr>(x: std::pin::Pin<T>) { x.go() }
pub fn dereferenced<T: Tr>(x: Rc<T>) { (*x).go() }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    let all = &["Arc.go", "Box.go", "Foo.go", "Pin.go", "Rc.go", "Tr.go"][..];
    let without = |own: &str| -> Vec<&str> {
        let others = all.iter().filter(|name| **name != own);
        others.copied().collect()
    };
    for (from, expected) in [
        ("generic", vec!["Rc.go"]),
        ("by_super", vec!["Rc.go"]),
        ("erased", vec!["Rc.go"]),
        ("cloned", vec!["Rc.go"]),
        ("sized", vec!["Arc.go"]),
        ("not_sized", all.to_vec()),
        ("boxed", vec!["Box.go"]),
        ("sent", all.to_vec()),
        ("boxed_generic", all.to_vec()),
        ("unmet", all.to_vec()),
        ("dereferenced", all.to_vec()),
        ("Rc.go", without("Rc.go")),
        ("Arc.go", without("Arc.go")),
        ("Box.go", without("Box.go")),
    ] {
        assert_eq!(rust_targets(sources, from, "go"), expected, "{from}");
    }

    let lib = "use std::rc::Rc;
trait Act<U: ?Sized> { fn act(&self); }
impl<T: Act<U> /* ?Sized */, U: ?Sized> Act<U> for Rc<T> { fn act(&self) {} }
fn run(x: Rc<dyn Act<str>>) { x.act(); }";
    assert_eq!(rust_lines(lib, "run"), [2, 3]);
    let relaxed = lib.replace("for Rc<T>", "for Rc<T> where T: ? Sized");
    assert_eq!(rust_lines(&relaxed, "run"), [3]);
}

#[test]
fn rust_receivers_decide_between_an_own_method_and_a_traits() {
    let lib = b"
pub trait Tr { fn run(&self); fn stop(&self); fn wait(&self) {} fn both(&self); fn poll(self: Pin<&mut Self>) {} }
pub struct Foo;
impl Foo {
    pub fn run(&mut self) {}
    pub fn stop() {}
    pub fn wait() {}
    pub fn both(&self) {}
    pub fn poll(&mut self) {}
}
impl Tr for Foo { fn run(&self) {} fn stop(&self) {} fn both(&self) {} }
pub fn run(mut x: Foo) { x.run() }
pub fn stop(x: Foo) { x.stop() }
pub fn wait(x: Foo) { x.wait() }
pub fn both(x: Foo) { x.both() }
pub fn poll(mut x: Foo) { x.poll() }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let called = |from: &str| -> Vec<&str> {
        let of = calls.iter().filter(|(f, _)| f == from);
        of.map(|(_, to)| to.as_str()).collect()
    };
    // `&self` of the trait comes before `&mut self`, unless `x` is a `&mut`.
    assert!(called("run").is_empty(), "{calls:?}");
    assert_eq!(called("stop"), ["Foo.stop@src/lib.rs:11"]);
    assert_eq!(called("wait"), ["Tr.wait@src/lib.rs:2"]);
    assert_eq!(called("both"), ["Foo.both@src/lib.rs:8"]);
    assert_eq!(called("poll"), ["Foo.poll@src/lib.rs:9"]);
}

#[test]
fn rust_path_calls_on_a_type_past_the_cap_name_the_trait_alone() {
    let targets = |n: usize| {
        let mut text =
            String::from("pub trait Conv<T> { fn conv(&self, t: T); }\npub struct Foo;\n");
        for i in 0..n {
            text.push_str(&format!(
                "pub struct A{i};\nimpl Conv<A{i}> for Foo {{ fn conv(&self, t: A{i}) {{}} }}\n"
            ));
        }
        text.push_str("pub fn user(x: &Foo) { Conv::conv(x, todo!()) }\n");
        let calls = rust_calls(&[("src/lib.rs", text.as_bytes())]);
        calls.iter().filter(|(from, _)| from == "user").count()
    };
    assert_eq!(targets(8), 9);
    assert_eq!(targets(9), 1);
}

#[test]
fn rust_files_the_owners_pass_cannot_parse_are_reported_once() {
    let big = "Foo::new().bar();\n".repeat(4000);
    let file = |path: &str, text: String| File {
        path: path.into(),
        language: "Rust".into(),
        content: text.into_bytes(),
        ..Default::default()
    };
    for full in [true, false] {
        let mut inv = Inventory {
            key: "local/unit".into(),
            full,
            files: vec![
                file("src/a.rs", "pub struct Foo;\n".into()),
                file("src/b.rs", "pub struct Foo;\n".into()),
                file(
                    "src/lib.rs",
                    format!(
                        "mod a; mod b;\nimpl crate::a::Foo {{ pub fn bar(&self) {{}} }}\npub fn user() {{\n{big}}}\n"
                    ),
                ),
            ],
            ..Default::default()
        };
        crate::populate(&mut inv);
        inv.scope_timeout = Some((1, "1us".into()));
        let rust = crate::symbols::structural(&mut inv, &mut |_| {});
        let failures = crate::edges::resolve_masked_with_sites(
            &inv,
            &mut |_| {},
            &Default::default(),
            &Default::default(),
            None,
            rust,
        );
        let of = failures.iter().filter(|f| f.file_path == "src/lib.rs");
        let codes: Vec<_> = of.map(|f| f.code.as_str()).collect();
        assert_eq!(codes, ["E_PARSE_TIMEOUT"], "full: {full}, {failures:?}");
    }
}

#[test]
fn rust_method_result_is_not_that_of_an_associated_function() {
    let lib = b"
pub trait A { fn hit(&self); }
pub trait B { fn hit(&self); }
pub struct InA;
impl A for InA { fn hit(&self) {} }
pub struct InB;
impl B for InB { fn hit(&self) {} }
pub trait Get { fn get(&self) -> Box<dyn B>; }
pub struct Foo;
impl Foo { pub fn get() -> Box<dyn A> { todo!() } }
impl Get for Foo { fn get(&self) -> Box<dyn B> { todo!() } }
pub fn method(x: &Foo) { x.get().hit(); }
pub fn bound(x: &Foo) { let y = x.get(); y.hit(); }
pub fn path() { Foo::get().hit(); }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for (from, expected) in [
        ("method", ["B.hit", "InB.hit"]),
        ("bound", ["B.hit", "InB.hit"]),
        ("path", ["A.hit", "InA.hit"]),
    ] {
        assert_eq!(rust_targets(sources, from, "hit"), expected, "{from}");
    }
}

#[test]
fn rust_trait_path_arguments_pick_the_implementation() {
    let lib = b"
pub struct A;
pub struct B;
pub trait Handler<T> { fn handle(&self, t: T); }
pub trait Sub: Handler<A> {}
pub struct Foo;
impl Handler<A> for Foo { fn handle(&self, t: A) {} }
impl Handler<B> for Foo { fn handle(&self, t: B) {} }
impl Handler<u8> for Foo { fn handle(&self, t: u8) {} }
impl Sub for Foo {}
pub fn named(foo: Foo) { Handler::<A>::handle(&foo, A); }
pub fn primitive(foo: Foo) { Handler::<u8>::handle(&foo, 1); }
pub fn module_path(foo: Foo) { crate::Handler::<B>::handle(&foo, B); }
pub fn supertrait(foo: Foo) { Sub::handle(&foo, A); }
pub fn unknown_value() { Handler::<B>::handle(make(), B); }
pub fn inferred(foo: Foo) { Handler::<_>::handle(&foo, A); }
pub fn unwritten(foo: Foo) { Handler::handle(&foo, A); }
pub fn parameter<T>(foo: Foo, t: T) { Handler::<T>::handle(&foo, t); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    for (from, lines) in [
        ("named", &["4", "7"][..]),
        ("primitive", &["4", "9"]),
        ("module_path", &["4", "8"]),
        ("supertrait", &["4", "7"]),
        ("unknown_value", &["4", "8"]),
        ("inferred", &["4", "7", "8", "9"]),
        ("unwritten", &["4", "7", "8", "9"]),
        ("parameter", &["4", "7", "8", "9"]),
    ] {
        let of = calls.iter().filter(|(f, _)| f == from);
        let mut found: Vec<&str> = of
            .filter(|(_, to)| to.contains(".handle"))
            .filter_map(|(_, to)| Some(to.rsplit_once(':')?.1))
            .collect();
        found.sort_unstable();
        assert_eq!(found, lines, "{from}: {calls:?}");
    }
}

#[test]
fn rust_import_beside_a_nested_namesake_keeps_its_call() {
    let sources: &[(&str, &[u8])] = &[
        ("src/util.rs", b"pub fn helper() {}\npub fn original() {}"),
        (
            "src/lib.rs",
            b"pub mod util;
use crate::util::helper;
use crate::util::original as renamed;
use outside::foreign;
pub fn both() { { fn helper() {} helper(); } helper(); }
pub fn imported() { { fn helper() {} } helper(); }
pub fn nested() { { fn helper() {} helper(); } }
pub fn alias() { { fn renamed() {} } renamed(); }
pub fn external() { { fn foreign() {} } foreign(); }
",
        ),
    ];
    let calls = rust_calls(sources);
    let of = |from: &str| {
        let of = calls.iter().filter(|(f, _)| f == from);
        let mut found: Vec<&str> = of.map(|(_, to)| to.as_str()).collect();
        found.sort_unstable();
        found
    };
    assert_eq!(of("imported"), ["helper@src/util.rs:1"]);
    assert_eq!(of("alias"), ["original@src/util.rs:2"]);
    assert_eq!(of("both").len(), 2, "{calls:?}");
    assert!(of("both").contains(&"helper@src/util.rs:1"), "{calls:?}");
    assert_eq!(of("nested").len(), 1, "{calls:?}");
    assert!(!of("nested").contains(&"helper@src/util.rs:1"), "{calls:?}");
    assert!(
        of("external").iter().all(|to| to.contains("outside")),
        "{calls:?}"
    );
}

/// The lines of `src/lib.rs` whose methods `from` calls.
fn rust_lines(lib: &str, from: &str) -> Vec<usize> {
    let mut found: Vec<usize> = rust_calls(&[("src/lib.rs", lib.as_bytes())])
        .into_iter()
        .filter(|(f, _)| f == from)
        .filter_map(|(_, to)| to.rsplit_once(':')?.1.parse().ok())
        .collect();
    found.sort_unstable();
    found
}

#[test]
fn rust_impl_follows_a_module_imported_under_another_name() {
    let real = "pub struct Store;\nimpl Store { pub fn own(&self) {} }";
    let user = "use crate::exports::api::Store;\npub fn run(x: &Store) { x.own(); }";
    let sources: &[(&str, &[u8])] = &[
        (
            "src/lib.rs",
            b"pub mod exports; pub mod other; pub mod real; pub mod user;",
        ),
        ("src/exports.rs", b"pub use crate::real as api;"),
        (
            "src/other.rs",
            b"pub struct Store;\nimpl Store { pub fn own(&self) {} }",
        ),
        ("src/real.rs", real.as_bytes()),
        ("src/user.rs", user.as_bytes()),
    ];
    let calls = rust_calls(sources);
    let found: Vec<_> = calls
        .iter()
        .filter(|c| c.0 == "run")
        .map(|c| &c.1)
        .collect();
    assert_eq!(found, ["Store.own@src/real.rs:2"]);
}

#[test]
fn rust_impl_through_a_module_reexport_belongs_to_the_file_it_is_in() {
    let lib = b"pub mod exports;
pub mod other;
impl crate::exports::api::Store { pub fn load(&self) { self.next(); } pub fn next(&self) {} }
pub mod real { pub struct Store; }
pub fn run(x: &real::Store) { x.load(); }
";
    let sources: &[(&str, &[u8])] = &[
        ("src/lib.rs", lib),
        ("src/exports.rs", b"pub use crate::real as api;"),
        (
            "src/other.rs",
            b"pub struct Store;\npub fn wrong(x: &Store) { x.load(); }",
        ),
    ];
    assert_eq!(rust_targets(sources, "Store.load", "next"), ["Store.next"]);
    assert_eq!(rust_targets(sources, "run", "load"), ["Store.load"]);
    assert!(rust_targets(sources, "wrong", "load").is_empty());
}

#[test]
fn rust_argument_of_a_trait_function_without_self_is_no_receiver() {
    let lib = "struct Seed;
struct Product;
trait Build { fn build(seed: &Seed) -> Self; fn used(&self); }
impl Build for Seed { fn build(_: &Seed) -> Self { Seed }
fn used(&self) {} }
impl Build for Product { fn build(_: &Seed) -> Self { Product }
fn used(&self) {} }
fn run(seed: &Seed) -> Product { Build::build(seed) }
fn receiver(seed: &Seed) { Build::used(seed) }
";
    assert_eq!(rust_lines(lib, "run"), [3, 4, 6]);
    assert_eq!(rust_lines(lib, "receiver"), [3, 5]);
    // `Self` under another name than `self`.
    let lib = lib.replace("&self", "this: *const Self");
    assert_eq!(rust_lines(&lib, "receiver"), [3, 5]);
}

#[test]
fn rust_own_methods_of_two_instantiations_are_told_apart() {
    let lib = "struct A;
struct Store<T>(T);
struct Holder<T> { item: T }
impl Store<u8> { fn load(&self) {} }
impl Store<u16> { fn load(&self) {} }
impl Store<A> { fn load(&self) {} }
impl<T> Store<Vec<T>> { fn load(&self) {} }
fn first(h: Holder<Store<u8>>) { h.item.load(); }
fn second(h: Holder<Store<u16>>) { h.item.load(); }
fn named(h: Holder<Store<A>>) { h.item.load(); }
fn unknown<T>(h: Holder<Store<T>>) { h.item.load(); }
struct Plain;
#[cfg(unix)]
impl Plain { fn go(&self) {} }
#[cfg(windows)]
impl Plain { fn go(&self) {} }
fn variants(h: Holder<Plain>) { h.item.go(); }
fn vector(h: Holder<Store<Vec<u8>>>) { h.item.load(); }
fn other(h: Holder<Store<Option<u8>>>) { h.item.load(); }
";
    assert_eq!(rust_lines(lib, "first"), [4]);
    assert_eq!(rust_lines(lib, "second"), [5]);
    assert_eq!(rust_lines(lib, "named"), [6]);
    assert_eq!(rust_lines(lib, "vector"), [7]);
    assert!(rust_lines(lib, "other").is_empty());
    assert!(rust_lines(lib, "unknown").is_empty());
    assert_eq!(rust_lines(lib, "variants"), [14]);
}

#[test]
fn rust_nested_arguments_share_bindings_and_check_every_constraint() {
    let lib = "struct Pair<T,U>(T,U);
#[derive(Clone)] struct Good;
struct Bad;
trait Allowed {}
impl Allowed for Good {}
impl<T: Clone + Allowed> Pair<Vec<T>,T> { fn read(&self) {} }
fn same(x: &Pair<Vec<Good>,Good>) { x.read(); }
fn different(x: &Pair<Vec<Good>,Bad>) { x.read(); }
fn denied(x: &Pair<Vec<Bad>,Bad>) { x.read(); }
fn wrong_holder(x: &Pair<std::collections::VecDeque<Good>,Good>) { x.read(); }
";
    assert_eq!(rust_lines(lib, "same"), [6]);
    for caller in ["different", "denied", "wrong_holder"] {
        assert!(rust_lines(lib, caller).is_empty(), "{caller}");
    }
}

#[test]
fn rust_generic_defaults_and_external_bounds_keep_unique_targets() {
    let lib = "struct Store<T = u8>(T);
trait Save { fn save(&self) {} fn make() {} }
impl<T> Save for Store<T> {}
impl Store { fn byte(&self) {} }
impl<T> Store<T> { fn load(&self) {} }
impl<T: Clone> Store<T> { fn dup(&self) {} }
fn omitted(x: &Store) { x.load(); }
fn explicit(x: &Store<u8>) { x.byte(); }
fn wrong(x: &Store<u16>) { x.byte(); }
fn outside(x: &Store<u32>) { x.dup(); }
fn borrowed(x: &Store<&str>) { x.dup(); }
fn source() -> Store<u32> { loop {} }
fn result() { source().save(); }
fn path() { Store::make(); }
";
    assert_eq!(rust_lines(lib, "omitted"), [5]);
    assert_eq!(rust_lines(lib, "explicit"), [4]);
    assert!(rust_lines(lib, "wrong").is_empty());
    assert_eq!(rust_lines(lib, "outside"), [6]);
    assert_eq!(rust_lines(lib, "borrowed"), [6]);
    assert_eq!(rust_lines(lib, "result"), [2, 12]);
    assert_eq!(rust_lines(lib, "path"), [2]);
}

#[test]
fn rust_an_external_bound_cannot_decide_between_methods() {
    let lib = "struct Store<T>(T);
trait Save { fn save(&self) {} }
impl<T> Save for Store<T> {}
impl<T: Remote> Store<T> { fn save(&self) {} }
fn unknown(x: &Store<u32>) { x.save(); }
";
    assert!(rust_lines(lib, "unknown").is_empty());
    let lib = "struct Store<T>(T);
trait Save { fn save(&self) {} }
impl<T> Save for Store<T> {}
fn make() -> Store<u32> { loop {} }
fn shadow(make: fn() -> u8) { make().save(); }
";
    assert!(!rust_lines(lib, "shadow").contains(&2));
}

#[test]
fn rust_implementations_meet_the_arguments_of_every_bound() {
    let lib = "trait Load { fn load(&self); }
trait Mode<T> {}
struct A;
struct B;
impl Load for A { fn load(&self) {} }
impl Load for B { fn load(&self) {} }
impl Mode<A> for A {}
impl Mode<B> for B {}
fn run<T: Load + Mode<A>>(x: T) { x.load(); }
fn open<T: Load + Mode<U>, U>(x: T) { x.load(); }
";
    assert_eq!(rust_lines(lib, "run"), [1, 5]);
    assert_eq!(rust_lines(lib, "open"), [1, 5, 6]);
    let lib = lib
        .replace("Mode<A>", "Mode<u8>")
        .replace("Mode<B>", "Mode<u16>");
    assert_eq!(rust_lines(&lib, "run"), [1, 5]);
}

#[test]
fn rust_pointer_answers_only_its_own_methods() {
    let lib = "use std::{pin::Pin, sync::Arc};
trait Store { fn get_mut(&mut self); fn clone(&self); }
struct Mem;
impl Store for Mem { fn get_mut(&mut self) {}
fn clone(&self) {} }
fn boxed(mut x: Box<dyn Store>) { x.get_mut(); }
fn shared(x: Arc<Mem>) { x.get_mut(); }
fn pinned(x: Pin<&mut dyn Store>) { x.get_mut(); }
fn cloned(x: Arc<dyn Store>) { x.clone(); }
";
    assert_eq!(rust_lines(lib, "boxed"), [2, 4]);
    assert_eq!(rust_lines(lib, "shared"), [4]);
    assert!(rust_lines(lib, "pinned").is_empty());
    assert!(rust_lines(lib, "cloned").is_empty());
}

#[test]
fn rust_nested_function_is_passed_on_only_as_an_argument() {
    for (body, expected) in [
        ("let _pair = (helper, 0);", 0),
        ("let _pair = (0, helper);", 0),
        ("let _all = [first, helper, first];", 0),
        ("return (helper, 0);", 0),
        ("match x { _ => (helper, 0) };", 0),
        ("apply((helper, 0));", 0),
        ("apply(helper, 0);", 1),
        ("apply::<u8>(0, helper);", 1),
        ("x.map((0, 1), helper);", 1),
        ("(helper(), 0);", 1),
    ] {
        let lib = format!("fn run(x: X) {{\nfn helper() {{}}\n{body}\n}}\n");
        assert_eq!(rust_lines(&lib, "run").len(), expected, "{body}");
    }
}

#[test]
fn rust_supertrait_arguments_follow_each_path() {
    let lib = "struct A;
struct B;
trait Base<T> { fn hit(&self); }
trait Mid<X, Y> where Self: Base<Y> {}
trait Sub<T>: Mid<A, T> {}
struct Item;
impl Base<A> for Item { fn hit(&self) {} }
impl Base<B> for Item { fn hit(&self) {} }
impl Mid<A, B> for Item {}
impl Sub<B> for Item {}
fn object(x: &dyn Sub<B>) { x.hit(); }
fn bounded<T: Sub<B>>(x: &T) { x.hit(); }";
    assert_eq!(rust_lines(lib, "object"), [3, 8]);
    assert_eq!(rust_lines(lib, "bounded"), [3, 8]);
}

#[test]
fn rust_inherent_object_methods_require_the_same_auto_traits() {
    let lib = "trait Tr { fn hit(&self); }
struct Value;
impl Tr for Value { fn hit(&self) {} }
impl dyn Tr + Send {
    fn hit(&self) {}
    fn own(&self) {}
}
fn plain(x: &dyn Tr) { x.hit(); }
fn send(x: &(dyn Tr + Send + 'static)) { x.own(); }";
    assert_eq!(rust_lines(lib, "plain"), [1, 3]);
    assert_eq!(rust_lines(lib, "send"), [6]);
    assert!(rust_lines(&lib.replace("x.own()", "x.hit()"), "send").is_empty());
}

#[test]
fn rust_dot_requires_a_receiver_and_every_bound() {
    let lib = "trait Source { fn get(&self); }
trait Factory { fn get(); }
trait Seal {}
struct Value;
impl Source for Value { fn get(&self) {} }
impl Factory for Value { fn get() {} }
fn dotted<T: Source + Factory>(x: T) { x.get() }
fn sealed<T: Source + Seal>(x: T) { x.get() }
fn named<T: Factory>() { T::get() }
fn ambiguous<T: Source + Factory>() { T::get() }";
    assert_eq!(rust_lines(lib, "dotted"), [1, 5]);
    assert_eq!(rust_lines(lib, "sealed"), [1]);
    assert_eq!(rust_lines(lib, "named"), [2, 6]);
    assert!(rust_lines(lib, "ambiguous").is_empty());
}

#[test]
fn rust_nested_direct_calls_belong_to_their_innermost_function() {
    let lib = "fn destination() {}
fn entry() {
    fn/*local*/first() { second() }
    fn
    second() { destination() }
    first()
}";
    assert_eq!(rust_lines(lib, "entry"), [3]);
    assert_eq!(rust_lines(lib, "first"), [4]);
    assert_eq!(rust_lines(lib, "second"), [1]);
}

#[test]
fn rust_method_argument_selects_one_of_two_required_specializations() {
    let lib = "struct A;
struct B;
struct One;
struct Both;
trait Handle<T> { fn turn(&self, t: T); fn read(&self); }
impl Handle<A> for One { fn turn(&self, _: A) {} fn read(&self) {} }
impl Handle<A> for Both { fn turn(&self, _: A) {} fn read(&self) {} }
impl Handle<B> for Both { fn turn(&self, _: B) {} fn read(&self) {} }
fn by_unit<T: Handle<A> + Handle<B>>(x: T) { x.turn(A); }
fn by_local<T: Handle<A> + Handle<B>>(x: T, a: B) { x.turn(a); }
fn unclear<T: Handle<A> + Handle<B>>(x: T) { x.read(); }";
    assert_eq!(rust_lines(lib, "by_unit"), [5, 7]);
    assert_eq!(rust_lines(lib, "by_local"), [5, 8]);
    assert!(rust_lines(lib, "unclear").is_empty());
}

#[test]
fn rust_defaults_use_preceding_arguments_on_both_sides() {
    let lib = "struct Pair<T,U=T,V=Vec<U>>(T,U,V);
impl Pair<u8,u8,Vec<u8>> { fn same(&self) {} }
impl Pair<u16> { fn other(&self) {} }
fn omitted(p: &Pair<u8>) { p.same(); }
fn explicit(p: &Pair<u16,u16,Vec<u16>>) { p.other(); }
fn different(p: &Pair<u8,u16>) { p.same(); }
fn wrong(p: &Pair<u16,u16,Vec<u8>>) { p.other(); }
struct Wrap<T,U=Pair<T>>(U,T);
fn nested(w: &Wrap<u8>) { w.0.same(); }";
    assert_eq!(rust_lines(lib, "omitted"), [2]);
    assert_eq!(rust_lines(lib, "explicit"), [3]);
    assert_eq!(rust_lines(lib, "nested"), [2]);
    assert!(rust_lines(lib, "different").is_empty());
    assert!(rust_lines(lib, "wrong").is_empty());
}

#[test]
fn rust_qualified_calls_check_the_instantiated_receiver() {
    let lib = "struct Cell<T,U=T>(T,U);
trait Read { fn read(&self); }
impl Read for Cell<u8> { fn read(&self) {} }
impl Read for Cell<u16> { fn read(&self) {} }
fn small(c: &Cell<u8,u8>) { Read::read(c); }
fn large(c: &Cell<u16>) { Read::read(c); }
fn unknown<T>(c: &Cell<T>) { Read::read(c); }
fn wrong(c: &Cell<u8,u16>) { Read::read(c); }";
    assert_eq!(rust_lines(lib, "small"), [2, 3]);
    assert_eq!(rust_lines(lib, "large"), [2, 4]);
    assert_eq!(rust_lines(lib, "unknown"), [2]);
    assert_eq!(rust_lines(lib, "wrong"), [2]);
}

#[test]
fn rust_local_bounds_match_collection_and_blanket_patterns() {
    let lib = "trait Allowed {}
impl Allowed for Vec<u8> {}
trait Ready {}
impl<T: Allowed> Ready for T {}
struct Sample<T>(T);
impl<T: Allowed> Sample<T> { fn read(&self) {} }
impl<T: Ready> Sample<T> { fn show(&self) {} }
fn good(x: &Sample<Vec<u8>>) { x.read(); x.show(); }
fn wrong(x: &Sample<Vec<u16>>) { x.read(); x.show(); }
fn other(x: &Sample<Option<u8>>) { x.read(); x.show(); }
trait Any {}
impl<T> Any for T {}
impl<T: Any> Sample<T> { fn all(&self) {} }
fn scalar(x: &Sample<u8>) { x.all(); }";
    assert_eq!(rust_lines(lib, "good"), [6, 7]);
    assert!(rust_lines(lib, "wrong").is_empty());
    assert!(rust_lines(lib, "other").is_empty());
    assert_eq!(rust_lines(lib, "scalar"), [13]);
}

#[test]
fn rust_field_arguments_keep_primitives_in_nested_types() {
    let lib = "struct Parcel<T>(T);
impl Parcel<u16> { fn fetch(&self) {} }
impl<T> Parcel<Vec<T>> { fn fetch(&self) {} }
impl Parcel<u8> { fn fetch(&self) {} }
struct Two<T> { item: Parcel<T> }
fn byte(x: Two<u8>) { x.item.fetch(); }
fn wide(x: Two<u16>) { x.item.fetch(); }
fn vector(x: Two<Vec<u8>>) { x.item.fetch(); }
fn unknown<T>(x: Two<T>) { x.item.fetch(); }
fn wrong(x: Two<u32>) { x.item.fetch(); }";
    assert_eq!(rust_lines(lib, "byte"), [4]);
    assert_eq!(rust_lines(lib, "wide"), [2]);
    assert_eq!(rust_lines(lib, "vector"), [3]);
    assert!(rust_lines(lib, "unknown").is_empty());
    assert!(rust_lines(lib, "wrong").is_empty());
}

#[test]
fn rust_const_parameters_keep_type_defaults_in_position() {
    let lib = "struct Slots<const N: usize,T=u8,U=u16>([T; N],U);
impl Slots<3,u8,u16> { fn pick(&self) {} }
impl Slots<4,u8,u16> { fn pick(&self) {} }
fn three(x: &Slots<3>) { x.pick(); }
fn four(x: &Slots<4,u8>) { x.pick(); }
fn other(x: &Slots<5>) { x.pick(); }
fn wrong(x: &Slots<3,u16>) { x.pick(); }
struct Row<T,const N: usize,U=Vec<T>>(T,[U;N]);
impl<const N: usize> Row<u16,N,Vec<u16>> { fn hit(&self) {} }
fn nested(x: &Row<u16,3>) { x.hit(); }
fn mismatch(x: &Row<u16,3,Vec<u8>>) { x.hit(); }";
    assert_eq!(rust_lines(lib, "three"), [2]);
    assert_eq!(rust_lines(lib, "four"), [3]);
    assert!(rust_lines(lib, "other").is_empty());
    assert!(rust_lines(lib, "wrong").is_empty());
    assert_eq!(rust_lines(lib, "nested"), [9]);
    assert!(rust_lines(lib, "mismatch").is_empty());
}

#[test]
fn rust_bounded_primitives_retain_their_methods_and_identity() {
    let lib = "trait Read { fn read(&self); }
impl Read for u8 { fn read(&self) {} }
impl Read for u16 { fn read(&self) {} }
struct Field<T: Read=u8> { value: T }
impl<T: Read> Field<T> { fn get(&self) -> &T { &self.value } }
fn field(x: &Field) { x.value.read(); }
fn result(x: &Field<u16>) { x.get().read(); }
struct Pair<A,B>(A,B);
impl<X: Read,Y> Pair<Y,Vec<X>> { fn last(&self) -> &X { &self.1[0] } }
fn nested(x: &Pair<u8,Vec<u16>>) { x.last().read(); }
struct Holder<T: Read> { item: Pair<T,T> }
impl Pair<u8,u8> { fn pick(&self) {} }
impl Pair<u16,u16> { fn pick(&self) {} }
fn scalar(x: Holder<u16>) { x.item.pick(); }";
    assert_eq!(rust_lines(lib, "field"), [1, 2]);
    assert_eq!(rust_lines(lib, "result"), [1, 3, 5]);
    assert_eq!(rust_lines(lib, "nested"), [1, 3, 9]);
    assert_eq!(rust_lines(lib, "scalar"), [13]);
}

#[test]
fn rust_unsized_allowance_belongs_to_each_pattern_parameter() {
    let lib = "trait Read {}
struct Wrap<T: ?Sized>(Box<T>);
impl<T: ?Sized> Wrap<T> { fn hit(&self) {} }
impl<T> Wrap<T> { fn sized(&self) {} }
fn object(x: &Wrap<dyn Read>) { x.hit(); x.sized(); }
struct Pair<A: ?Sized,B: ?Sized>(Box<A>,Box<B>);
impl<X,Y> Pair<Y,X> where X: ?Sized + Read { fn tail(&self) {} }
fn good(x: &Pair<u8,dyn Read>) { x.tail(); }
fn bad(x: &Pair<dyn Read,dyn Read>) { x.tail(); }
fn generic<T: ?Sized>(x: &Wrap<T>) { x.hit(); x.sized(); }";
    assert_eq!(rust_lines(lib, "object"), [3]);
    assert_eq!(rust_lines(lib, "good"), [7]);
    assert!(rust_lines(lib, "bad").is_empty());
    assert_eq!(rust_lines(lib, "generic"), [3]);
}

#[test]
fn rust_intersected_bounds_need_one_receiver_specialization() {
    let lib = "struct Store<T>(T);
trait Load { fn load(&self); }
impl Load for Store<u8> { fn load(&self) {} }
impl Load for Store<u16> { fn load(&self) {} }
trait Allowed {}
impl Allowed for Store<u16> {}
trait Other {}
impl Other for Store<u8> {}
fn selected<T: Load + Allowed>(x: T) { x.load(); }
fn both<T: Load>(x: T) { x.load(); }
trait Save { fn save(&self); }
impl<T> Save for Store<T> { fn save(&self) {} }
fn wide<T: Allowed + Save>(x: T) { x.save(); }
fn incompatible<T: Other + Save + Allowed>(x: T) { x.save(); }
trait Mark {}
impl<T: Allowed> Mark for T {}
fn blanket<T: Load + Mark>(x: T) { x.load(); }";
    assert_eq!(rust_lines(lib, "selected"), [2, 4]);
    assert_eq!(rust_lines(lib, "both"), [2, 3, 4]);
    assert_eq!(rust_lines(lib, "wide"), [11, 12]);
    assert_eq!(rust_lines(lib, "incompatible"), [11]);
    assert_eq!(rust_lines(lib, "blanket"), [2, 4]);
}

#[test]
fn rust_partial_patterns_can_supply_different_receiver_arguments() {
    let lib = "struct Grid<A,B>(A,B);
trait Pick { fn pick(&self); }
impl<T> Pick for Grid<T, u8> { fn pick(&self) {} }
impl<T> Pick for Grid<T, u16> { fn pick(&self) {} }
trait Allowed {}
impl<X> Allowed for Grid<u32, X> {}
trait Equal {}
impl<X> Equal for Grid<X, X> {}
fn common<T: Pick + Allowed>(x: T) { x.pick(); }
fn diagonal<T: Equal + Pick>(x: T) { x.pick(); }
fn disjoint<T: Equal + Pick + Allowed>(x: T) { x.pick(); }";
    assert_eq!(rust_lines(lib, "common"), [2, 3, 4]);
    assert_eq!(rust_lines(lib, "diagonal"), [2, 3, 4]);
    assert_eq!(rust_lines(lib, "disjoint"), [2]);
}

#[test]
fn rust_const_argument_values_select_the_same_specialization_across_spellings() {
    let lib = "struct Buffer<const N: usize>;
impl Buffer<4> { fn hit(&self) {} }
impl Buffer<0x5usize> { fn hit(&self) {} }
fn hex(x: &Buffer<0x4>) { x.hit(); }
fn octal(x: &Buffer<0o4usize>) { x.hit(); }
fn binary(x: &Buffer<0b1_00>) { x.hit(); }
fn decimal(x: &Buffer<0_4_usize>) { x.hit(); }
fn other(x: &Buffer<5>) { x.hit(); }
fn different(x: &Buffer<0x6>) { x.hit(); }
struct Letter<const C: char>;
impl Letter<'A'> { fn upper(&self) {} }
fn escape(x: &Letter<'\\x41'>) { x.upper(); }
fn unicode(x: &Letter<'\\u{41}'>) { x.upper(); }
fn lower(x: &Letter<'a'>) { x.upper(); }";
    for caller in ["hex", "octal", "binary", "decimal"] {
        assert_eq!(rust_lines(lib, caller), [2], "{caller}");
    }
    assert_eq!(rust_lines(lib, "other"), [3]);
    assert!(rust_lines(lib, "different").is_empty());
    assert_eq!(rust_lines(lib, "escape"), [11]);
    assert_eq!(rust_lines(lib, "unicode"), [11]);
    assert!(rust_lines(lib, "lower").is_empty());
}

#[test]
fn rust_foreign_type_arguments_use_import_paths_and_distinguish_namesakes() {
    let lib = "use std::string::String as Text;
use std::string as words;
use std::io::Error as Io;
use std::fmt::{Error as Format};
struct Store<T>(T);
impl Store<Text> { fn read(&self) {} }
impl Store<Io> { fn read(&self) {} }
impl Store<Format> { fn read(&self) {} }
fn plain(x: &Store<String>) { x.read(); }
fn qualified(x: &Store<std::string::String>) { x.read(); }
fn module(x: &Store<words::String>) { x.read(); }
fn io(x: &Store<std::io::Error>) { x.read(); }
fn fmt(x: &Store<std::fmt::Error>) { x.read(); }
fn wrong(x: &Store<std::ffi::CString>) { x.read(); }
mod local { pub struct String; }
fn local(x: &Store<local::String>) { x.read(); }";
    for caller in ["plain", "qualified", "module"] {
        assert_eq!(rust_lines(lib, caller), [6], "{caller}");
    }
    assert_eq!(rust_lines(lib, "io"), [7]);
    assert_eq!(rust_lines(lib, "fmt"), [8]);
    assert!(rust_lines(lib, "wrong").is_empty());
    assert!(rust_lines(lib, "local").is_empty());
}

#[test]
fn rust_argument_identity_also_controls_trait_bounds_and_repeated_parameters() {
    let lib = "use std::string::String as Text;
struct Buffer<const N: usize = 0x04>;
struct Pair<A,B>(A,B);
impl<T> Pair<T,T> { fn same(&self) {} }
fn equal(x: &Pair<Buffer,Buffer<0b100>>) { x.same(); }
fn unequal(x: &Pair<Buffer,Buffer<5>>) { x.same(); }
fn renamed(x: &Pair<Vec<Text>,Vec<String>>) { x.same(); }
trait Read<const N: usize> { fn read(&self); }
struct Item;
impl Read<4> for Item { fn read(&self) {} }
impl Read<5> for Item { fn read(&self) {} }
fn bounded<T: Read<0x4>>(x: T) { x.read(); }
trait Accept<T> { fn take(&self); }
impl Accept<Text> for Item { fn take(&self) {} }
impl Accept<std::ffi::CString> for Item { fn take(&self) {} }
fn accept<T: Accept<String>>(x: T) { x.take(); }";
    assert_eq!(rust_lines(lib, "equal"), [4]);
    assert!(rust_lines(lib, "unequal").is_empty());
    assert_eq!(rust_lines(lib, "renamed"), [4]);
    assert_eq!(rust_lines(lib, "bounded"), [8, 10]);
    assert_eq!(rust_lines(lib, "accept"), [13, 14]);
}

#[test]
fn rust_imported_containers_keep_their_inner_argument_identity() {
    let lib = "use std::vec::Vec as List;
use std::string::String as Text;
use std::collections::BTreeMap as Table;
struct Store<T>(T);
impl Store<List<Text>> { fn fetch(&self) {} }
impl Store<Table<u8,Text>> { fn fetch(&self) {} }
impl Store<Table<u16,Text>> { fn fetch(&self) {} }
fn list(x: &Store<Vec<String>>) { x.fetch(); }
fn map(x: &Store<std::collections::BTreeMap<u16,String>>) { x.fetch(); }
fn wrong(x: &Store<Table<u8,u16>>) { x.fetch(); }
struct Tag<const N: usize>;
impl Tag<3> { fn pick(&self) {} }
impl Tag<4> { fn pick(&self) {} }
fn braced(x: &Tag<{0b100}>) { x.pick(); }";
    assert_eq!(rust_lines(lib, "list"), [5]);
    assert_eq!(rust_lines(lib, "map"), [7]);
    assert!(rust_lines(lib, "wrong").is_empty());
    assert_eq!(rust_lines(lib, "braced"), [13]);
}

#[test]
fn rust_qualified_dispatch_matches_the_declared_pointer_layers() {
    let lib = "use std::sync::Arc;
struct Item;
trait Read { fn go(self: Arc<Self>); }
trait Other { fn go(self); }
impl Read for Item { fn go(self: Arc<Self>) {} }
impl Other for Arc<Item> { fn go(self) {} }
fn inner(x: Arc<Item>) { Read::go(x); }
fn outer(x: Arc<Item>) { Other::go(x); }
fn wrong(x: Box<Item>) { Read::go(x); }";
    assert_eq!(rust_lines(lib, "inner"), [3, 5]);
    assert_eq!(rust_lines(lib, "outer"), [4, 6]);
    assert_eq!(rust_lines(lib, "wrong"), [3]);
    let nested = format!(
        "{lib}\nimpl Read for Arc<Item> {{ fn go(self: Arc<Self>) {{}} }}
fn nested(x: Arc<Arc<Item>>) {{ Read::go(x); }}"
    );
    assert_eq!(rust_lines(&nested, "inner"), [3, 5]);
    assert_eq!(rust_lines(&nested, "outer"), [4, 6]);
    assert_eq!(rust_lines(&nested, "nested"), [3, 10]);
}

#[test]
fn rust_qualified_receivers_keep_wrappers_belonging_to_self() {
    let lib = "use std::rc::Rc as Shared;
use std::pin::Pin;
struct Item;
trait ByBox { fn call(self: Box<Self>); }
trait ByRc { fn call(self: Shared<Self>); }
trait Pinned { fn call(self: Pin<Box<Self>>); }
trait Borrow { fn call(&self); }
impl ByBox for Item { fn call(self: Box<Self>) {} }
impl ByRc for Item { fn call(self: Shared<Self>) {} }
impl Pinned for Item { fn call(self: Pin<Box<Self>>) {} }
impl Borrow for Box<Item> { fn call(&self) {} }
impl Borrow for Shared<Item> { fn call(&self) {} }
fn boxed(x: Box<Item>) { ByBox::call(x); }
fn counted(x: Shared<Item>) { ByRc::call(x); }
fn pinned(x: Pin<Box<Item>>) { Pinned::call(x); }
fn borrowed(x: &Shared<Item>) { Borrow::call(x); }
fn wrong(x: Pin<Shared<Item>>) { Pinned::call(x); }";
    assert_eq!(rust_lines(lib, "boxed"), [4, 8]);
    assert_eq!(rust_lines(lib, "counted"), [5, 9]);
    assert_eq!(rust_lines(lib, "pinned"), [6, 10]);
    assert_eq!(rust_lines(lib, "borrowed"), [7, 12]);
    assert_eq!(rust_lines(lib, "wrong"), [6]);
}

#[test]
fn rust_standard_reexports_agree_in_bounds_and_nested_receivers() {
    let lib = "use core::fmt::Error as Format;
use std::collections::hash_map::HashMap as Map;
struct Store<T>(T);
impl Store<Vec<Format>> { fn read(&self) {} }
impl Store<Vec<std::io::Error>> { fn read(&self) {} }
impl Store<Map<u8, Format>> { fn read(&self) {} }
fn fmt(x: &Store<Vec<std::fmt::Error>>) { x.read(); }
fn io(x: &Store<Vec<std::io::Error>>) { x.read(); }
fn map(x: &Store<std::collections::HashMap<u8,std::fmt::Error>>) { x.read(); }
fn wrong(x: &Store<std::collections::BTreeMap<u8,Format>>) { x.read(); }
trait Read<T> { fn get(&self); }
struct Item;
impl Read<Format> for Item { fn get(&self) {} }
impl Read<std::io::Error> for Item { fn get(&self) {} }
fn bounded<T: Read<std::fmt::Error>>(x: T) { x.get(); }
struct Pair<A,B>(A,B);
impl<T> Pair<T,T> { fn same(&self) {} }
fn repeated(x: &Pair<core::time::Duration,std::time::Duration>) { x.same(); }";
    assert_eq!(rust_lines(lib, "fmt"), [4]);
    assert_eq!(rust_lines(lib, "io"), [5]);
    assert_eq!(rust_lines(lib, "map"), [6]);
    assert!(rust_lines(lib, "wrong").is_empty());
    assert_eq!(rust_lines(lib, "bounded"), [11, 13]);
    assert_eq!(rust_lines(lib, "repeated"), [17]);
}

#[test]
fn rust_external_namesakes_need_evidence_for_an_alias() {
    let lib = "use left::Token as First;
struct Store<T>(T);
impl Store<First> { fn read(&self) {} }
impl Store<right::Token> { fn read(&self) {} }
fn left_token(x: &Store<left::Token>) { x.read(); }
fn right_token(x: &Store<right::Token>) { x.read(); }
fn unproven(x: &Store<left::inner::Token>) { x.read(); }
trait Fallback { fn get(&self); }
impl<T> Fallback for Store<T> { fn get(&self) {} }
impl Store<First> { fn get(&self) {} }
fn possible_alias(x: &Store<right::Alias>) { x.get(); }";
    assert_eq!(rust_lines(lib, "left_token"), [3]);
    assert_eq!(rust_lines(lib, "right_token"), [4]);
    assert!(rust_lines(lib, "unproven").is_empty());
    assert!(rust_lines(lib, "possible_alias").is_empty());
}

#[test]
fn rust_distinct_external_types_select_only_the_matching_trait_impl() {
    let lib = "struct Store<T>(T);
trait Read { fn read(&self); }
impl Read for Store<left::Token> { fn read(&self) {} }
impl Read for Store<right::Token> { fn read(&self) {} }
fn left_token(x: &Store<left::Token>) { x.read(); }
fn right_token(x: &Store<right::Token>) { x.read(); }
fn qualified(x: &Store<right::Token>) { Read::read(x); }
fn unproven(x: &Store<left::inner::Token>) { x.read(); }";
    assert_eq!(rust_lines(lib, "left_token"), [3]);
    assert_eq!(rust_lines(lib, "right_token"), [4]);
    assert_eq!(rust_lines(lib, "qualified"), [2, 4]);
    assert!(rust_lines(lib, "unproven").is_empty());
}

#[test]
fn rust_unverified_bound_paths_cannot_select_a_competing_method() {
    let lib = "struct Item;
struct Store<T>(T);
trait Allowed<A> {}
impl Allowed<left::Token> for Item {}
trait Fallback { fn read(&self); }
impl<T> Fallback for Store<T> { fn read(&self) {} }
impl<T: Allowed<right::Alias>> Store<T> { fn read(&self) {} }
fn alias(x: &Store<Item>) { x.read(); }
trait Mark {}
impl Mark for left::Token {}
impl<T: Mark> Store<T> { fn get(&self) {} }
trait Other { fn get(&self); }
impl<T> Other for Store<T> { fn get(&self) {} }
fn possible(x: &Store<right::Alias>) { x.get(); }
fn exact(x: &Store<left::Token>) { x.get(); }";
    assert!(rust_lines(lib, "alias").is_empty());
    assert!(rust_lines(lib, "possible").is_empty());
    assert_eq!(rust_lines(lib, "exact"), [11]);
}

#[test]
fn rust_nominal_defaults_are_independent_of_fields() {
    let lib = "enum Choice<T = u8, U = T> { Left(T), Right(U) }
impl Choice<u8,u8> { fn pick(&self) {} }
impl Choice<u16,u16> { fn pick(&self) {} }
fn omitted(x: &Choice) { x.pick(); }
fn dependent(x: &Choice<u16>) { x.pick(); }
fn explicit(x: &Choice<u16,u16>) { x.pick(); }
fn wrong(x: &Choice<u8,u16>) { x.pick(); }
enum Slots<'a, const N: usize = 3, T = u8, U = T> { Data(&'a [T;N], U) }
impl Slots<'_,3,u8,u8> { fn read(&self) {} }
impl Slots<'_,4,u16,u16> { fn read(&self) {} }
fn first(x: &Slots<'_>) { x.read(); }
fn second(x: &Slots<'_,4,u16>) { x.read(); }
struct Empty<const N: usize = 2>;
impl Empty<2> { fn read(&self) {} }
fn empty(x: &Empty) { x.read(); }
union Word<T: Copy = u16> { value: T }
impl Word<u16> { fn read(&self) {} }
fn union_value(x: &Word) { x.read(); }";
    for (caller, line) in [
        ("omitted", 2),
        ("dependent", 3),
        ("explicit", 3),
        ("first", 9),
        ("second", 10),
        ("empty", 14),
        ("union_value", 17),
    ] {
        assert_eq!(rust_lines(lib, caller), [line], "{caller}");
    }
    assert!(rust_lines(lib, "wrong").is_empty());
}

#[test]
fn rust_named_trait_dispatch_obeys_the_actual_receiver_bounds() {
    let lib = "trait A { fn hit(&self); }
trait B { fn hit(&self); }
struct Both;
struct OnlyA;
impl A for Both { fn hit(&self) {} }
impl B for Both { fn hit(&self) {} }
impl A for OnlyA { fn hit(&self) {} }
fn named<T: A+B>(x: &T) { A::hit(x); }
fn other<T: A+B>(x: &T) { B::hit(x); }
fn opaque(x: &(impl A+B)) { A::hit(x); }
fn unrestricted(x: &impl A) { A::hit(x); }
trait Sub: A+B {}
impl Sub for Both {}
fn object(x: &dyn Sub) { A::hit(x); }
trait Make { fn make(x: &OnlyA) -> Self; }
impl Make for Both { fn make(_: &OnlyA) -> Self { Both } }
fn constructor(x: &OnlyA) -> Both { Make::make(x) }";
    for caller in ["named", "opaque", "object"] {
        assert_eq!(rust_lines(lib, caller), [1, 5], "{caller}");
    }
    assert_eq!(rust_lines(lib, "other"), [2, 6]);
    assert_eq!(rust_lines(lib, "unrestricted"), [1, 5, 7]);
    assert_eq!(rust_lines(lib, "constructor"), [15, 16]);
}

#[test]
fn rust_qualified_calls_filter_specialized_supertraits_after_peeling_pointers() {
    let lib = "use std::sync::Arc;
trait Base<T> { fn hit(self: Arc<Arc<Self>>); }
trait Sub<T>: Base<T> {}
struct Both;
struct Other;
impl Base<u8> for Both { fn hit(self: Arc<Arc<Self>>) {} }
impl Base<u16> for Both { fn hit(self: Arc<Arc<Self>>) {} }
impl Base<u8> for Other { fn hit(self: Arc<Arc<Self>>) {} }
impl Sub<u8> for Both {}
fn inferred<T: Sub<u8>>(x: Arc<Arc<T>>) { Base::hit(x); }
fn explicit<T: Sub<u8>>(x: Arc<Arc<T>>) { Base::<u8>::hit(x); }
fn multiple<T: Base<u8> + Base<u16>>(x: Arc<Arc<T>>) { Base::<u16>::hit(x); }";
    assert_eq!(rust_lines(lib, "inferred"), [2, 6]);
    assert_eq!(rust_lines(lib, "explicit"), [2, 6]);
    assert_eq!(rust_lines(lib, "multiple"), [2, 7]);
}

#[test]
fn rust_qualified_dispatch_caps_only_the_filtered_implementations() {
    let mut lib = String::from("trait A { fn hit(&self); }\ntrait B {}\n");
    for i in 0..10 {
        lib.push_str(&format!(
            "struct S{i}; impl A for S{i} {{ fn hit(&self) {{}} }}\n"
        ));
    }
    lib.push_str(
        "impl B for S9 {}
fn bounded<T: A+B>(x: &T) { A::hit(x); }
fn all<T: A>(x: &T) { A::hit(x); }",
    );
    assert_eq!(rust_lines(&lib, "bounded"), [1, 12]);
    assert_eq!(rust_lines(&lib, "all"), [1]);
}

#[test]
fn rust_tuple_commas_and_arity_distinguish_inherent_implementations() {
    let lib = "struct Store<T>(T);
impl Store<(u8,)> { fn hit(&self) {} }
impl Store<u8> { fn hit(&self) {} }
impl Store<()> { fn hit(&self) {} }
impl Store<(u8,u16)> { fn hit(&self) {} }
impl Store<((u8,),)> { fn hit(&self) {} }
impl Store<((),)> { fn hit(&self) {} }
fn scalar(x: &Store<((u8 /* , */))>) { x.hit(); }
fn single(x: &Store<((u8) /* element */, )>) { x.hit(); }
fn grouped(x: &Store<((u8,))>) { x.hit(); }
fn unit(x: &Store<(())>) { x.hit(); }
fn pair(x: &Store<(u8,u16,)>) { x.hit(); }
fn nested(x: &Store<((u8,),)>) { x.hit(); }
fn one_unit(x: &Store<((),)>) { x.hit(); }
fn order(x: &Store<(u16,u8)>) { x.hit(); }
fn extra(x: &Store<(u8,u16,u32)>) { x.hit(); }
fn unknown(x: &Store<(Missing,)>) { x.hit(); }";
    for (caller, line) in [
        ("scalar", 3),
        ("single", 2),
        ("grouped", 2),
        ("unit", 4),
        ("pair", 5),
        ("nested", 6),
        ("one_unit", 7),
    ] {
        assert_eq!(rust_lines(lib, caller), [line], "{caller}");
    }
    for caller in ["order", "extra", "unknown"] {
        assert!(rust_lines(lib, caller).is_empty(), "{caller}");
    }
}

#[test]
fn rust_tuple_arguments_survive_substitution_and_trait_selection() {
    let lib = "struct Store<T>(T);
trait Read { fn get(&self); }
impl Read for Store<u8> { fn get(&self) {} }
impl Read for Store<(u8,)> { fn get(&self) {} }
impl Read for Store<(u16,)> { fn get(&self) {} }
struct Wrap<T,U=(T,)>(Store<U>,T);
fn defaulted(x: &Wrap<u8>) { x.0.get(); }
fn explicit(x: &Store<(u16,)>) { Read::get(x); }
fn scalar(x: &Store<(u8)>) { Read::get(x); }
impl<T> Store<(T,T)> { fn same(&self) {} }
fn equal(x: &Store<((u8,),(u8,))>) { x.same(); }
fn unequal(x: &Store<((u8,),u8)>) { x.same(); }
fn unknown(x: &Store<((Missing,),(Missing,))>) { x.same(); }
trait Allowed {}
impl Allowed for (u8,) {}
impl<T: Allowed> Store<T> { fn checked(&self) {} }
fn allowed(x: &Store<(u8,)>) { x.checked(); }
fn denied(x: &Store<u8>) { x.checked(); }";
    assert_eq!(rust_lines(lib, "defaulted"), [4]);
    assert_eq!(rust_lines(lib, "explicit"), [2, 5]);
    assert_eq!(rust_lines(lib, "scalar"), [2, 3]);
    assert_eq!(rust_lines(lib, "equal"), [10]);
    assert_eq!(rust_lines(lib, "allowed"), [16]);
    for caller in ["unequal", "unknown", "denied"] {
        assert!(rust_lines(lib, caller).is_empty(), "{caller}");
    }
}

#[test]
fn rust_tuple_trait_arguments_keep_their_shape() {
    let lib = "trait Pick<T> { fn pick(&self); }
struct Item;
impl Pick<u8> for Item { fn pick(&self) {} }
impl Pick<(u8,)> for Item { fn pick(&self) {} }
impl Pick<()> for Item { fn pick(&self) {} }
impl Pick<(u8,u16)> for Item { fn pick(&self) {} }
fn scalar<T: Pick<((u8))>>(x: T) { x.pick(); }
fn single<T: Pick<((u8,))>>(x: T) { x.pick(); }
fn unit(x: &Item) { Pick::<()>::pick(x); }
fn pair(x: &Item) { Pick::<(u8,u16,)>::pick(x); }
fn unknown(x: &Item) { Pick::<(Missing,)>::pick(x); }";
    for (caller, line) in [("scalar", 3), ("single", 4), ("unit", 5), ("pair", 6)] {
        assert_eq!(rust_lines(lib, caller), [1, line], "{caller}");
    }
    assert_eq!(rust_lines(lib, "unknown"), [1]);
}

#[test]
fn rust_arrays_match_elements_and_lengths_without_collapsing_slices() {
    let lib = "struct Store<T: ?Sized>(T);
trait Read { fn load(&self); }
impl Read for Store<[u8;4]> { fn load(&self) {} }
impl Read for Store<[u8;5]> { fn load(&self) {} }
impl Read for Store<[u8]> { fn load(&self) {} }
impl Read for Store<[u16;5]> { fn load(&self) {} }
fn four(x: &Store<[u8;0b1_00usize]>) { Read::load(x); }
fn five(x: &Store<[u8;{5}]>) { Read::load(x); }
fn slice(x: &Store<[u8]>) { Read::load(x); }
fn other(x: &Store<[u16;5]>) { Read::load(x); }
fn unknown(x: &Store<[u8;MISSING]>) { Read::load(x); }
fn wrong(x: &Store<[u8;6]>) { Read::load(x); }
struct Wrap<const N: usize, T=[u8; N]>(Store<T>);
fn defaulted(x: &Wrap<5>) { x.0.load(); }
impl<const N: usize> Store<([u8;N],[u16;N])> { fn same(&self) {} }
fn equal(x: &Store<([u8;0x04],[u16;4])>) { x.same(); }
fn unequal(x: &Store<([u8;5],[u16;4])>) { x.same(); }
fn unclear(x: &Store<([u8;A],[u16;B])>) { x.same(); }";
    for (caller, line) in [("four", 3), ("five", 4), ("slice", 5), ("other", 6)] {
        assert_eq!(rust_lines(lib, caller), [2, line], "{caller}");
    }
    for caller in ["unknown", "wrong"] {
        assert_eq!(rust_lines(lib, caller), [2], "{caller}");
    }
    assert_eq!(rust_lines(lib, "defaulted"), [4]);
    assert_eq!(rust_lines(lib, "equal"), [15]);
    for caller in ["unequal", "unclear"] {
        assert!(rust_lines(lib, caller).is_empty(), "{caller}");
    }
}

#[test]
fn rust_array_shapes_in_trait_arguments_and_inherent_impls() {
    let lib = "struct Item;
trait Pick<T: ?Sized> { fn pick(&self); }
impl Pick<[u8;4]> for Item { fn pick(&self) {} }
impl Pick<[u8;5]> for Item { fn pick(&self) {} }
impl Pick<[u8]> for Item { fn pick(&self) {} }
fn array(x: &Item) { Pick::<[u8;5usize]>::pick(x); }
fn slice<T: Pick<[u8]>>(x: T) { x.pick(); }
fn unknown(x: &Item) { Pick::<[u8;MISSING]>::pick(x); }
struct Store<T>(T);
impl Store<[u8;5]> { fn hit(&self) {} }
impl Store<[u8;4]> { fn hit(&self) {} }
impl Store<&[u8;4]> { fn hit(&self) {} }
impl Store<&mut [u8;4]> { fn hit(&self) {} }
impl Store<Result<[u8;4],u8>> { fn hit(&self) {} }
impl Store<Result<[u8;4],u16>> { fn hit(&self) {} }
fn four(x: &Store<[u8;4]>) { x.hit(); }
fn borrowed(x: &Store<&[u8;4]>) { x.hit(); }
fn mutable(x: &Store<&mut [u8;4]>) { x.hit(); }
fn wrapped(x: &Store<Result<[u8;4],u16>>) { x.hit(); }
fn opaque(x: &Store<[u8;MISSING]>) { x.hit(); }";
    assert_eq!(rust_lines(lib, "array"), [2, 4]);
    assert_eq!(rust_lines(lib, "slice"), [2, 5]);
    assert_eq!(rust_lines(lib, "unknown"), [2]);
    for (caller, line) in [
        ("four", 11),
        ("borrowed", 12),
        ("mutable", 13),
        ("wrapped", 15),
    ] {
        assert_eq!(rust_lines(lib, caller), [line], "{caller}");
    }
    assert!(rust_lines(lib, "opaque").is_empty());
}

#[test]
fn rust_nested_recursion_uses_the_direct_recursion_reason() {
    let lib = "fn outer() {
    fn inner() { inner(); }
    fn typed<T>() { typed::<T>(); }
    fn hidden(hidden: fn()) { hidden(); }
    inner();
    typed::<u8>();
}";
    let calls = rust_call_records(&[("src/lib.rs", lib.as_bytes())]);
    for f in ["inner", "typed"] {
        let reasons: Vec<_> = calls
            .iter()
            .filter(|(from, _, _, _)| from == f)
            .map(|(_, _, _, reason)| reason.as_str())
            .collect();
        assert_eq!(
            reasons,
            ["direct recursion: call expression resolved to the caller itself"],
            "{calls:?}"
        );
    }
    assert_eq!(rust_lines(lib, "outer"), [2, 3]);
    assert!(rust_lines(lib, "hidden").is_empty());
}

#[test]
fn rust_array_elements_keep_their_methods_through_wrappers() {
    let lib = "struct Item;
impl Item { fn hit(&self) {} }
fn direct(a: &[Item; 3]) { a[0].hit(); }
fn nested(a: Option<&[Item; 3]>) { a.unwrap()[0].hit(); }
fn first(a: Result<[Item; 3], u8>) { a.unwrap().first().unwrap().hit(); }
fn refs(a: [&Item; 3]) { a[1].hit(); }
fn boxed(a: Box<&Item>) { a.hit(); }";
    for caller in ["direct", "nested", "first", "refs", "boxed"] {
        assert_eq!(rust_lines(lib, caller), [2], "{caller}");
    }
}

#[test]
fn rust_const_array_patterns_bind_lengths_in_trait_arguments() {
    let lib = "struct Item;
trait Pick<T> { fn pick(&self); }
impl<const N: usize> Pick<[u8;N]> for Item { fn pick(&self) {} }
impl Pick<[u16;4]> for Item { fn pick(&self) {} }
impl<const N: usize> Pick<([u8;N],[u16;N])> for Item { fn pick(&self) {} }
impl Pick<Option<[u8;4]>> for Item { fn pick(&self) {} }
impl Pick<Option<[u8;5]>> for Item { fn pick(&self) {} }
fn generic(x: &Item) { Pick::<[u8;4]>::pick(x); }
fn repeated(x: &Item) { Pick::<([u8;4],[u16;4])>::pick(x); }
fn unequal(x: &Item) { Pick::<([u8;4],[u16;5])>::pick(x); }
fn wrapped(x: &Item) { Pick::<Option<[u8;5]>>::pick(x); }
fn unknown(x: &Item) { Pick::<[u16;MISSING]>::pick(x); }";
    for (caller, line) in [("generic", 3), ("repeated", 5), ("wrapped", 7)] {
        assert_eq!(rust_lines(lib, caller), [2, line], "{caller}");
    }
    for caller in ["unequal", "unknown"] {
        assert_eq!(rust_lines(lib, caller), [2], "{caller}");
    }
}

#[test]
fn rust_supertrait_lengths_substitute_inside_arrays() {
    let lib = "trait Pick<T> { fn pick(&self); }
trait Read<const N: usize>: Pick<[u8;N]> {}
struct Item;
impl Pick<[u8;4]> for Item { fn pick(&self) {} }
impl Pick<[u8;5]> for Item { fn pick(&self) {} }
impl Read<5> for Item {}
fn bounded<T: Read<5>>(x: T) { x.pick(); }";
    assert_eq!(rust_lines(lib, "bounded"), [1, 5]);
}

#[test]
fn rust_scoped_recursion_keeps_namesakes_and_ignores_callbacks() {
    let lib = "fn walk() {}
fn left() {
    fn walk() { walk(); }
    walk();
}
fn right() {
    fn walk() { walk(); }
    walk();
}
fn callback() {
    fn accept(_: fn()) {}
    fn walk() { accept(walk); }
    walk();
}
fn shadow() {
    fn walk(walk: fn()) { walk(); }
}";
    assert_eq!(rust_lines(lib, "left"), [3]);
    assert_eq!(rust_lines(lib, "right"), [7]);
    assert_eq!(rust_lines(lib, "callback"), [12]);
    assert_eq!(rust_lines(lib, "walk"), [3, 7, 11]);
}

#[test]
fn rust_structural_arguments_select_only_the_proven_trait_method() {
    let lib = "struct Item;
trait Take<T> { fn take(&self, v: T); }
impl Take<Vec<u8>> for Item { fn take(&self, _: Vec<u8>) {} }
impl Take<Vec<u16>> for Item { fn take(&self, _: Vec<u16>) {} }
impl Take<String> for Item { fn take(&self, _: String) {} }
fn bytes<T: Take<Vec<u8>>+Take<String>>(x:T, v:Vec<u8>) { x.take(v); }
fn wide<T: Take<Vec<u8>>+Take<Vec<u16>>>(x:T, v:Vec<u16>) { x.take(v); }
fn string<T: Take<Vec<u8>>+Take<String>>(x:T, s:String) { x.take(s); }
fn unknown<T: Take<Vec<u8>>+Take<String>>(x:T, s:Missing) { x.take(s); }
impl Take<([u8;4],)> for Item { fn take(&self, _: ([u8;4],)) {} }
fn tuple<T: Take<([u8;4],)>+Take<String>>(x:T, v:([u8;0x04],)) { x.take(v); }
struct Wrap<T>(T);
impl Take<Wrap<Vec<u8>>> for Item { fn take(&self, _: Wrap<Vec<u8>>) {} }
fn nested<T: Take<Wrap<Vec<u8>>>+Take<String>>(x:T, v:Wrap<Vec<u8>>) { x.take(v); }";
    for (caller, line) in [
        ("bytes", 3),
        ("wide", 4),
        ("string", 5),
        ("tuple", 10),
        ("nested", 13),
    ] {
        assert_eq!(rust_lines(lib, caller), [2, line], "{caller}");
    }
    assert_eq!(rust_lines(lib, "unknown"), [2]);
}

#[test]
fn rust_receiver_slots_instantiate_array_bounds_before_lookup() {
    let lib = "trait Pick<T> {}
struct Item;
impl Pick<[u8;4]> for Item {}
struct Store<T,const N:usize>(T);
trait Read { fn read(&self); }
impl<T,const N:usize> Store<T,N> where T: Pick<[u8;N]> { fn load(&self) {} }
impl<T:Pick<[u8;N]>,const N:usize> Read for Store<T,N> { fn read(&self) {} }
fn valid(x:&Store<Item,4>) { x.load(); Read::read(x); }
fn wrong(x:&Store<Item,5>) { x.load(); Read::read(x); }
fn unknown(x:&Store<Item,MISSING>) { x.load(); Read::read(x); }
struct Other<const N:usize,T>(T);
impl<const N:usize,T:Pick<[u8;N]>> Other<N,T> { fn open(&self) {} }
fn reordered(x:&Other<0x4,Item>) { x.open(); }
fn mismatch(x:&Other<5,Item>) { x.open(); }";
    assert_eq!(rust_lines(lib, "valid"), [5, 6, 7]);
    assert_eq!(rust_lines(lib, "wrong"), [5]);
    assert_eq!(rust_lines(lib, "unknown"), [5]);
    assert_eq!(rust_lines(lib, "reordered"), [12]);
    assert!(rust_lines(lib, "mismatch").is_empty());
}

#[test]
fn rust_pointer_methods_match_the_whole_layer_before_dereferencing() {
    let lib = "struct Item;
trait Act { fn go(&self); }
impl Item { fn go(&self) {} }
impl Act for Box<&Item> { fn go(&self) {} }
impl Act for Box<&mut Item> { fn go(&self) {} }
impl Act for Box<Box<&Item>> { fn go(&self) {} }
impl Act for Box<[u8;4]> { fn go(&self) {} }
fn borrowed(x:Box<&Item>) { x.go(); }
fn mutable(x:Box<&mut Item>) { x.go(); }
fn nested(x:Box<Box<&Item>>) { x.go(); }
fn array(x:Box<[u8;4]>) { x.go(); }
fn plain(x:Box<Item>) { x.go(); }
fn explicit(x:Box<&Item>) { (*x).go(); }
fn inner(x:Box<Box<&Item>>) { (*x).go(); }";
    for (caller, line) in [
        ("borrowed", 4),
        ("mutable", 5),
        ("nested", 6),
        ("array", 7),
        ("plain", 3),
        ("explicit", 3),
        ("inner", 4),
    ] {
        assert_eq!(rust_lines(lib, caller), [line], "{caller}");
    }
}

#[test]
fn rust_pointer_dot_calls_skip_associated_functions_before_matching() {
    let lib = "struct Item;
impl Item { fn go(&self) {} }
trait Act { fn go(); fn stop() {} }
impl Act for Box<&Item> { fn go() {} }
impl Act for Box<Box<&Item>> { fn go() {} }
trait Run { fn go(&self) {} }
impl Run for Box<Box<&Item>> {}
fn borrowed(x:Box<&Item>) { x.go(); }
fn defaulted(x:Box<&Item>) { x.stop(); }
fn nested(x:Box<Box<&Item>>) { x.go(); }
fn explicit(x:Box<Box<&Item>>) { (*x).go(); }
fn path() { <Box<&Item> as Act>::go(); }
fn provided() { <Box<&Item> as Act>::stop(); }
fn bounded<T: Act>() { T::go(); }";
    assert_eq!(rust_lines(lib, "borrowed"), [2]);
    assert!(rust_lines(lib, "defaulted").is_empty());
    assert_eq!(rust_lines(lib, "nested"), [6]);
    assert_eq!(rust_lines(lib, "explicit"), [2]);
    assert_eq!(rust_lines(lib, "path"), [3, 4]);
    assert_eq!(rust_lines(lib, "provided"), [3]);
    assert_eq!(rust_lines(lib, "bounded"), [3, 4, 5]);
}

#[test]
fn rust_pointer_associated_functions_do_not_hide_method_results() {
    let lib = "struct Item;
struct Next;
impl Next { fn done(&self) {} }
impl Item { fn get(&self) -> Next { Next } }
trait Factory { fn get() -> Item { Item } }
impl Factory for Box<&mut Item> {}
fn chain(x:Box<&mut Item>) { x.get().done(); }
fn missing(x:Box<&mut Item>) { x.done(); }";
    assert_eq!(rust_lines(lib, "chain"), [3, 4]);
    assert!(rust_lines(lib, "missing").is_empty());
}

#[test]
fn rust_macro_methods_need_a_receiver_for_dot_calls() {
    let lib = "macro_rules! cfg_enabled { ($($i:item)*) => { $($i)* }; }
struct Item;
cfg_enabled! {
    impl Item {
        fn make() {}
        fn with_arg(x: self::Item) {}
        fn shared(&self) {}
        fn owned(self) {}
        fn typed(self: Box<Self>) {}
        fn generic<'a,T: Fn()>(&'a mut self, f: T) {}
    }
}
impl Item {
    cfg_enabled! {
        fn reset() {}
        fn clear(&mut self) {}
    }
}
fn missing(x: Item) { x.make(); x.with_arg(Item); x.reset(); }
fn valid(mut x: Item) { x.shared(); x.clear(); x.generic(|| {}); x.owned(); }
fn boxed(x: Box<Item>) { x.typed(); }
fn paths() { Item::make(); Item::with_arg(Item); Item::reset(); }";
    assert!(rust_lines(lib, "missing").is_empty());
    assert_eq!(rust_lines(lib, "valid"), [7, 8, 10, 16]);
    assert_eq!(rust_lines(lib, "boxed"), [9]);
    assert_eq!(rust_lines(lib, "paths"), [5, 6, 15]);
}

#[test]
fn rust_macro_methods_only_read_the_parameter_group() {
    let lib = "macro_rules! cfg_enabled { ($item:item) => { $item }; }
macro_rules! result { ($ignore:tt) => { u8 }; }
struct Item;
cfg_enabled! {
    impl Item {
        fn factory() -> result!(self) { 1 }
        fn /* receiver */ supported(&self) -> u8 { 2 }
    }
}
fn actual(x: Item) { x.supported(); }
fn path() { Item::factory(); }
fn invalid(x: Item) { x.factory(); }";
    assert_eq!(rust_lines(lib, "actual"), [7]);
    assert_eq!(rust_lines(lib, "path"), [6]);
    assert!(rust_lines(lib, "invalid").is_empty());
}

#[test]
fn rust_qualified_trait_arguments_share_the_receiver_bindings() {
    let lib = "struct Store<T>(T);
trait Pick<T> { fn pick(&self); }
impl<T> Pick<T> for Store<T> { fn pick(&self) {} }
impl Pick<u8> for Store<u16> { fn pick(&self) {} }
fn specialized(x:&Store<u16>) { Pick::<u8>::pick(x); }
fn same(x:&Store<u8>) { Pick::<u8>::pick(x); }
fn wrong(x:&Store<u16>) { Pick::<u32>::pick(x); }
trait Pair<A,B> { fn pair(&self); }
impl<T> Pair<T,Option<T>> for Store<T> { fn pair(&self) {} }
fn nested(x:&Store<u8>) { Pair::<u8,Option<u8>>::pair(x); }
fn inconsistent(x:&Store<u8>) { Pair::<u8,Option<u16>>::pair(x); }
trait Index<const N:usize> { fn index(&self); }
struct Buffer<const N:usize>;
impl<const N:usize> Index<N> for Buffer<N> { fn index(&self) {} }
fn known(x:&Buffer<4>) { Index::<0x4>::index(x); }
fn distinct(x:&Buffer<4>) { Index::<5>::index(x); }";
    for (caller, expected) in [
        ("specialized", &[2, 4][..]),
        ("same", &[2, 3]),
        ("wrong", &[2]),
        ("nested", &[8, 9]),
        ("inconsistent", &[8]),
        ("known", &[12, 14]),
        ("distinct", &[12]),
    ] {
        assert_eq!(rust_lines(lib, caller), expected, "{caller}");
    }
}

#[test]
fn rust_trait_bindings_apply_to_local_requirements() {
    let lib = "trait Mark<T> {}
struct Key;
impl Mark<u8> for Key {}
struct Store<T>(T);
trait Read<U> { fn read(&self); }
impl<T: Mark<U>,U> Read<U> for Store<T> { fn read(&self) {} }
fn valid(x:&Store<Key>) { Read::<u8>::read(x); }
fn wrong(x:&Store<Key>) { Read::<u16>::read(x); }
trait Take<T> {}
impl<T> Take<T> for Store<T> {}
struct Holder<T>(T);
impl<T:Take<u8>> Holder<T> { fn open(&self) {} }
fn same(x:&Holder<Store<u8>>) { x.open(); }
fn other(x:&Holder<Store<u16>>) { x.open(); }";
    assert_eq!(rust_lines(lib, "valid"), [5, 6]);
    assert_eq!(rust_lines(lib, "wrong"), [5]);
    assert_eq!(rust_lines(lib, "same"), [12]);
    assert!(rust_lines(lib, "other").is_empty());
}

#[test]
fn rust_braced_return_macros_keep_the_actual_method_body() {
    let lib = "macro_rules! cfg_enabled { ($item:item) => { $item }; }
macro_rules! result { () => { u8 }; }
struct Item;
cfg_enabled! {
    impl Item {
        fn get(&self) -> result!{} { 1 }
        fn make() -> result! /* gap */ {} { 2 }
        fn other(&self) -> result!() { 3 }
    }
}
fn valid(x:Item) { x.get(); x.other(); Item::make(); }
fn invalid(x:Item) { x.make(); }";
    assert_eq!(rust_lines(lib, "valid"), [6, 7, 8]);
    assert!(rust_lines(lib, "invalid").is_empty());
}

#[test]
fn rust_trait_defaults_apply_in_the_declaration_scope() {
    let lib = "mod def {
    pub struct Tag;
    pub trait Pick<A = Tag, B = Option<A>, const N: usize = 4> { fn pick(&self); }
}
use def::Pick;
struct Tag;
struct A;
struct B;
struct C;
impl Pick for A { fn pick(&self) {} }
impl Pick<Tag> for B { fn pick(&self) {} }
impl Pick<Tag, Option<Tag>, 5> for C { fn pick(&self) {} }
fn implicit(x:&dyn Pick) { x.pick(); }
fn explicit(x:&dyn Pick<def::Tag, Option<def::Tag>, 4>) { x.pick(); }
fn local<X: Pick<Tag>>(x:X) { x.pick(); }
fn other(x:&dyn Pick<Tag, Option<Tag>, 5>) { x.pick(); }
fn infer(x:&C) { Pick::pick(x); }
fn selected(x:&B) { Pick::<Tag>::pick(x); }
trait Child: Pick<Tag> {}
impl Child for B {}
fn child(x:&dyn Child) { x.pick(); }";
    for (caller, expected) in [
        ("implicit", 10),
        ("explicit", 10),
        ("local", 11),
        ("other", 12),
        ("infer", 12),
        ("selected", 11),
        ("child", 11),
    ] {
        assert_eq!(rust_lines(lib, caller), [3, expected], "{caller}");
    }
}

#[test]
fn rust_nested_caller_parameters_share_one_substitution() {
    let lib = "trait Fetch<A,B> { fn fetch(&self); }
struct Store<T>(T);
impl<T> Fetch<T,Option<T>> for Store<T> { fn fetch(&self) {} }
impl Fetch<u8,Option<u16>> for Store<u16> { fn fetch(&self) {} }
struct Local;
impl Fetch<u16,Option<u16>> for Local { fn fetch(&self) {} }
fn repeated<T,X:Fetch<T,Option<T>>>(x:&X) { x.fetch(); }
fn split<U,V,X:Fetch<U,Option<V>>>(x:&X) { x.fetch(); }
fn fixed<X:Fetch<u8,Option<u16>>>(x:&X) { x.fetch(); }
fn nested<T,X:Fetch<u16,Option<T>>>(x:&X) { x.fetch(); }
fn concrete(x:&Store<u16>) { Fetch::<u8,Option<u16>>::fetch(x); }
fn opaque(x:&Store<u16>) { Fetch::<Missing,Option<u16>>::fetch(x); }
fn unknown(x:&Store<u16>) { Fetch::<u16,Option<Missing>>::fetch(x); }";
    assert_eq!(rust_lines(lib, "repeated"), [1, 3, 6]);
    assert_eq!(rust_lines(lib, "split"), [1, 3, 4, 6]);
    assert_eq!(rust_lines(lib, "fixed"), [1, 4]);
    assert_eq!(rust_lines(lib, "nested"), [1, 3, 6]);
    assert_eq!(rust_lines(lib, "concrete"), [1, 4]);
    assert_eq!(rust_lines(lib, "opaque"), [1]);
    assert_eq!(rust_lines(lib, "unknown"), [1]);
}

#[test]
fn rust_external_obligations_do_not_decide_between_implementations() {
    let lib = "trait Read { fn read(&self); }
struct Store<T>(T);
trait Local {}
impl Local for u8 {}
impl<T: Clone + Local> Read for Store<T> { fn read(&self) {} }
fn valid(x:&Store<u8>) { Read::read(x); }
fn wrong(x:&Store<u16>) { Read::read(x); }
trait Pick<T> { fn pick(&self, v:T); }
impl<T: Clone> Pick<u8> for Store<T> { fn pick(&self, _:u8) {} }
impl<T: Default> Pick<u16> for Store<T> { fn pick(&self, _:u16) {} }
fn inferred(x:&Store<u8>) { Pick::pick(x,1u8); }
fn exact(x:&Store<u8>) { Pick::<u16>::pick(x,1); }";
    assert_eq!(rust_lines(lib, "valid"), [1, 5]);
    assert_eq!(rust_lines(lib, "wrong"), [1]);
    assert_eq!(rust_lines(lib, "inferred"), [8]);
    assert_eq!(rust_lines(lib, "exact"), [8, 10]);
}

#[test]
fn rust_open_parameter_agrees_across_nested_bounds() {
    let lib = "trait Fetch<T> { fn fetch(&self); }
trait Mark<T> {}
struct A;
struct B;
impl Fetch<Option<u8>> for A { fn fetch(&self) {} }
impl Fetch<Option<u16>> for B { fn fetch(&self) {} }
impl Mark<u8> for A {}
impl Mark<u8> for B {}
fn same<T,X: Fetch<Option<T>> + Mark<T>>(x:X) { x.fetch(); }
fn split<T,U,X: Fetch<Option<T>> + Mark<U>>(x:X) { x.fetch(); }";
    assert_eq!(rust_lines(lib, "same"), [1, 5]);
    assert_eq!(rust_lines(lib, "split"), [1, 5, 6]);
}

#[test]
fn rust_nominal_defaults_inside_trait_arguments() {
    let lib = "mod types {
    pub struct Tag;
    pub struct Wrap<T = Tag, U = Option<T>, const N: usize = 4>(pub T, pub U);
    pub struct Outer<T = Wrap>(pub T);
}
use types::{Wrap,Outer};
struct Tag;
struct Small;
struct Other;
struct Wide;
trait Fetch<T = Option<Outer>> { fn fetch(&self); }
impl Fetch for Small { fn fetch(&self) {} }
impl Fetch<Option<Outer<Wrap<Tag>>>> for Other { fn fetch(&self) {} }
impl Fetch<Option<Outer<Wrap<Tag,Option<Tag>,5>>>> for Wide { fn fetch(&self) {} }
fn implicit(x:&dyn Fetch) { x.fetch(); }
fn explicit(x:&dyn Fetch<Option<Outer<Wrap<types::Tag,Option<types::Tag>,4>>>>) { x.fetch(); }
fn local(x:&dyn Fetch<Option<Outer<Wrap<Tag,Option<Tag>,4>>>>) { x.fetch(); }
fn wide(x:&dyn Fetch<Option<Outer<Wrap<Tag,Option<Tag>,5>>>>) { x.fetch(); }
fn named(x:&Small) { Fetch::<Option<Outer<Wrap>>>::fetch(x); }
fn opaque(x:&dyn Fetch<Option<Outer<Wrap<Missing>>>>) { x.fetch(); }";
    for (caller, line) in [
        ("implicit", 12),
        ("explicit", 12),
        ("local", 13),
        ("wide", 14),
        ("named", 12),
    ] {
        assert_eq!(rust_lines(lib, caller), [11, line], "{caller}");
    }
    assert_eq!(rust_lines(lib, "opaque"), [11]);
}

#[test]
fn rust_self_defaults_follow_the_candidate_through_nested_arguments() {
    let lib = "struct Wrap<T = u8>(T);
trait Join<T = Option<Self>, U = (T,Self)>: Sized { fn join(&self); }
impl<T> Join for Wrap<T> { fn join(&self) {} }
struct B;
impl Join<Option<B>,(Option<B>,B)> for B { fn join(&self) {} }
struct C;
impl Join<Option<B>,(Option<B>,B)> for C { fn join(&self) {} }
fn defaulted<X:Join>(x:X) { x.join(); }
fn explicit<X>(x:X) where X:Join<Option<X>,(Option<X>,X)> { x.join(); }
fn concrete<X:Join<Option<B>,(Option<B>,B)>>(x:X) { x.join(); }
fn named(x:&Wrap<u8>) { Join::<Option<Wrap>>::join(x); }
fn wrong(x:&Wrap<u16>) { Join::<Option<Wrap>>::join(x); }
trait Child: Join {}
impl Child for B {}
fn child<X:Child>(x:X) { x.join(); }";
    assert_eq!(rust_lines(lib, "defaulted"), [2, 3, 5]);
    assert_eq!(rust_lines(lib, "explicit"), [2, 3, 5]);
    assert_eq!(rust_lines(lib, "concrete"), [2, 5, 7]);
    assert_eq!(rust_lines(lib, "named"), [2, 3]);
    assert_eq!(rust_lines(lib, "wrong"), [2]);
    assert_eq!(rust_lines(lib, "child"), [2, 5]);
}

#[test]
fn rust_recursive_nominal_defaults_leave_the_specialization_unknown() {
    let lib = "struct A<T=B>(T);
struct B<T=A>(T);
trait Read<T=A> { fn read(&self); }
struct Item;
impl Read for Item { fn read(&self) {} }
fn cyclic(x:&dyn Read) { x.read(); }
fn nested(x:&dyn Read<B>) { x.read(); }
struct Done<T=Done<u8>>(T);
impl Read<Done> for Item { fn read(&self) {} }
fn finite(x:&dyn Read<Done<Done<u8>>>) { x.read(); }
fn inferred(x:&Item) { Read::read(x); }";
    assert_eq!(rust_lines(lib, "cyclic"), [3]);
    assert_eq!(rust_lines(lib, "nested"), [3]);
    assert_eq!(rust_lines(lib, "finite"), [3, 9]);
    assert_eq!(rust_lines(lib, "inferred"), [3, 9]);
}

#[test]
fn rust_self_arguments_keep_the_lexical_owner() {
    let lib = "trait Pick<T=Self> { fn pick(&self); }
struct Host<T=u8>(T);
struct Peer;
struct Wide;
impl Pick<Self> for Peer { fn pick(&self) {} }
impl Pick<Host> for Peer { fn pick(&self) {} }
impl Pick<Host<u16>> for Wide { fn pick(&self) {} }
impl Host<u8> {
    fn erased(x:&dyn Pick<Self>) { x.pick(); }
    fn named(x:&Peer) { Pick::<Self>::pick(x); }
    fn qualified<T:Pick<Self>>(x:&T) { <T as Pick<Self>>::pick(x); }
    fn defaulted<T:Pick>(x:&T) { x.pick(); }
}
impl Host<u16> {
    fn other(x:&dyn Pick<Self>) { x.pick(); }
}
trait Caller: Sized {
    fn open(x:&dyn Pick<Self>) { x.pick(); }
}
impl Caller for Host {
    fn open(x:&dyn Pick<Self>) { x.pick(); }
}";
    for from in ["Host.erased", "Host.named", "Host.qualified", "Host.open"] {
        assert_eq!(rust_lines(lib, from), [1, 6], "{from}");
    }
    assert_eq!(rust_lines(lib, "Host.defaulted"), [1, 5]);
    assert_eq!(rust_lines(lib, "Host.other"), [1, 7]);
    assert_eq!(rust_lines(lib, "Caller.open"), [1]);
}

#[test]
fn rust_owner_arguments_survive_fields_predicates_and_nested_scopes() {
    let lib = "trait Check<T> { fn check(&self); }
struct A { value: Box<dyn Check<Self>> }
struct B;
struct C;
impl Check<B> for B { fn check(&self) {} }
impl Check<A> for C { fn check(&self) {} }
impl A {
    fn field(&self) { self.value.check(); }
    fn local(x:&C) { let y:&dyn Check<Self> = x; y.check(); }
}
struct Wrap<T>(T);
impl<T: Check<Self>> Wrap<T> { fn run(&self) {} }
impl Check<Wrap<C>> for C { fn check(&self) {} }
fn good(x:&Wrap<C>) { x.run(); }
fn wrong(x:&Wrap<B>) { x.run(); }
trait Nested<T> { fn see(&self); }
impl Nested<Option<A>> for C { fn see(&self) {} }
impl Nested<Option<B>> for B { fn see(&self) {} }
impl A {
    fn nested<T:Nested<Option<Self>>>(x:T) { x.see(); }
    fn closure(x:&C) { let _f = || Nested::<Option<Self>>::see(x); }
}";
    for from in ["A.field", "A.local"] {
        assert_eq!(rust_lines(lib, from), [1, 6], "{from}");
    }
    assert_eq!(rust_lines(lib, "good"), [12]);
    assert!(rust_lines(lib, "wrong").is_empty());
    for from in ["A.nested", "A.closure"] {
        assert_eq!(rust_lines(lib, from), [16, 17], "{from}");
    }
}

#[test]
fn rust_lexical_self_in_trait_objects_uses_the_instantiated_owner() {
    let lib = "trait Check<T> { fn check(&self); }
struct Host<T> { tag:T, value: Box<dyn Check<Self>> }
struct A;
struct B;
impl Check<Host<u8>> for A { fn check(&self) {} }
impl Check<Host<u16>> for B { fn check(&self) {} }
impl<T> Host<T> {
    fn view(&self) -> &dyn Check<Self> { &*self.value }
}
fn field(x:&Host<u8>) { x.value.check(); }
fn result(x:&Host<u16>) { x.view().check(); }";
    assert_eq!(rust_lines(lib, "field"), [1, 5]);
    assert_eq!(rust_lines(lib, "result"), [1, 6, 8]);
}

fn check_collection_calls(sources: &[(&str, &str)], expected: &[(&str, &str)]) {
    let sources: Vec<_> = sources
        .iter()
        .map(|&(path, src)| (path, src.as_bytes()))
        .collect();
    let edges = rust_calls(&sources);
    let found: Vec<_> = edges
        .iter()
        .map(|(from, to)| {
            (
                from.as_str(),
                to.split_once('@').map_or(to.as_str(), |(name, _)| name),
            )
        })
        .collect();
    let mut expected = expected.to_vec();
    expected.sort();
    assert_eq!(found, expected);
}

#[test]
fn rust_loop_variables_have_the_element_type() {
    check_collection_calls(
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
fn rust_loop_trait_that_gives_its_collection_iter_can_yield_anything() {
    check_collection_calls(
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
fn rust_loop_trait_that_gives_every_type_iter_can_yield_anything() {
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
        check_collection_calls(
            &[("src/lib.rs", &code)],
            &[("other", "Item.ping"), ("plain", "Item.ping")],
        );
    }
    // A type of two letters from another crate is no type parameter.
    check_collection_calls(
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
fn rust_loop_element_requires_a_position_even_when_the_index_is_a_name() {
    let lib = "
pub struct Item;
impl Item { pub fn ping(&self) {} }
pub trait Batch { fn ping(&self); }
impl Batch for [Item] { fn ping(&self) {} }
pub fn typed(items: &[Item], n: usize) { items[(n)].ping(); }
pub fn literal(items: &[Item]) { let n = 1; let i = n; items[i].ping(); }
pub fn range(items: &[Item], n: std::ops::Range<usize>) { items[n].ping(); }
pub fn shadow(items: &[Item], n: usize) { let n = 0..2; items[n].ping(); }
pub fn missing(items: &[Item]) { items[unknown()].ping(); }
pub fn part(items: &[Item]) { let r = 0..2; items[r][0].ping(); }
";
    check_collection_calls(
        &[("src/lib.rs", lib)],
        &[
            ("typed", "Item.ping"),
            ("literal", "Item.ping"),
            ("part", "Item.ping"),
        ],
    );
}

#[test]
fn rust_loop_named_subscripts_distinguish_slices_and_elements_in_get() {
    let lib = "trait Item { fn ping(&self); }
fn position(xs: Vec<Box<dyn Item>>, i: usize) { xs.get(i).unwrap().ping(); }
fn range(xs: Vec<Box<dyn Item>>, i: std::ops::Range<usize>) { xs.get(i).unwrap().ping(); }
fn part(mut xs: Vec<Box<dyn Item>>) { let i = 0..2; xs.get_mut(i).unwrap()[0].ping(); }";
    check_collection_calls(
        &[("src/lib.rs", lib)],
        &[("position", "Item.ping"), ("part", "Item.ping")],
    );
}

#[test]
fn rust_loop_positions_follow_local_types_and_scoped_items() {
    let lib = b"
pub trait Tick { fn tick(&self); }
const START: usize = 0;
fn offset() -> usize { 0 }
fn span() -> std::ops::Range<usize> { 0..1 }
fn next(v: Vec<Box<dyn Tick>>, i: usize) { v[i + 1].tick() }
fn named(v: Vec<Box<dyn Tick>>) { v[START].tick() }
fn calculated(v: Vec<Box<dyn Tick>>) { v[offset()].tick() }
fn get_next(v: Vec<Box<dyn Tick>>, i: usize) { v.get(i + 1).unwrap().tick() }
fn get_named(v: Vec<Box<dyn Tick>>) { v.get(START).unwrap().tick() }
fn get_offset(v: Vec<Box<dyn Tick>>) { v.get(offset()).unwrap().tick() }
fn each(v: &[Box<dyn Tick>]) { for i in 0..v.len() { v[i].tick() } }
fn updated(mut v: Vec<Box<dyn Tick>>, i: usize) {
    let start = START;
    let at = offset();
    let index = (i + start) * 2 + at;
    v.get_mut(index).unwrap().tick()
}
fn last(v: &[Box<dyn Tick>]) { v[v.len() - 1].tick() }
fn nested(v: &[Box<dyn Tick>]) { const K: usize = 1; fn slot() -> usize { 0 } v[K + slot()].tick() }
fn hidden(v: &[Box<dyn Tick>]) { const START: std::ops::Range<usize> = 0..1; v[START].tick() }
fn shadow(v: &[Box<dyn Tick>]) { let offset = span; v[offset()].tick() }
fn replaced(v: &[Box<dyn Tick>]) { fn offset() -> std::ops::Range<usize> { 0..1 } v.get(offset()).unwrap().tick() }
fn unknown(v: &[Box<dyn Tick>], i: usize) { v[i + other()].tick() }
fn part(v: &[Box<dyn Tick>]) { v.get(span()).unwrap().tick() }
fn opaque(v: &[Box<dyn Tick>], w: Other) { v[w.len()].tick() }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "calculated",
            "each",
            "get_named",
            "get_next",
            "get_offset",
            "last",
            "named",
            "nested",
            "next",
            "updated"
        ]
    );
}

#[test]
fn rust_loop_only_visible_iterator_traits_change_the_element() {
    let lib = b"
pub trait Tick { fn tick(&self); }
mod private {
    trait Iter { fn iter(self); }
    impl<T> Iter for Vec<T> { fn iter(self) {} }
}
mod adapters {
    pub trait Spare {}
    pub trait Custom { fn iter(self) -> std::option::IntoIter<()>; }
    impl<T> Custom for Vec<T> { fn iter(self) -> std::option::IntoIter<()> { None.into_iter() } }
}
fn outside(xs: Vec<Box<dyn Tick>>) { for x in xs.iter() { x.tick(); } }
fn imported(xs: Vec<Box<dyn Tick>>) { use adapters::Custom; for x in xs.iter() { x.tick(); } }
fn alias(xs: Vec<Box<dyn Tick>>) { use adapters::Custom as Other; for x in xs.iter() { x.tick(); } }
fn glob(xs: Vec<Box<dyn Tick>>) { use adapters::*; for x in xs.iter() { x.tick(); } }
fn after(xs: Vec<Box<dyn Tick>>) { { use adapters::Custom; } for x in xs.iter() { x.tick(); } }
fn anonymous(xs: Vec<Box<dyn Tick>>) { use adapters::Custom as _; for x in xs.iter() { x.tick(); } }
fn grouped(xs: Vec<Box<dyn Tick>>) { use adapters::{Custom as _, Spare as _}; struct Custom; for x in xs.iter() { x.tick(); } }
fn inner(xs: Vec<Box<dyn Tick>>) { use adapters::Custom as _; { mod adapters {} for x in xs.iter() { x.tick(); } } }
fn unrelated(xs: Vec<Box<dyn Tick>>) { use adapters::Spare as _; for x in xs.iter() { x.tick(); } }
fn expired(xs: Vec<Box<dyn Tick>>) { { use adapters::Custom as _; } for x in xs.iter() { x.tick(); } }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for caller in ["outside", "after", "unrelated", "expired"] {
        assert_eq!(
            rust_targets(sources, caller, "tick"),
            ["Tick.tick"],
            "{caller}"
        );
    }
    for caller in ["imported", "alias", "glob", "anonymous", "grouped", "inner"] {
        assert!(rust_targets(sources, caller, "tick").is_empty(), "{caller}");
    }
}

#[test]
fn rust_loop_imported_traits_keep_their_declaring_scope() {
    let sources: &[(&str, &[u8])] = &[
        (
            "src/lib.rs",
            b"
mod adapters;
struct Item;
impl Item { fn ping(&self) {} }
fn named(xs: Vec<Item>) {
    use adapters::Iter;
    { struct Iter; for x in xs.iter() { x.ping(); } }
}
fn grouped(xs: Vec<Item>) {
    use adapters::Iter::{self as _};
    for x in xs.iter() { x.ping(); }
}
fn outside(xs: Vec<Item>) { for x in xs.iter() { x.ping(); } }
",
        ),
        (
            "src/adapters.rs",
            b"
pub trait Iter { fn iter(self) -> std::option::IntoIter<()>; }
impl<T> Iter for Vec<T> { fn iter(self) -> std::option::IntoIter<()> { None.into_iter() } }
",
        ),
    ];
    for caller in ["named", "grouped"] {
        assert!(rust_targets(sources, caller, "ping").is_empty(), "{caller}");
    }
    assert_eq!(rust_targets(sources, "outside", "ping"), ["Item.ping"]);
}

#[test]
fn rust_loop_borrows_preserve_factory_results_and_shadowing() {
    let lib = b"
struct Item;
impl Item { fn run(&self) {} }
trait Save { fn save(&self) {} }
impl Save for Item {}
struct Other;
impl Other { fn save(&self) {} fn run(&self) {} }
fn make() -> Item { Item }
fn items() -> Vec<Item> { vec![Item] }
fn borrowed() { let v = &make(); v.run(); v.save(); }
fn nested() { let v = &(&mut make()); v.save(); }
fn shared() { for v in &items() { v.run(); } }
fn mutable() { for v in &mut items() { v.run(); } }
fn alias() { let xs = &items(); for v in xs { v.run(); } }
fn position(xs: Vec<Item>) { let n = &0usize; xs[*n].run(); }
fn shadow(make: fn() -> Other) { let v = &make(); v.save(); }
fn hidden(items: fn() -> Vec<Other>) { for v in &items() { v.run(); } }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    for caller in ["borrowed", "shared", "mutable", "alias", "position"] {
        assert_eq!(
            rust_targets(sources, caller, "run"),
            ["Item.run"],
            "{caller}"
        );
    }
    for caller in ["borrowed", "nested"] {
        assert_eq!(
            rust_targets(sources, caller, "save"),
            ["Save.save"],
            "{caller}"
        );
    }
    assert!(rust_targets(sources, "shadow", "save").is_empty());
    assert!(rust_targets(sources, "hidden", "run").is_empty());
}

#[test]
fn rust_loop_mutable_iteration_requires_a_standard_mutable_iterator() {
    for collection in [
        "HashSet",
        "BTreeSet",
        "BinaryHeap",
        "VecDeque",
        "LinkedList",
    ] {
        let lib = format!(
            "
use std::collections::{collection};
struct Item;
impl Item {{ fn ping(&self) {{}} }}
trait Iter {{ fn iter_mut(&mut self) -> std::option::IntoIter<()>; }}
impl<T> Iter for {collection}<T> {{
    fn iter_mut(&mut self) -> std::option::IntoIter<()> {{ None.into_iter() }}
}}
fn read(xs: {collection}<Item>) {{ for x in xs.iter() {{ x.ping(); }} }}
fn write(mut xs: {collection}<Item>) {{ for x in xs.iter_mut() {{ x.ping(); }} }}
"
        );
        let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib.as_bytes())];
        assert_eq!(
            rust_targets(sources, "read", "ping"),
            ["Item.ping"],
            "{collection}"
        );
        let calls = rust_targets(sources, "write", "ping");
        if matches!(collection, "VecDeque" | "LinkedList") {
            assert_eq!(calls, ["Item.ping"], "{collection}");
        } else {
            assert!(calls.is_empty(), "{collection}");
        }
    }
}

#[test]
fn rust_loop_standard_iterator_follows_receiver_order() {
    for (collection, target, method, receiver, standard) in [
        ("VecDeque", "", "iter", "&self", true),
        ("VecDeque", "", "iter", "self: &Self", true),
        ("VecDeque", "", "iter", "self", false),
        ("VecDeque", "&", "iter", "self", true),
        ("VecDeque", "", "iter_mut", "&self", false),
        ("VecDeque", "", "iter_mut", "&mut self", true),
        ("Vec", "", "iter", "&self", false),
        ("Vec", "&", "iter", "self", false),
        ("Vec", "&", "iter", "&self", true),
    ] {
        let lib = format!(
            "
use std::collections::VecDeque;
pub struct Item;
impl Item {{ pub fn ping(&self) {{}} }}
pub trait Iter {{ fn {method}({receiver}) -> std::option::IntoIter<()>; }}
impl<T> Iter for {target}{collection}<T> {{
    fn {method}({receiver}) -> std::option::IntoIter<()> {{ None.into_iter() }}
}}
fn run(mut xs: {collection}<Item>) {{ for x in xs.{method}() {{ x.ping(); }} }}
"
        );
        let calls = rust_targets(&[("src/lib.rs", lib.as_bytes())], "run", "ping");
        assert_eq!(
            calls,
            if standard { vec!["Item.ping"] } else { vec![] },
            "{lib}"
        );
    }
}

#[test]
fn rust_loop_borrowed_receiver_can_reach_the_inherent_method_first() {
    let lib = b"
use std::collections::VecDeque;
struct Item;
impl Item { fn ping(&self) {} }
mod adapters {
    use std::collections::VecDeque;
    pub trait Iter { fn iter(self) -> std::option::IntoIter<()>; }
    impl<T> Iter for VecDeque<T> { fn iter(self) -> std::option::IntoIter<()> { None.into_iter() } }
}
use adapters::Iter as _;
fn by_value(xs: VecDeque<Item>) { for x in xs.iter() { x.ping(); } }
fn borrowed(xs: &VecDeque<Item>) { for x in xs.iter() { x.ping(); } }
fn alias(xs: VecDeque<Item>) { let r = &xs; for x in r.iter() { x.ping(); } }
";
    let sources: &[(&str, &[u8])] = &[("src/lib.rs", lib)];
    assert!(rust_targets(sources, "by_value", "ping").is_empty());
    for caller in ["borrowed", "alias"] {
        assert_eq!(
            rust_targets(sources, caller, "ping"),
            ["Item.ping"],
            "{caller}"
        );
    }
}

#[test]
fn rust_loop_requires_a_standard_collection_binding() {
    for name in ["Vec", "VecDeque", "HashSet"] {
        for decl in [
            format!("struct {name}<T>(T);"),
            format!("use other::{name};"),
        ] {
            let lib = format!(
                "{decl}
struct Item;
impl Item {{ fn ping(&self) {{}} }}
fn looped(xs: {name}<Item>) {{ for x in xs {{ x.ping(); }} }}
fn borrowed(xs: {name}<Item>) {{ for x in xs.iter() {{ x.ping(); }} }}
fn indexed(xs: {name}<Item>) {{ xs[0].ping(); }}
fn standard(xs: std::collections::VecDeque<Item>) {{ for x in xs {{ x.ping(); }} }}
fn explicit(xs: std::vec::Vec<Item>) {{ xs[0].ping(); }}"
            );
            check_collection_calls(
                &[("src/lib.rs", &lib)],
                &[("standard", "Item.ping"), ("explicit", "Item.ping")],
            );
        }
    }
}

#[test]
fn rust_loop_projected_positions_follow_the_bound_type() {
    let lib = b"
use std::collections::VecDeque;
pub trait Tick { fn tick(&self); }
type Span = std::ops::Range<usize>;
struct Table { items: Vec<Box<dyn Tick>>, cursor: usize, span: Span }
impl Table {
    fn field(&self) { self.items[self.cursor].tick(); }
    fn offset(&self) { self.items.get(self.cursor + 1).unwrap().tick(); }
    fn slice(&self) { self.items[self.span].tick(); }
}
fn indirect(v: &[Box<dyn Tick>], i: &usize) { v[*i].tick(); }
fn slot(v: &[Box<dyn Tick>], p: (usize, Span)) { v[p.0].tick(); }
fn range(v: &[Box<dyn Tick>], p: (usize, Span)) { v[p.1].tick(); }
fn local(v: &[Box<dyn Tick>], p: (Span, usize)) { let (_, i) = p; v[i].tick(); }
fn param(v: &[Box<dyn Tick>], (i, _): (usize, Span)) { v.get(i).unwrap().tick(); }
fn hidden(v: &[Box<dyn Tick>], i: usize, p: (Span, usize)) { let (i, _) = p; v[i].tick(); }
fn enumerate(v: &[Box<dyn Tick>]) { for (i, _) in v.iter().enumerate() { v[i].tick(); } }
fn counted(v: &[Box<dyn Tick>]) { for (n, x) in v.iter().enumerate() { v.get(n).unwrap().tick(); } }
fn opaque(v: &[Box<dyn Tick>], xs: Other) { for (i, _) in xs.enumerate() { v[i].tick(); } }
fn deque(v: VecDeque<Box<dyn Tick>>) { v[unknown()].tick(); }
fn unknown_slot(v: &[Box<dyn Tick>]) { v[unknown()].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "Table.field",
            "Table.offset",
            "counted",
            "deque",
            "enumerate",
            "indirect",
            "local",
            "param",
            "slot"
        ]
    );
}

#[test]
fn rust_loop_lengths_are_positions_independent_of_bounds() {
    let lib = b"
pub trait Tick {fn tick(&self);}
pub struct Store {items: Vec<Box<dyn Tick>>, more: Vec<Box<dyn Tick>>}
pub struct Shelf { inner: Store, rows: Vec<Store> }
impl Store {
 pub fn field(&self){self.items[self.items.len()-1].tick()}
 pub fn get(&self){self.items.get(self.items.len()-1).unwrap().tick()}
 pub fn saved(&mut self){let n=self.items.len();self.items.get_mut(n-1).unwrap().tick()}
 pub fn named(&self){let i=self.items.len()-1;self.items[i].tick()}
 pub fn parens(&self){(&self.items)[(&self.items).len()-1].tick()}
 pub fn alias(&self){let r=&self.items;r[r.len()-1].tick()}
 pub fn mixed_alias(&self){let r=&self.items;r[self.items.len()-1].tick()}
 pub fn wrong(&self){self.items[self.more.len()-1].tick()}
 pub fn stale(&self){let mut n=self.items.len();n=self.more.len();self.items[n-1].tick()}
 pub fn replaced(&mut self){let n=self.items.len();self.items=Vec::new();self.items[n-1].tick()}
 pub fn ordinary(&mut self){self.items.reverse();self.items[self.items.len()-1].tick()}
}
pub fn nested(s:&Shelf){s.inner.items[s.inner.items.len()-1].tick()}
pub fn new_row(s:&Shelf,mut i:usize){let n=s.rows[i].items.len();i+=1;s.rows[i].items[n-1].tick()}
pub fn row(s:&Shelf,i:usize){s.rows[i].items[s.rows[i].items.len()-1].tick()}
pub fn diffrow(s:&Shelf,i:usize,j:usize){s.rows[i].items[s.rows[j].items.len()-1].tick()}
pub fn literal(s:&Shelf){s.rows[0].items[s.rows[0].items.len()-1].tick()}
pub fn other(s:&Shelf){s.rows[0].items[s.rows[1].items.len()-1].tick()}
pub fn local(xs:&[Box<dyn Tick>]){xs[xs.len()-1].tick()}
pub fn deref(xs:&[Box<dyn Tick>]){(*xs)[(*xs).len()-1].tick()}
pub fn diff(xs:&[Box<dyn Tick>],ys:&[Box<dyn Tick>]){xs[ys.len()-1].tick()}
pub fn rebind(mut xs:Vec<Box<dyn Tick>>,ys:Vec<Box<dyn Tick>>){let i=xs.len()-1;xs=ys;xs[i].tick()}
pub fn shadow(xs:&[Box<dyn Tick>],ys:&[Box<dyn Tick>]){let i=xs.len()-1;let xs=ys;xs[i].tick()}
pub fn changed(xs:&[Box<dyn Tick>],ys:&[Box<dyn Tick>]){let mut i=xs.len()-1;i=ys.len()-1;xs[i].tick()}
pub fn range(xs:&[Box<dyn Tick>]){for x in &xs[..xs.len()-1] {x.tick()}}
pub fn pair(x:(&[Box<dyn Tick>],usize)){x.0[x.0.len()-1].tick()}
pub fn explicit(xs:&[Box<dyn Tick>],ys:&[Box<dyn Tick>]){let n:usize=ys.len();xs[n-1].tick()}
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    // The compiler selects Tick.tick even if the index may be out of bounds.
    assert_eq!(
        found,
        [
            "Store.alias",
            "Store.field",
            "Store.get",
            "Store.mixed_alias",
            "Store.named",
            "Store.ordinary",
            "Store.parens",
            "Store.replaced",
            "Store.saved",
            "Store.stale",
            "Store.wrong",
            "changed",
            "deref",
            "diff",
            "diffrow",
            "explicit",
            "literal",
            "local",
            "nested",
            "new_row",
            "other",
            "pair",
            "range",
            "rebind",
            "row",
            "shadow"
        ]
    );
}

#[test]
fn rust_loop_index_types_survive_writes_and_nested_lookups() {
    let lib = b"
pub trait Tick { fn tick(&self); }
struct Table { slots: Vec<usize>, rows: Vec<Vec<usize>>, items: Vec<Box<dyn Tick>> }
impl Table {
    fn field(&self) { self.items[self.slots[0]].tick(); }
    fn row(&self) { self.items.get(self.rows[0][1]).unwrap().tick(); }
}
fn increment(xs: &[Box<dyn Tick>]) { let mut i = 0; i += 1; xs[i].tick(); }
fn best(xs: &[Box<dyn Tick>], c: bool) {
    let mut best = 0;
    for j in 1..xs.len() { if c { best = j; } }
    xs[best].tick();
}
fn nested(xs: &[Box<dyn Tick>], positions: &[usize]) { xs[positions[0]].tick(); }
fn saved(xs: &[Box<dyn Tick>], p: &[usize]) { let q = p; let mut i = q[0]; i += 1; xs[i].tick(); }
fn mutable(xs: &mut [Box<dyn Tick>], p: &[usize]) { xs.get_mut(p[0]).unwrap().tick(); }
fn via_get(xs: &[Box<dyn Tick>], p: &[usize]) { xs[*p.get(0).unwrap()].tick(); }
fn offsets() -> Vec<usize> { vec![0] }
fn factory(xs: &[Box<dyn Tick>]) { xs[offsets()[0]].tick(); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn shadow(xs: &[Box<dyn Tick>], p: &[usize]) { let i = p[0]; let i = ..; xs[i].tick(); }
fn ranges(xs: &[Box<dyn Tick>], p: &[std::ops::RangeFull]) { xs[p[0]].tick(); }
struct Custom;
impl Custom { fn len(&self) -> std::ops::RangeFull { .. } }
impl std::ops::Index<usize> for Custom {
    type Output = std::ops::RangeFull;
    fn index(&self, _: usize) -> &Self::Output { &(..) }
}
fn custom(xs: &[Box<dyn Tick>], p: Custom) { xs[p[0]].tick(); }
fn misleading(xs: &[Box<dyn Tick>], p: Custom) { xs[p.len()].tick(); }
mod alternate {
    pub trait Span { fn len(&self) -> std::ops::RangeFull; }
    impl Span for [usize; 2] { fn len(&self) -> std::ops::RangeFull { .. } }
}
fn masked(xs: &[Box<dyn Tick>], p: [usize; 2]) { use alternate::Span as _; xs[p.len()].tick(); }
fn standard(xs: &[Box<dyn Tick>], p: [usize; 2]) { xs[p.len()-1].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "Table.field",
            "Table.row",
            "best",
            "factory",
            "increment",
            "mutable",
            "nested",
            "saved",
            "standard",
            "via_get"
        ]
    );
}

#[test]
fn rust_loop_inner_items_bind_throughout_the_block() {
    let lib = "
pub struct Order;
impl Order { pub fn settle(&self) {} }
pub struct Refund;
impl Refund { pub fn settle(&self) {} }
mod source {
    pub const VALUES: [super::Refund; 1] = [super::Refund];
    pub const items: [super::Refund; 1] = [super::Refund];
}
mod hidden { const items: [super::Refund; 1] = [super::Refund]; }
fn private(items: Vec<Order>) { { use hidden::*; for x in items { x.settle(); } } }
fn earlier(items: Vec<Order>) {
    { const items: [Refund; 1] = [Refund]; for x in items { x.settle(); } }
}
fn later(items: Vec<Order>) {
    { for x in items { x.settle(); } const items: [Refund; 1] = [Refund]; }
}
fn direct(items: Vec<Order>) {
    { static items: [Refund; 1] = [Refund]; items[0].settle(); }
}
fn alias(items: Vec<Order>) {
    { use source::VALUES as items; let rows = items; for x in rows { x.settle(); } }
}
fn glob(items: Vec<Order>) { { use source::*; for x in items { x.settle(); } } }
fn restored(items: Vec<Order>) {
    { const items: [Refund; 1] = [Refund]; }
    for x in items { x.settle(); }
}
fn type_only(items: Vec<Order>) { { type items = Refund; for x in items { x.settle(); } } }
fn unknown(items: Vec<Order>) { { use external::items; for x in items { x.settle(); } } }
";
    check_collection_calls(
        &[("src/lib.rs", lib)],
        &[
            ("private", "Order.settle"),
            ("earlier", "Refund.settle"),
            ("later", "Refund.settle"),
            ("direct", "Refund.settle"),
            ("alias", "Refund.settle"),
            ("glob", "Refund.settle"),
            ("restored", "Order.settle"),
            ("type_only", "Order.settle"),
        ],
    );
}

#[test]
fn rust_loop_dereferenced_indices_follow_the_pointee() {
    let lib = b"
pub trait Tick { fn tick(&self); }
fn boxed(v: &[Box<dyn Tick>], i: Box<usize>) { v[*i].tick(); }
fn nested(v: &[Box<dyn Tick>], i: &Box<usize>) { v[**i].tick(); }
fn saved(v: &[Box<dyn Tick>], i: Box<usize>) { let j = *i; v[j].tick(); }
fn shared(v: &[Box<dyn Tick>], i: std::sync::Arc<usize>) { v.get(*i).unwrap().tick(); }
fn counted(v: &[Box<dyn Tick>], i: std::rc::Rc<usize>) { v[*i + 1].tick(); }
fn typed(v: &[Box<dyn Tick>], p: &[Box<usize>]) { v[*p[0]].tick(); }
fn borrowed(v: &[Box<dyn Tick>], p: &[Box<usize>]) { v[**p.get(0).unwrap()].tick(); }
fn literal(v: &[Box<dyn Tick>]) { let i = 0; let j = &i; v[*j].tick(); }
fn position(v: &[Box<dyn Tick>], i: std::ops::RangeFull) { { const i: usize = 0; v[i].tick(); } }
pub trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn hidden(v: &[Box<dyn Tick>], i: usize) { { const i: std::ops::RangeFull = ..; v[i].tick(); } }
fn range(v: &[Box<dyn Tick>], i: Box<std::ops::RangeFull>) { v[*i].tick(); }
mod custom {
    pub struct Box<T>(T);
    impl<T> std::ops::Deref for Box<T> {
        type Target = std::ops::RangeFull;
        fn deref(&self) -> &Self::Target { &(..) }
    }
}
fn disguised(v: &[Box<dyn Tick>], i: custom::Box<usize>) { v[*i].tick(); }
fn foreign(v: &[Box<dyn Tick>], i: other::Box<usize>) { v[*i].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "borrowed", "boxed", "counted", "literal", "nested", "position", "saved", "shared",
            "typed"
        ]
    );
}

#[test]
fn rust_loop_globs_hide_only_matching_values() {
    let lib = "
struct Order;
impl Order { fn settle(&self) {} }
enum Kind { First, Second }
enum Hide { item }
impl Hide { fn settle(&self) {} }
fn unrelated(o: Order) { use Kind::*; o.settle(); }
fn closer(item: Order) { use Hide::*; item.settle(); }
fn outer(o: Order) { let x = o; { use std::io::prelude::*; x.settle(); } }
fn param(o: Order) { use std::io::*; o.settle(); }
fn using(v: Vec<Order>) { use Kind::*; for x in v { x.settle(); } }
fn index(v: &[Order], i: usize) { use Kind::*; v[i].settle(); }
";
    check_collection_calls(
        &[("src/lib.rs", lib)],
        &[
            ("closer", "Hide.settle"),
            ("index", "Order.settle"),
            ("outer", "Order.settle"),
            ("param", "Order.settle"),
            ("unrelated", "Order.settle"),
            ("using", "Order.settle"),
        ],
    );
}

#[test]
fn rust_loop_pointer_dispatch_does_not_prove_an_index_target() {
    let lib = "
struct Foo;
impl Foo { fn run(&self) {} }
fn boxed(x: outside::Box<Foo>) { x.run(); }
fn arc(x: outside::Arc<Foo>) { x.run(); }
fn counted(x: outside::Rc<Foo>) { x.run(); }
fn unknown(xs: &[Foo], i: outside::Arc<usize>) { xs[*i].run(); }
";
    check_collection_calls(
        &[("src/lib.rs", lib)],
        &[
            ("arc", "Foo.run"),
            ("boxed", "Foo.run"),
            ("counted", "Foo.run"),
        ],
    );
}

#[test]
fn rust_loop_method_indices_use_the_declared_result() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
struct Cursor(usize);
impl Cursor {
    fn position(&self) -> usize { self.0 }
    fn offset(&self, d: usize) -> usize { self.0 + d }
    fn nested(&self) -> &Self { self }
    fn span(&self) -> std::ops::RangeFull { .. }
}
fn method(xs: &[Box<dyn Tick>], c: Cursor) { xs[c.position()].tick(); }
fn arithmetic(xs: &[Box<dyn Tick>], c: Cursor) { xs.get(c.offset(2)+1).unwrap().tick(); }
fn nested(xs: &[Box<dyn Tick>], c: &Cursor) { xs[c.nested().position()].tick(); }
fn saved(xs: &[Box<dyn Tick>], c: Cursor) { let i = c.position(); xs[i].tick(); }
fn text(xs: &[Box<dyn Tick>], s: &str) { xs[s.len()].tick(); }
fn span(xs: &[Box<dyn Tick>], c: Cursor) { xs[c.span()].tick(); }
fn unknown(xs: &[Box<dyn Tick>], c: Other) { xs[c.position()].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(found, ["arithmetic", "method", "nested", "saved", "text"]);
}

#[test]
fn rust_loop_qualified_indices_use_the_selected_declaration() {
    let lib = b"
pub trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod pos {
    pub fn next() -> usize { 0 }
    pub fn span() -> std::ops::RangeFull { .. }
    pub fn named<T>() -> usize { 0 }
    pub const INDEX: usize = 0;
    pub mod inner { pub fn slot() -> usize { 1 } }
    pub use self::inner::slot as select;
}
fn qualified(xs: &[Box<dyn Tick>]) { xs[pos::next()].tick(); }
fn global(xs: &[Box<dyn Tick>]) { xs[crate::pos::next()].tick(); }
fn nested(xs: &[Box<dyn Tick>]) { xs.get(self::pos::inner::slot()).unwrap().tick(); }
fn alias(xs: &[Box<dyn Tick>]) { use pos as p; xs[p::next()].tick(); }
fn saved(xs: &[Box<dyn Tick>]) { let i = pos::next(); xs[i].tick(); }
fn generic(xs: &[Box<dyn Tick>]) { xs[pos::named::<u8>()].tick(); }
fn reexport(xs: &[Box<dyn Tick>]) { xs[pos::select()].tick(); }
fn same(xs: &[Box<dyn Tick>]) { let next = || ..; xs[pos::next()].tick(); }
fn constant(xs: &[Box<dyn Tick>]) { xs[pos::INDEX].tick(); }
struct Cursor;
impl Cursor { fn next() -> usize { 0 } fn span() -> std::ops::RangeFull { .. } }
fn associated(xs: &[Box<dyn Tick>]) { xs[Cursor::next()].tick(); }
fn local(xs: &[Box<dyn Tick>]) {
    mod pos { pub fn next() -> std::ops::RangeFull { .. } }
    xs[pos::next()].tick();
}
fn stale(xs: &[Box<dyn Tick>]) { let i = pos::next(); let i = ..; xs[i].tick(); }
fn range(xs: &[Box<dyn Tick>]) { xs[pos::span()].tick(); }
fn other(xs: &[Box<dyn Tick>]) { xs[Cursor::span()].tick(); }
fn next() -> usize { 0 }
fn unknown(xs: &[Box<dyn Tick>]) { xs[absent::next()].tick(); }
mod uncertain {
    #[cfg(one)] pub fn next() -> usize { 0 }
    #[cfg(not(one))] pub fn next() -> std::ops::RangeFull { .. }
}
fn ambiguous(xs: &[Box<dyn Tick>]) { xs[uncertain::next()].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "alias",
            "associated",
            "constant",
            "generic",
            "global",
            "nested",
            "qualified",
            "reexport",
            "same",
            "saved"
        ]
    );
}

#[test]
fn rust_loop_primitive_shift_counts_do_not_determine_the_index_type() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod pos {
    pub fn next() -> usize { 0 }
    pub fn count() -> u16 { 1 }
    pub const DIST: i8 = 1;
}
fn shift(xs: &[Box<dyn Tick>], i: usize, n: u32) { xs[i >> n].tick(); }
fn left(xs: &[Box<dyn Tick>], i: usize, n: i8) { xs.get(i << n).unwrap().tick(); }
fn borrow(xs: &[Box<dyn Tick>], i: &usize, n: &u16) { xs[i >> n].tick(); }
fn saved(xs: &[Box<dyn Tick>], i: usize, n: u32) { let j = i >> n; xs[j].tick(); }
fn mixed(xs: &[Box<dyn Tick>], i: usize, n: u16) { xs[(i << (n + 1)) >> pos::count()].tick(); }
fn by_const(xs: &[Box<dyn Tick>], i: usize) { xs[i >> pos::DIST].tick(); }
fn cast(xs: &[Box<dyn Tick>], i: usize, n: u16) { xs[i >> (n as u32)].tick(); }
fn nested(xs: &[Box<dyn Tick>], i: usize, n: u32) { xs[i >> (n << 1u8)].tick(); }
fn indexed(xs: &[Box<dyn Tick>], i: usize, n: &[u8]) { xs[i >> n[0]].tick(); }
fn combined(xs: &[Box<dyn Tick>], n: u8) { xs[pos::next() << n].tick(); }
struct Count;
impl std::ops::Shr<Count> for usize {
    type Output = std::ops::RangeFull;
    fn shr(self, _: Count) -> Self::Output { .. }
}
impl std::ops::Shl<u32> for Count {
    type Output = std::ops::RangeFull;
    fn shl(self, _: u32) -> Self::Output { .. }
}
fn custom(xs: &[Box<dyn Tick>], i: usize, n: Count) { xs[i >> n].tick(); }
fn operand(xs: &[Box<dyn Tick>], i: Count, n: u32) { xs[i << n].tick(); }
fn replaced(xs: &[Box<dyn Tick>], i: usize, n: u32) { let n = Count; xs[i >> n].tick(); }
fn unknown(xs: &[Box<dyn Tick>], i: usize) { xs[i << missing()].tick(); }
fn wrong_type(xs: &[Box<dyn Tick>], n: usize) { xs[1u32 << n].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "borrow", "by_const", "cast", "combined", "indexed", "left", "mixed", "nested",
            "saved", "shift"
        ]
    );
}

#[test]
fn rust_loop_into_iter_stops_at_the_first_standard_receiver() {
    let lib = b"
struct Item;
impl Item { fn run(&self) {} }
struct Other;
impl Other { fn run(&self) {} }
mod adapters {
    use super::Other;
    pub trait Alt { fn into_iter(&self) -> [Other; 1]; }
    impl<T> Alt for &&Vec<T> { fn into_iter(&self) -> [Other; 1] { [Other] } }
    impl<T> Alt for &&[T] { fn into_iter(&self) -> [Other; 1] { [Other] } }
    pub trait Direct { fn into_iter(self) -> [Other; 1]; }
    impl<T> Direct for &&Vec<T> { fn into_iter(self) -> [Other; 1] { [Other] } }
}
fn auto(xs: &&Vec<Item>) { use adapters::Alt; for x in xs.into_iter() { x.run(); } }
fn slice(xs: &&[Item]) { use adapters::Alt; for x in xs.into_iter() { x.run(); } }
fn deeper(xs: &&&&Vec<Item>) { use adapters::Alt as _; for x in xs.into_iter() { x.run(); } }
fn inner(xs: &&&Vec<Item>) { use adapters::Direct; for x in xs.into_iter() { x.run(); } }
fn earlier(xs: &Vec<Item>) { use adapters::Direct; for x in xs.into_iter() { x.run(); } }
fn deref(xs: &&Vec<Item>) { use adapters::Alt; for x in (*xs).into_iter() { x.run(); } }
fn hidden(xs: &&Vec<Item>) { for x in xs.into_iter() { x.run(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let item: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.run@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(item, ["deref", "earlier", "hidden"]);
}

#[test]
fn rust_loop_unary_indices_require_primitive_integer_operands() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod pos { pub fn slot() -> usize { 0 } }
fn mask(xs: &[Box<dyn Tick>], i: usize) { xs[i & !1usize].tick(); }
fn inferred(xs: &[Box<dyn Tick>], i: usize) { xs[i & !1].tick(); }
fn saved(xs: &[Box<dyn Tick>], i: &usize) { let j = !i; xs.get(!j).unwrap().tick(); }
fn qualified(xs: &[Box<dyn Tick>]) { xs[!pos::slot()].tick(); }
fn count(xs: &[Box<dyn Tick>], i: usize, n: i32) { xs[i >> -n].tick(); }
struct Custom;
impl std::ops::Not for Custom { type Output = std::ops::RangeFull; fn not(self) -> Self::Output { .. } }
impl std::ops::Neg for Custom { type Output = std::ops::RangeFull; fn neg(self) -> Self::Output { .. } }
fn custom(xs: &[Box<dyn Tick>], i: Custom) { xs[!i].tick(); }
fn neg(xs: &[Box<dyn Tick>], i: Custom) { xs[-i].tick(); }
fn shadow(xs: &[Box<dyn Tick>], i: usize) { let i = Custom; xs[!i].tick(); }
fn unknown(xs: &[Box<dyn Tick>]) { xs[!missing()].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(found, ["count", "inferred", "mask", "qualified", "saved"]);
}

#[test]
fn rust_loop_module_factories_keep_their_target_and_return_provenance() {
    let lib = b"
struct Item;
impl Item { fn run(&self) {} }
struct Other;
impl Other { fn run(&self) {} }
fn build() -> Other { Other }
mod factory {
    use super::Item;
    pub fn build() -> Item { Item }
    pub fn items() -> Vec<Item> { vec![Item] }
    pub fn slot() -> usize { 0 }
}
fn direct() { factory::build().run(); }
fn alias() { use factory as f; f::build().run(); }
fn saved() { let x = factory::build(); x.run(); }
fn borrowed() { let x = &factory::build(); x.run(); }
fn indexed() { factory::items()[factory::slot()].run(); }
";
    let records = rust_call_records(&[("src/lib.rs", lib)]);
    for caller in ["direct", "alias", "saved", "borrowed", "indexed"] {
        let calls: Vec<_> = records
            .iter()
            .filter(|(from, to, _, _)| from == caller && to.contains(".run@"))
            .map(|(_, to, confidence, reason)| (to.as_str(), *confidence, reason.as_str()))
            .collect();
        let (confidence, reason) = if matches!(caller, "direct" | "alias") {
            (0.78, "method call resolved via returned receiver type")
        } else {
            (
                0.77,
                "method call resolved via assigned returned receiver type",
            )
        };
        assert_eq!(
            calls,
            [("Item.run@src/lib.rs:3", confidence, reason)],
            "{caller}"
        );
    }
}

#[test]
fn rust_loop_index_results_share_one_integer_type() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod pos { pub fn slot() -> usize { 1 } }
struct Spot { i: usize }
fn conditional(xs: &[Box<dyn Tick>], flag: bool) {
    xs[if flag { 0usize } else { 1usize }].tick();
}
fn saved(xs: &[Box<dyn Tick>], flag: bool, i: usize) {
    let n = { if flag { i } else if i > 2 { pos::slot() } else { 0 } };
    xs.get(n).unwrap().tick();
}
fn arms(xs: &mut [Box<dyn Tick>], i: usize) {
    xs.get_mut(match i { 0 => return, n if n > 3 => n, _ => { 2 } }).unwrap().tick();
}
fn projected(xs: &[Box<dyn Tick>], flag: bool, a: Spot, b: Spot) {
    xs[(if flag { a } else { b }).i].tick();
}
fn borrowed(xs: &[Box<dyn Tick>], flag: bool, i: usize) {
    let k = if flag { &i } else { &0 };
    xs[*k].tick();
}
fn shifted(xs: &[Box<dyn Tick>], flag: bool, i: usize) {
    xs[i >> (if flag { 1u32 } else { 0 })].tick();
}
fn local(xs: &[Box<dyn Tick>], i: std::ops::RangeFull) {
    xs[{ let i = pos::slot(); i }].tick();
}
fn ranged(xs: &[Box<dyn Tick>], flag: bool) {
    xs[if flag { 0..1 } else { 1..2 }].tick();
}
fn shadow(xs: &[Box<dyn Tick>], i: usize) {
    xs[{ const i: std::ops::RangeFull = ..; i }].tick();
}
fn opaque(xs: &[Box<dyn Tick>], flag: bool) {
    xs[match flag { true => 0, false => missing() }].tick();
}
fn conflicting(xs: &[Box<dyn Tick>], flag: bool) {
    xs[if flag { 0usize } else { 1u32 }].tick();
}
fn mixed(xs: &[Box<dyn Tick>], flag: bool) {
    xs[if flag { 0usize } else { .. }].tick();
}
fn terminated(xs: &[Box<dyn Tick>]) { xs[{ 0usize; }].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "arms",
            "borrowed",
            "conditional",
            "local",
            "projected",
            "saved",
            "shifted"
        ]
    );
}

#[test]
fn rust_loop_index_projections_follow_the_success_value() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
struct Cursor<T> { at: Option<T> }
impl<T> Cursor<T> { fn index(self) -> Option<T> { self.at } }
fn slot() -> Option<usize> { Some(1) }
fn optional(xs: &[Box<dyn Tick>], i: Option<usize>) -> Option<()> {
    xs[i?].tick(); Some(())
}
fn result(xs: &[Box<dyn Tick>], i: Result<usize, ()>) -> Result<(), ()> {
    xs[i?].tick(); Ok(())
}
fn saved(xs: &[Box<dyn Tick>]) -> Option<()> {
    let i = slot()?; let j = i; xs[j + 1].tick(); Some(())
}
fn nested(xs: &[Box<dyn Tick>], i: Option<Cursor<usize>>) -> Option<()> {
    xs[i?.at?].tick(); Some(())
}
fn method(xs: &[Box<dyn Tick>], i: Cursor<usize>) -> Option<()> {
    xs.get(i.index()?)?.tick(); Some(())
}
fn branch(xs: &[Box<dyn Tick>], flag: bool, i: Option<usize>) -> Option<()> {
    let j = (if flag { i } else { None })?; xs[j].tick(); Some(())
}
fn reference(xs: &mut [Box<dyn Tick>], positions: &[usize]) -> Option<()> {
    let i = positions.first()?; xs.get_mut(*i)?.tick(); Some(())
}
fn copied(xs: &[Box<dyn Tick>], positions: &[usize]) -> Option<()> {
    xs[positions.get(0).copied()?].tick(); Some(())
}
fn range(xs: &[Box<dyn Tick>], i: Option<std::ops::RangeFull>) -> Option<()> {
    xs[i?].tick(); Some(())
}
fn span(xs: &[Box<dyn Tick>], i: Result<std::ops::RangeFull, ()>) -> Result<(), ()> {
    xs.get(i?).unwrap().tick(); Ok(())
}
fn shadow(xs: &[Box<dyn Tick>], i: Option<usize>) -> Option<()> {
    let i: Option<std::ops::RangeFull> = None; xs[i?].tick(); Some(())
}
fn opaque(xs: &[Box<dyn Tick>], flag: bool, i: Option<usize>, None: Unknown) -> Option<()> {
    xs[(if flag { i } else { None })?].tick(); Some(())
}
fn missing(xs: &[Box<dyn Tick>], i: Unknown<usize>) -> Option<()> {
    xs[i?].tick(); Some(())
}
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "branch",
            "copied",
            "method",
            "nested",
            "optional",
            "reference",
            "result",
            "saved"
        ]
    );
}

#[test]
fn rust_loop_const_parameters_are_scoped_value_bindings() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn at<const I: usize>(xs: &[Box<dyn Tick>]) { xs[I].tick(); }
fn local<const I: usize>(xs: &[Box<dyn Tick>]) { let j = I; xs.get(j).unwrap().tick(); }
struct Group<const I: usize>;
impl<const I: usize> Group<I> {
    fn member(&self, xs: &[Box<dyn Tick>]) { xs[I].tick(); }
    fn mixed<const J: usize>(xs: &[Box<dyn Tick>]) { xs[I + J].tick(); }
}
trait Shelf<const I: usize> {
    fn defaulted(xs: &[Box<dyn Tick>]) { xs[I].tick(); }
}
fn shadow<const I: usize>(xs: &[Box<dyn Tick>]) {
    { const I: std::ops::RangeFull = ..; xs[I].tick(); }
}
fn restored<const I: usize>(xs: &[Box<dyn Tick>]) {
    { const I: std::ops::RangeFull = ..; let _ = I; }
    xs[I].tick();
}
fn wrong<const I: u32>(xs: &[Box<dyn Tick>]) { xs[I].tick(); }
fn unknown(xs: &[Box<dyn Tick>]) { xs[I].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let mut found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.rsplit('.').next().unwrap_or_default())
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        ["at", "defaulted", "local", "member", "mixed", "restored"]
    );
}

#[test]
fn rust_loop_for_and_next_consume_the_same_item_type() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn direct(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in &ids { xs[*i].tick(); } }
fn shared(xs: &[Box<dyn Tick>], ids: &[usize]) { for i in ids.iter() { xs[*i].tick(); } }
fn mutable(xs: &[Box<dyn Tick>], ids: &mut [usize]) { for i in ids.iter_mut() { xs[*i].tick(); } }
fn owned(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in ids.into_iter() { xs[i].tick(); } }
fn borrowed(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in (&ids).into_iter() { xs[*i].tick(); } }
fn pattern(xs: &[Box<dyn Tick>], ids: &[usize]) { for &i in ids { xs[i].tick(); } }
fn pairs(xs: &[Box<dyn Tick>], ids: &[(usize,)]) { for (i,) in ids { xs[*i].tick(); } }
fn layers(xs: &[Box<dyn Tick>], ids: &[&usize]) { for i in ids.iter() { xs[**i].tick(); } }
fn next(xs: &[Box<dyn Tick>], ids: &[usize]) -> Option<()> { xs[*ids.iter().next()?].tick(); Some(()) }
fn cloned(xs: &[Box<dyn Tick>], ids: &[usize]) -> Option<()> { xs[ids.iter().next().cloned()?].tick(); Some(()) }
fn copied(xs: &[Box<dyn Tick>], ids: &[usize]) -> Option<()> { xs[ids.iter().copied().next()?].tick(); Some(()) }
fn saved(xs: &[Box<dyn Tick>], ids: &[usize]) { let it = ids.iter(); for (_, i) in it.enumerate() { xs[*i].tick(); } }
fn span(xs: &[Box<dyn Tick>], ids: &[std::ops::RangeFull]) { for i in ids { xs[*i].tick(); } }
fn wrong(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in ids { xs[*i].tick(); } }
fn extra(xs: &[Box<dyn Tick>], ids: &[usize]) { for i in ids { xs[**i].tick(); } }
fn unconsumed(xs: &[Box<dyn Tick>], ids: &[usize]) { for i in ids { xs[i].tick(); } }
fn invalid(xs: &[Box<dyn Tick>], ids: Vec<usize>) { xs[ids.into_iter().next().copied().unwrap()].tick(); }
fn invalid_copy(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in ids.into_iter().copied() { xs[i].tick(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "borrowed", "cloned", "copied", "direct", "layers", "mutable", "next", "owned",
            "pairs", "pattern", "saved", "shared"
        ]
    );
}

#[test]
fn rust_loop_pattern_bindings_keep_their_inferred_reference_mode() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn borrowed(xs: &[Box<dyn Tick>], o: Option<usize>) { if let Some(i) = &o { xs[*i].tick(); } }
fn nested(xs: &[Box<dyn Tick>], o: &Option<Option<usize>>) { if let Some(Some(i)) = o { xs[*i].tick(); } }
fn layered(xs: &[Box<dyn Tick>], o: &Option<&usize>) { if let Some(i) = o { xs[**i].tick(); } }
fn pair(xs: &[Box<dyn Tick>], o: &(Option<usize>,)) { if let (Some(i),) = o { xs[*i].tick(); } }
fn mutable(xs: &[Box<dyn Tick>], r: &mut Result<usize, ()>) { match r { Ok(i) => xs[*i].tick(), _ => () } }
fn explicit(xs: &[Box<dyn Tick>], o: &Option<usize>) { if let &Some(i) = o { xs[i].tick(); } }
fn by_ref(xs: &[Box<dyn Tick>], o: Option<usize>) { if let Some(ref i) = o { xs[*i].tick(); } }
fn value(xs: &[Box<dyn Tick>], o: &Option<usize>) { xs[o.unwrap()].tick(); }
fn deref_value(xs: &[Box<dyn Tick>], o: &Option<usize>) { xs[*o.unwrap()].tick(); }
fn missing(xs: &[Box<dyn Tick>], o: &Option<usize>) { if let Some(i) = o { xs[i].tick(); } }
fn range(xs: &[Box<dyn Tick>], o: &Option<std::ops::RangeFull>) { if let Some(i) = o { xs[*i].tick(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        ["borrowed", "by_ref", "explicit", "layered", "mutable", "nested", "pair", "value"]
    );
}

#[test]
fn rust_loop_associated_constant_indices_follow_the_declaring_type() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
struct Pos;
impl Pos {
    const START: usize = 0;
    const REF: &'static usize = &0;
    const NAMED: Slot = 0;
    fn local(xs: &[Box<dyn Tick>]) { xs[Self::START].tick(); }
}
type Slot = usize;
type Alias = Pos;
type Cursor = Alias;
type Recursive = Recursive;
mod inner {
    pub struct Pos;
    impl Pos { pub const START: std::ops::RangeFull = ..; pub const INDEX: usize = 0; }
}
use inner::Pos as Imported;
fn direct(xs: &[Box<dyn Tick>]) { xs[Pos::START].tick(); }
fn imported(xs: &[Box<dyn Tick>]) { xs[Imported::INDEX].tick(); }
fn qualified(xs: &[Box<dyn Tick>]) { xs[inner::Pos::INDEX].tick(); }
fn aliased(xs: &[Box<dyn Tick>]) { xs.get(Alias::START).unwrap().tick(); }
fn borrowed(xs: &[Box<dyn Tick>]) { xs[*Pos::REF].tick(); }
fn named(xs: &[Box<dyn Tick>]) { xs[Cursor::NAMED].tick(); }
fn cycle(xs: &[Box<dyn Tick>]) { xs[Recursive::START].tick(); }
fn range(xs: &[Box<dyn Tick>]) { xs[inner::Pos::START].tick(); }
fn missing(xs: &[Box<dyn Tick>]) { xs[Unknown::START].tick(); }
struct Conflict;
impl Conflict { const START: usize = 0; }
impl Conflict { const START: std::ops::RangeFull = ..; }
fn conflict(xs: &[Box<dyn Tick>]) { xs[Conflict::START].tick(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let mut found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Tick.tick@"))
        .map(|(from, _)| from.rsplit('.').next().unwrap_or_default())
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            "aliased",
            "borrowed",
            "direct",
            "imported",
            "local",
            "named",
            "qualified"
        ]
    );
}

#[test]
fn rust_loop_collection_projections_require_an_available_winning_method() {
    let lib = b"
use std::collections::{BTreeSet, BinaryHeap, HashSet, LinkedList, VecDeque};
struct Item;
impl Item { fn ping(&self) {} }
struct Other;
impl Other { fn ping(&self) {} }
trait Drain { fn drain(&mut self) -> Vec<Other> { vec![] } }
impl Drain for BTreeSet<Item> {}
impl Drain for LinkedList<Item> {}
impl Drain for VecDeque<Item> {}
impl Drain for [Item] {}
trait Early { fn drain(self) -> Vec<Other>; }
impl Early for Vec<Item> { fn drain(self) -> Vec<Other> { vec![] } }
fn absent(mut xs: BTreeSet<Item>) { for x in xs.drain() { x.ping(); } }
fn list(mut xs: LinkedList<Item>) { for x in xs.drain() { x.ping(); } }
fn slice(xs: &mut [Item]) { for x in xs.drain() { x.ping(); } }
fn inherent(mut xs: VecDeque<Item>) { for x in xs.drain(..) { x.ping(); } }
fn earlier(xs: Vec<Item>) { for x in xs.drain() { x.ping(); } }
fn hash(mut xs: HashSet<Item>) { for x in xs.drain() { x.ping(); } }
fn heap(mut xs: BinaryHeap<Item>) { for x in xs.drain() { x.ping(); } }
trait Lookup { fn get(&self, n: usize) -> Option<Other> { None } }
impl Lookup for Vec<Item> {}
impl Lookup for VecDeque<Item> {}
fn custom(xs: Vec<Item>) { xs.get(0).unwrap().ping(); }
fn own(xs: VecDeque<Item>) { xs.get(0).unwrap().ping(); }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.ping@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(found, ["hash", "heap", "inherent", "own"]);
}

fn rust_loop_index_targets(sources: &[(&str, &[u8])]) -> Vec<String> {
    rust_calls(sources)
        .into_iter()
        .filter_map(|(from, to)| to.starts_with("Tick.tick@").then_some(from))
        .collect()
}

#[test]
fn rust_loop_signature_references_survive_until_the_index_consumes_them() {
    let lib = b"
trait Tick { fn tick(&self); }
fn index() -> &'static usize { &0 }
fn twice() -> &'static &'static usize { &&0 }
fn pass<'a>(i: &'a usize) -> &'a usize { i }
struct Pos(usize);
impl Pos { fn slot(&self) -> &usize { &self.0 } }
fn direct(xs: &[Box<dyn Tick>]) { xs[*index()].tick(); }
fn saved(xs: &[Box<dyn Tick>]) { let i = self::index(); xs.get(*i).unwrap().tick(); }
fn layered(xs: &[Box<dyn Tick>]) { xs[**twice()].tick(); }
fn returned(xs: &[Box<dyn Tick>], i: &usize) { xs[*pass(i)].tick(); }
fn method(xs: &[Box<dyn Tick>], i: Pos) { xs[*i.slot()].tick(); }
fn cast(xs: &[Box<dyn Tick>], i: &usize) { xs[*(i as &usize)].tick(); }
fn missing(xs: &[Box<dyn Tick>]) { xs[index()].tick(); }
fn extra(xs: &[Box<dyn Tick>]) { xs[**index()].tick(); }
fn short(xs: &[Box<dyn Tick>]) { xs[*twice()].tick(); }
fn span() -> &'static std::ops::RangeFull { &.. }
fn slice(xs: &[Box<dyn Tick>]) { xs[*span()].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["cast", "direct", "layered", "method", "returned", "saved"]
    );
}

#[test]
fn rust_loop_only_matching_index_payloads_reach_the_call() {
    let lib = b"
trait Tick { fn tick(&self); }
struct Pos { cursor: Option<usize> }
impl Pos {
    fn field(&self, c: bool, xs: &[Box<dyn Tick>]) {
        let o = if c { self.cursor } else { None };
        if let Some(i) = o { xs[i].tick(); }
    }
}
fn borrowed(xs: &[Box<dyn Tick>], c: bool, v: Result<usize, ()>) {
    let o = match c { true => Err(()), false => v };
    if let Ok(i) = &o { xs[*i].tick(); }
}
fn literal(xs: &[Box<dyn Tick>], c: bool) {
    let o = if c { Some(0usize) } else { None };
    if let Some(i) = o { xs[i].tick(); }
}
fn fallible(xs: &[Box<dyn Tick>], c: bool, v: Result<usize, ()>) -> Result<(), ()> {
    xs[(if c { v } else { Err(()) })?].tick(); Ok(())
}
fn qualified(xs: &[Box<dyn Tick>], c: bool, v: Result<&usize, ()>) {
    let o = if c { v } else { std::result::Result::Err(()) };
    if let Ok(i) = o { xs[*i].tick(); }
}
fn mixed(xs: &[Box<dyn Tick>], c: bool, v: &[usize]) {
    let o = if c { v.iter().next() } else { Option::None };
    if let Some(i) = o { xs[*i].tick(); }
}
fn range(xs: &[Box<dyn Tick>], c: bool, v: Option<std::ops::RangeFull>) {
    let o = if c { None } else { v };
    if let Some(i) = o { xs[i].tick(); }
}
fn hidden(xs: &[Box<dyn Tick>], c: bool, v: Result<usize, ()>, Err: Unknown) {
    let o = if c { v } else { Err(()) };
    if let Ok(i) = o { xs[i].tick(); }
}
fn unknown(xs: &[Box<dyn Tick>], c: bool, v: Option<usize>) {
    let o = if c { v } else { mystery() };
    if let Some(i) = o { xs[i].tick(); }
}
";
    let mut found = rust_loop_index_targets(&[("src/lib.rs", lib)])
        .into_iter()
        .map(|n| n.rsplit('.').next().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    found.sort();
    assert_eq!(
        found,
        [
            "borrowed",
            "fallible",
            "field",
            "literal",
            "mixed",
            "qualified"
        ]
    );
}

#[test]
fn rust_loop_array_edition_changes_only_dot_into_iter() {
    let lib=b"
trait Tick { fn tick(&self); }
fn legacy(xs: &[Box<dyn Tick>], ids: [usize; 2]) { xs[*ids.into_iter().next().unwrap()].tick(); }
fn modern(xs: &[Box<dyn Tick>], ids: [usize; 2]) { xs[ids.into_iter().next().unwrap()].tick(); }
fn plain(xs: &[Box<dyn Tick>], ids: [usize; 2]) { for i in ids { xs[i].tick(); } }
fn borrowed(xs: &[Box<dyn Tick>], ids: [usize; 2]) { for i in &ids { xs[*i].tick(); } }
fn explicit(xs: &[Box<dyn Tick>], ids: [usize; 2]) { for i in IntoIterator::into_iter(ids) { xs[i].tick(); } }
fn qualified(xs: &[Box<dyn Tick>], ids: [usize; 2]) { xs[<[usize; 2] as IntoIterator>::into_iter(ids).next().unwrap()].tick(); }
fn shadow(xs: &[Box<dyn Tick>], ids: [usize; 2]) {
    struct IntoIterator;
    for i in IntoIterator::into_iter(ids) { xs[i].tick(); }
}
";
    for (edition, expected) in [
        ("", "legacy"),
        ("edition='2015'", "legacy"),
        ("edition='2018'", "legacy"),
        ("edition='2021'", "modern"),
        ("edition='2024'", "modern"),
        ("edition.workspace=true", "modern"),
    ] {
        let package = format!("[package]\nname='example'\n{edition}\n");
        let calls = rust_loop_index_targets(&[
            (
                "Cargo.toml",
                b"[workspace]\nmembers=['member']\n[workspace.package]\nedition='2021'\n",
            ),
            ("member/Cargo.toml", package.as_bytes()),
            ("member/src/lib.rs", lib),
        ]);
        assert_eq!(
            calls,
            ["borrowed", "explicit", expected, "plain", "qualified"],
            "{edition}"
        );
    }
}

#[test]
fn rust_loop_array_dot_iteration_uses_the_source_roots_edition() {
    let lib = b"
trait Tick { fn tick(&self); }
fn direct(ids: [Box<dyn Tick>; 2]) { ids.into_iter().next().unwrap().tick(); }
fn looped(ids: [Box<dyn Tick>; 2]) { for x in ids.into_iter() { x.tick(); } }
fn modern(xs: &[Box<dyn Tick>], ids: [usize; 2]) { xs[ids.into_iter().next().unwrap()].tick(); }
fn legacy(xs: &[Box<dyn Tick>], ids: [usize; 2]) { for i in ids.into_iter() { xs[*i].tick(); } }
fn neither(xs: &[Box<dyn Tick>], ids: [usize; 2]) { for i in ids.into_iter() { xs[**i].tick(); } }
fn ranged(xs: &[Box<dyn Tick>], ids: [std::ops::RangeFull; 2]) { for i in ids.into_iter() { xs[i].tick(); } }
";
    let either = ["direct", "legacy", "looped", "modern"];
    for path in ["lib.rs", "src/lib.rs", "standalone.rs"] {
        assert_eq!(rust_loop_index_targets(&[(path, lib)]), either, "{path}");
    }
    for edition in ["edition='future'", "edition.workspace=true"] {
        let package = format!("[package]\nname='app'\n{edition}\n");
        assert_eq!(
            rust_loop_index_targets(&[("Cargo.toml", package.as_bytes()), ("src/lib.rs", lib)]),
            either,
            "{edition}"
        );
    }
    let manifests: &[(&str, &[u8])] = &[
        ("Cargo.toml", b"[workspace]\n[workspace.package]\nedition='2021'\n"),
        ("one/Cargo.toml", b"[workspace]\n[workspace.package]\nedition='2018'\n"),
        ("one/app/Cargo.toml", b"[package]\nname='app'\nedition.workspace=true\n[lib]\nname='other'\npath='code/lib.rs'\n"),
        ("two/Cargo.toml", b"[package]\nname='app'\nedition.workspace=true\n[[bin]]\nname='tool'\npath='tool/root.rs'\n"),
    ];
    for (path, expected) in [
        ("one/app/code/lib.rs", ["direct", "legacy", "looped"]),
        ("two/src/lib.rs", ["direct", "looped", "modern"]),
        ("two/tests/suite.rs", ["direct", "looped", "modern"]),
        ("two/tool/root.rs", ["direct", "looped", "modern"]),
    ] {
        let mut files = manifests.to_vec();
        files.push((path, lib));
        assert_eq!(rust_loop_index_targets(&files), expected, "{path}");
    }
}

#[test]
fn rust_loop_unsized_range_iteration_selects_a_borrowed_receiver() {
    let lib=b"
trait Tick { fn tick(&self); }
fn slice(xs: &[Box<dyn Tick>], ids: &[usize]) { xs[*ids[..].into_iter().next().unwrap()].tick(); }
fn vector(xs: &[Box<dyn Tick>], ids: Vec<usize>) { for i in ids[1..].into_iter() { xs[*i].tick(); } }
fn array(xs: &[Box<dyn Tick>], ids: [usize; 2]) { xs[ids[..].into_iter().copied().next().unwrap()].tick(); }
fn saved(xs: &[Box<dyn Tick>], ids: Vec<usize>) { let s = ids.get(..).unwrap(); for i in s { xs[*i].tick(); } }
fn raw(xs: &[Box<dyn Tick>], ids: &[usize]) { xs[ids[..].into_iter().next().unwrap()].tick(); }
fn deep(xs: &[Box<dyn Tick>], ids: &[usize]) { xs[**ids[..].into_iter().next().unwrap()].tick(); }
fn range(xs: &[Box<dyn Tick>], ids: &[std::ops::RangeFull]) { xs[*ids[..].into_iter().next().unwrap()].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["array", "saved", "slice", "vector"]
    );
}

#[test]
fn rust_loop_index_aliases_bind_in_the_declaring_scope() {
    let lib = b"
trait Tick { fn tick(&self); }
type Offset = usize;
type Slot = Offset;
type Positions = Vec<Slot>;
type Cycle = Loop;
type Loop = Cycle;
type Span = std::ops::RangeFull;
struct Cursor { at: Slot }
impl Cursor { const FIRST: Slot = 0; fn position(&self) -> Slot { self.at } }
trait Read { type Index; fn read(xs: &[Box<dyn Tick>], i: Self::Index); }
impl Read for Cursor {
    type Index = Slot;
    fn read(xs: &[Box<dyn Tick>], i: Self::Index) { xs[i].tick(); }
}
const FIRST: Slot = 0;
fn offset() -> Slot { FIRST }
fn direct(xs: &[Box<dyn Tick>], i: Offset) { xs[i].tick(); }
fn field(xs: &[Box<dyn Tick>], c: Cursor) { xs[c.at].tick(); }
fn method(xs: &[Box<dyn Tick>], c: Cursor) { xs[c.position()].tick(); }
fn factory(xs: &[Box<dyn Tick>]) { xs[offset()].tick(); }
fn local(xs: &[Box<dyn Tick>]) { type Here = Slot; let i: Here = 0; xs[i].tick(); }
fn cast(xs: &[Box<dyn Tick>], i: u8) { xs[i as Slot].tick(); }
fn constant(xs: &[Box<dyn Tick>]) { xs[FIRST].tick(); }
fn nested(xs: &[Box<dyn Tick>], ids: Positions) { xs[ids[0]].tick(); }
fn borrowed(xs: &[Box<dyn Tick>], ids: &[Slot]) { for i in ids { xs[*i].tick(); } }
fn definition(xs: &[Box<dyn Tick>]) { type Offset = Span; let i: Slot = 0; xs[i].tick(); }
fn shadow(xs: &[Box<dyn Tick>]) { type Slot = Span; let i: Slot = ..; xs[i].tick(); }
fn generic<Slot>(xs: &[Box<dyn Tick>], i: Slot) { xs[i].tick(); }
fn recursive(xs: &[Box<dyn Tick>], i: Cycle) { xs[i].tick(); }
fn ranged(xs: &[Box<dyn Tick>], ids: &[Span]) { xs[ids[0]].tick(); }
fn missing(xs: &[Box<dyn Tick>], i: other::Offset) { xs[i].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "Cursor.read",
            "borrowed",
            "cast",
            "constant",
            "definition",
            "direct",
            "factory",
            "field",
            "local",
            "method",
            "nested"
        ]
    );
}

#[test]
fn rust_loop_unknown_edition_bounds_each_interpretation_independently() {
    // Each parameter costs two visits (binding and declared type).
    // Four rows with 30 arms, xs, ids and two scalar arms fill 256 visits.
    let mut lib = String::from("trait Tick { fn tick(&self); }\n");
    let arms = (0..29).map(|i| format!("{i} => n,")).collect::<String>();
    let row = format!("rows[match n {{ {arms} _ => n }}]");
    for (mode, prefix) in [("legacy", "*"), ("modern", "")] {
        for (order, first) in [("early", true), ("late", false)] {
            for extra in [2, 3] {
                let mut values = vec![row.as_str(); 4];
                values.extend(vec!["n"; extra]);
                let item = format!("{prefix}ids.into_iter().next().unwrap()");
                values.insert(if first { 0 } else { values.len() }, &item);
                let last = values.pop().expect("the generated match has a final arm");
                let arms = values
                    .iter()
                    .enumerate()
                    .map(|(i, v)| format!("{i} => {v},"))
                    .collect::<String>();
                lib.push_str(&format!("fn {mode}_{order}_{extra}(xs: &[Box<dyn Tick>], n: usize, rows: &[usize], ids: [usize; 2]) {{ xs[match n {{ {arms} _ => {last} }}].tick(); }}\n"));
            }
        }
    }
    assert_eq!(
        rust_loop_index_targets(&[("lib.rs", lib.as_bytes())]),
        [
            "legacy_early_2",
            "legacy_late_2",
            "modern_early_2",
            "modern_late_2"
        ]
    );
}

#[test]
fn rust_loop_reexports_follow_visible_declarations_in_both_namespaces() {
    let lib = b"
trait Tick { fn tick(&self); }
mod pos {
    pub type Offset = usize;
    pub const I: Offset = 0;
    pub fn slot() -> Offset { I }
}
mod api { pub use crate::pos::{I, Offset, slot}; }
mod named { pub use super::api::{I as AT, slot as pick, Offset as Index}; }
mod middle { pub use crate::named::*; }
mod facade { pub use crate::middle::*; }
mod left { pub use crate::api::I; }
mod right { pub use crate::pos::I; }
mod private { use crate::pos::I; }
mod outer {
    pub mod limited { pub(super) use crate::pos::I; }
    pub fn inside(xs: &[Box<dyn super::Tick>]) { xs[limited::I].tick(); }
}
use api::I;
fn direct(xs: &[Box<dyn Tick>]) { xs[I].tick(); }
fn grouped(xs: &[Box<dyn Tick>]) { use named::{AT as P, pick}; xs[P + pick()].tick(); }
fn qualified(xs: &[Box<dyn Tick>]) { xs[facade::AT].tick(); }
fn function(xs: &[Box<dyn Tick>]) { xs[facade::pick()].tick(); }
fn typed(xs: &[Box<dyn Tick>], i: facade::Index) { xs[i].tick(); }
fn glob(xs: &[Box<dyn Tick>]) { use facade::*; xs[AT].tick(); }
fn same(xs: &[Box<dyn Tick>]) { use left::*; use right::*; xs[I].tick(); }
fn via_type(xs: &[Box<dyn Tick>], i: usize) { { use named::Index as i; xs[i].tick(); } }
fn hidden(xs: &[Box<dyn Tick>]) { xs[private::I].tick(); }
fn outside(xs: &[Box<dyn Tick>]) { xs[outer::limited::I].tick(); }
fn shadow(xs: &[Box<dyn Tick>]) { const I: std::ops::RangeFull = ..; xs[I].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "direct",
            "function",
            "glob",
            "grouped",
            "inside",
            "qualified",
            "same",
            "typed",
            "via_type"
        ]
    );
}

#[test]
fn rust_loop_value_reexports_stop_at_cycles_and_conflicting_bindings() {
    let lib = b"
trait Tick { fn tick(&self); }
mod number { pub const N: usize = 0; pub fn slot() -> usize { N } }
mod span { pub const N: std::ops::RangeFull = ..; pub fn slot() -> std::ops::RangeFull { N } }
mod clash { pub use crate::number::*; pub use crate::span::*; }
mod a { pub use crate::b::N; }
mod b { pub use crate::a::N; }
mod unresolved { pub use other::N; }
mod select { pub use crate::span::*; pub use crate::number::N; }
fn selected(xs: &[Box<dyn Tick>]) { xs[select::N].tick(); }
fn ambiguous(xs: &[Box<dyn Tick>]) { xs[clash::N].tick(); }
fn function(xs: &[Box<dyn Tick>]) { use clash::slot; xs[slot()].tick(); }
fn cycle(xs: &[Box<dyn Tick>], n: usize) { { use a::N as n; xs[n].tick(); } }
fn unknown(xs: &[Box<dyn Tick>], n: usize) { { use unresolved::N as n; xs[n].tick(); } }
fn ranged(xs: &[Box<dyn Tick>]) { use span::N; xs[N].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["selected"]
    );
}

#[test]
fn rust_method_receivers_follow_only_visible_unambiguous_reexports() {
    let lib = b"
mod source { pub struct Device; impl Device { pub fn ping(&self) {} } }
mod other { pub struct Spare; impl Spare { pub fn ping(&self) {} } }
mod bridge { pub use crate::source::*; }
mod api { pub use crate::bridge::*; }
use api::*;
fn nested(x: Device) { x.ping(); }
mod parent {
    pub mod child {
        use crate::source::Device as Local;
        pub(super) use crate::source::Device as Limited;
        pub use crate::source::Device as Open;
        pub fn inside(x: Local) { x.ping(); }
    }
    pub fn within(x: child::Limited) { x.ping(); }
}
fn outside(x: parent::child::Open) { x.ping(); }
fn private(x: parent::child::Local) { x.ping(); }
fn restricted(x: parent::child::Limited) { x.ping(); }
mod first { pub use crate::source::Device as Unit; }
mod second { pub use crate::other::Spare as Unit; }
fn conflict(x: Unit) { x.ping(); }
use first::*;
use second::*;
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    for from in ["nested", "inside", "within", "outside"] {
        assert_eq!(
            calls_from(&calls, from),
            ["Device.ping@src/lib.rs:2"],
            "{from}"
        );
    }
    for from in ["private", "restricted", "conflict"] {
        assert!(calls_from(&calls, from).is_empty(), "{from}");
    }
}

#[test]
fn rust_loop_integer_methods_project_their_actual_result() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
type Index = usize;
struct Span;
impl Span { fn saturating_sub(self, _: usize) -> std::ops::RangeFull { .. } }
fn direct(xs: &[Box<dyn Tick>], i: usize) { xs[i.saturating_sub(1)].tick(); }
fn typed(xs: &[Box<dyn Tick>]) { xs[1usize.wrapping_add(1)].tick(); }
fn adjusted(xs: &[Box<dyn Tick>], i: usize) { xs[(i + 1).saturating_sub(2)].tick(); }
fn saved(xs: &[Box<dyn Tick>], i: &Index) {
    let pos = i.saturating_sub(1).rotate_right(1);
    xs.get(pos).unwrap().tick();
}
fn qualified(xs: &[Box<dyn Tick>], i: usize) { xs[usize::saturating_sub(i, 1)].tick(); }
fn checked(xs: &[Box<dyn Tick>], i: usize) -> Option<()> { xs[i.checked_sub(1)?].tick(); Some(()) }
fn overflow(xs: &[Box<dyn Tick>], i: usize) { xs[i.overflowing_add(1).0].tick(); }
fn shift(xs: &[Box<dyn Tick>], i: usize) { xs[i >> i.count_ones()].tick(); }
fn shadow(xs: &[Box<dyn Tick>], i: usize) { let i = Span; xs[i.saturating_sub(1)].tick(); }
fn ranged(xs: &[Box<dyn Tick>], i: usize) { xs[i.wrapping_add(1)..].tick(); }
mod extension {
    use super::{Tick, SliceOnly};
    trait Change { fn saturating_sub(self, n: usize) -> std::ops::RangeFull; }
    impl Change for &usize { fn saturating_sub(self, _: usize) -> std::ops::RangeFull { .. } }
    fn earlier(xs: &[Box<dyn Tick>], i: &usize) { xs[i.saturating_sub(1)].tick(); }
    fn inherent(xs: &[Box<dyn Tick>], i: usize) { xs[i.saturating_sub(1)].tick(); }
}
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "adjusted",
            "checked",
            "direct",
            "inherent",
            "overflow",
            "qualified",
            "saved",
            "shift",
            "typed"
        ]
    );
}

#[test]
fn rust_loop_trait_globs_follow_visible_paths_and_stop_at_cycles() {
    let lib = b"
pub struct Item;
impl Item { pub fn ping(&self) {} }
pub struct Other;
impl Other { pub fn ping(&self) {} }
mod adapters {
    pub trait Change { fn iter(self) -> Vec<crate::Other>; }
    impl Change for Vec<crate::Item> { fn iter(self) -> Vec<crate::Other> { vec![] } }
}
mod bridge { pub use crate::adapters::*; }
mod facade { pub use crate::bridge::*; }
mod alias { pub use crate::bridge::Change as New; }
mod renamed { pub use crate::alias::*; }
mod hidden { use crate::adapters::*; }
mod other { pub struct Change; }
mod left { pub use crate::right::*; }
mod right { pub use crate::left::*; pub use crate::adapters::*; }
mod a { pub use crate::b::*; }
mod b { pub use crate::a::*; }
mod c { pub use crate::facade::*; }
mod d { pub use crate::c::*; }
mod e { pub use crate::d::*; }
mod f { pub use crate::e::*; }
mod g { pub use crate::f::*; }
mod h { pub use crate::g::*; }
fn deep(xs: Vec<Item>) { use h::*; for x in xs.iter() { x.ping(); } }
fn nested(xs: Vec<Item>) { use facade::*; for x in xs.iter() { x.ping(); } }
fn named(xs: Vec<Item>) { use facade::Change; for x in xs.iter() { x.ping(); } }
fn alias_glob(xs: Vec<Item>) { use renamed::*; for x in xs.iter() { x.ping(); } }
fn alias_named(xs: Vec<Item>) { use renamed::New; for x in xs.iter() { x.ping(); } }
fn cyclic(xs: Vec<Item>) { use left::*; for x in xs.iter() { x.ping(); } }
fn conflict(xs: Vec<Item>) { use facade::*; use other::*; for x in xs.iter() { x.ping(); } }
fn masked(xs: Vec<Item>) { use facade::*; use other::Change; for x in xs.iter() { x.ping(); } }
fn private(xs: Vec<Item>) { use hidden::*; for x in xs.iter() { x.ping(); } }
fn empty(xs: Vec<Item>) { use a::*; for x in xs.iter() { x.ping(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let linked: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.ping@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(linked, ["empty", "masked", "private"]);
}

#[test]
fn rust_loop_reexported_traits_compete_only_at_visible_receiver_types() {
    let lib = b"
pub trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod ops {
    pub trait Select { fn get(self, n: usize) -> Option<Other>; }
    pub struct Other;
    impl Other { pub fn tick(&self) {} }
    impl<T> Select for Vec<T> { fn get(self, _: usize) -> Option<Other> { None } }
    pub trait Change { fn saturating_sub(self, n: usize) -> std::ops::RangeFull; }
    impl Change for &usize { fn saturating_sub(self, _: usize) -> std::ops::RangeFull { .. } }
}
mod outer {
    pub mod inner { pub(super) use crate::ops::*; }
    pub use self::inner::*;
    pub fn within(xs: Vec<Box<dyn crate::Tick>>) { xs.get(0).unwrap().tick(); }
}
mod exported { pub use crate::ops::{Select as Alias, Change as _}; }
mod bridge { pub use crate::exported::*; }
mod private { use crate::ops::Change as _; }
fn named(xs: Vec<Box<dyn Tick>>) { use bridge::*; xs.get(0).unwrap().tick(); }
fn earlier(xs: &[Box<dyn Tick>], i: &usize) { use bridge::*; xs[i.saturating_sub(1)].tick(); }
fn inherent(xs: &[Box<dyn Tick>], i: usize) { use bridge::*; xs[i.saturating_sub(1)].tick(); }
fn hidden(xs: &[Box<dyn Tick>], i: &usize) { use private::*; xs[i.saturating_sub(1)].tick(); }
fn outside(xs: Vec<Box<dyn Tick>>) { use outer::*; xs.get(0).unwrap().tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["hidden", "inherent", "outside"]
    );
}

#[test]
fn rust_loop_competing_sets_compare_the_element_and_default_hasher() {
    let lib = b"
use std::collections::hash_set::HashSet as Set;
use std::collections::hash_map::RandomState as State;
pub struct Item;
impl Item { pub fn ping(&self) {} }
pub struct Other;
impl Other { pub fn ping(&self) {} }
struct Custom;
mod any {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl<T, S> Select for std::collections::HashSet<T, S> {}
}
mod standard {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl<T> Select for super::Set<T> {}
}
mod custom {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl Select for super::Set<crate::Item, crate::Custom> {}
}
fn omitted(xs: Set<Item>) { use any::Select; for x in xs.iter() { x.ping(); } }
fn explicit(xs: Set<Item, State>) { use standard::Select; for x in xs.iter() { x.ping(); } }
fn qualified(xs: Set<Item, std::hash::RandomState>) { use standard::Select; for x in xs.iter() { x.ping(); } }
fn exact(xs: Set<Item, Custom>) { use custom::Select; for x in xs.iter() { x.ping(); } }
fn borrowed(xs: &Set<Item>) { use any::Select; for x in xs.iter() { x.ping(); } }
fn different(xs: Set<Item, Custom>) { use standard::Select; for x in xs.iter() { x.ping(); } }
fn defaulted(xs: Set<Item>) { use custom::Select; for x in xs.iter() { x.ping(); } }
fn element(xs: Set<Other, Custom>) { use custom::Select; for x in xs.iter() { x.ping(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    for from in ["omitted", "explicit", "qualified", "exact"] {
        assert!(calls_from(&calls, from).is_empty(), "{from}");
    }
    for from in ["borrowed", "different", "defaulted"] {
        assert_eq!(
            calls_from(&calls, from),
            ["Item.ping@src/lib.rs:5"],
            "{from}"
        );
    }
    assert_eq!(calls_from(&calls, "element"), ["Other.ping@src/lib.rs:7"]);
}

#[test]
fn rust_loop_allocator_defaults_survive_borrows_and_nested_wrappers() {
    let lib = b"
use std::alloc::Global;
use std::vec::Vec as List;
pub trait Tick { fn tick(&self); }
pub struct Other;
impl Other { pub fn tick(&self) {} }
mod generic {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl<T, A: std::alloc::Allocator> Select for Vec<T, A> {}
}
mod nested {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl<T: ?Sized, A: std::alloc::Allocator> Select for Vec<Box<T, A>> {}
}
mod borrowed {
    pub trait Select: Sized { fn iter(self) -> Vec<crate::Other> { vec![] } }
    impl<T> Select for &Vec<T> {}
}
fn omitted(xs: Vec<Box<dyn Tick>>) { use generic::Select; for x in xs.iter() { x.tick(); } }
fn explicit(xs: List<Box<dyn Tick>, Global>) { use borrowed::Select; for x in xs.iter() { x.tick(); } }
fn inner(xs: Vec<Box<dyn Tick>>) { use nested::Select; for x in xs.iter() { x.tick(); } }
fn direct(xs: List<Box<dyn Tick, Global>, Global>) { for x in xs.iter() { x.tick(); } }
fn pointer(xs: &Box<Vec<Box<dyn Tick>>, Global>) { for x in xs.iter() { x.tick(); } }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["direct", "pointer"]
    );
}

#[test]
fn rust_loop_adapters_match_the_concrete_iterator_before_projecting_an_item() {
    let lib = b"
#[derive(Clone, Copy)] pub struct Item;
impl Item { pub fn ping(&self) {} }
pub struct Other;
impl Other { pub fn ping(&self) {} }
mod extensions {
    use std::slice::Iter as View;
    use crate::{Item, Other};
    pub trait Change: Sized { fn by_ref(self) -> Vec<Other> { vec![] } }
    impl Change for View<'_, Item> {}
    impl<T> Change for std::iter::Take<std::iter::Rev<View<'_, T>>> {}
    impl Change for std::iter::Copied<View<'_, Item>> {}
    impl Change for std::vec::IntoIter<Item> {}
    pub trait Shared { fn by_ref(&self) -> Vec<Other> { vec![] } }
    impl Shared for std::slice::IterMut<'_, Item> {}
    pub trait Later { fn rev(&self) -> Vec<Other> { vec![] } }
    impl Later for View<'_, Item> {}
    pub trait Borrowed { fn next(&self) -> Option<Other> { None } }
    impl Borrowed for &mut View<'_, Item> {}
}
mod api { pub use crate::extensions::*; }
fn direct(xs: Vec<Item>) { use api::*; for x in xs.iter().by_ref() { x.ping(); } }
fn saved(xs: &[Item]) { use api::Change as _; let it = xs.iter(); for x in it.by_ref() { x.ping(); } }
fn chain(xs: &[Item]) { use api::*; for x in xs.iter().rev().take(1).by_ref() { x.ping(); } }
fn changed(xs: &[Item]) { use api::*; for x in xs.iter().copied().by_ref() { x.ping(); } }
fn owned(xs: Vec<Item>) { use api::*; for x in IntoIterator::into_iter(xs).by_ref() { x.ping(); } }
fn shared(xs: &mut [Item]) { use api::*; for x in xs.iter_mut().by_ref() { x.ping(); } }
fn plain(xs: &[Item]) { for x in xs.iter().by_ref().rev().take(1).copied() { x.ping(); } }
fn later(xs: &[Item]) { use api::*; for x in xs.iter().rev().by_ref() { x.ping(); } }
fn separate(xs: &[Item]) { use api::*; for x in xs.iter().cloned().by_ref() { x.ping(); } }
fn named(mut it: std::slice::Iter<'_, Item>) { for x in it.by_ref() { x.ping(); } }
fn after_ref(xs: &[Item]) { use api::Borrowed; xs.iter().by_ref().next().unwrap().ping(); }
fn last(xs: &[Item]) { xs.iter().rev().last().unwrap().ping(); }
fn pairs(xs: &[Item]) { use api::*; for (_,x) in xs.iter().enumerate().by_ref() { x.ping(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.ping@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "after_ref",
            "last",
            "later",
            "named",
            "pairs",
            "plain",
            "separate"
        ]
    );
}

#[test]
fn rust_loop_method_priority_also_guards_adapter_results_used_as_indices() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
mod ext {
    use std::ops::RangeFull;
    pub trait Change: Sized {
        fn next(self) -> Option<&'static RangeFull> { Some(&..) }
        fn len(self) -> RangeFull { .. }
        fn clone(self) -> Vec<&'static RangeFull> { vec![] }
    }
    impl Change for std::slice::Iter<'_, usize> {}
    pub trait Wrap: Sized { fn as_ref(self) -> Option<&'static RangeFull> { Some(&..) } }
    impl Wrap for Option<usize> {}
}
fn next(xs: &[Box<dyn Tick>], ids: &[usize]) { use ext::*; xs[*ids.iter().next().unwrap()].tick(); }
fn len(xs: &[Box<dyn Tick>], ids: &[usize]) { use ext::*; xs[ids.iter().len()].tick(); }
fn cloned(xs: &[Box<dyn Tick>], ids: &[usize]) { use ext::*; for i in ids.iter().clone() { xs[*i].tick(); } }
fn wrapper(xs: &[Box<dyn Tick>], i: Option<usize>) { use ext::*; xs[*i.as_ref().unwrap()].tick(); }
fn ordinary(xs: &[Box<dyn Tick>], ids: &[usize]) { xs[*ids.iter().next().unwrap()].tick(); }
fn size(xs: &[Box<dyn Tick>], ids: &[usize]) { xs[ids.iter().len()].tick(); }
fn borrowed(xs: &[Box<dyn Tick>], i: Option<usize>) { xs[*i.as_ref().unwrap()].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["borrowed", "ordinary", "size"]
    );
}

#[test]
fn rust_loop_deref_projects_one_target_and_keeps_the_new_borrow() {
    let lib = b"
pub struct Item;
impl Item { pub fn run(&self) {} }
pub struct Store { items: Option<Vec<Item>> }
impl Store {
    fn pattern(&self) { if let Some(xs) = self.items.as_deref() { for x in xs { x.run(); } } }
    fn direct(&self) { self.items.as_deref().unwrap().first().unwrap().run(); }
    fn mutable(&mut self) { if let Some(xs) = self.items.as_deref_mut() { xs[0].run(); } }
}
type Items = Vec<Item>;
fn alias(xs: Option<Items>) { for x in xs.as_deref().unwrap() { x.run(); } }
fn result(mut xs: Result<Vec<Item>, ()>) { for x in xs.as_deref_mut().ok().unwrap() { x.run(); } }
fn error(xs: Option<Vec<Item>>) { for x in xs.as_deref().ok_or(()).unwrap() { x.run(); } }
fn cell(xs: std::cell::RefCell<Vec<Item>>) { for x in xs.borrow().iter() { x.run(); } }
fn lock(xs: std::sync::Mutex<Vec<Item>>) { for x in xs.lock().unwrap().iter() { x.run(); } }
mod ext {
    pub struct Other;
    impl Other { pub fn run(&self) {} }
    pub trait Change { fn iter(&self) -> Vec<Other> { vec![] } }
    impl Change for Vec<crate::Item> {}
    pub trait Replace: Sized { fn as_deref(self) -> Option<Vec<Other>> { None } }
    impl Replace for Option<Vec<crate::Item>> {}
}
fn slice(xs: Option<Vec<Item>>) { use ext::Change; for x in xs.as_deref().unwrap().iter() { x.run(); } }
fn borrowed(xs: Option<&Vec<Item>>) { use ext::Change; for x in xs.as_deref().unwrap().iter() { x.run(); } }
fn boxed(xs: Option<Box<Vec<Item>>>) { use ext::Change; for x in xs.as_deref().unwrap().iter() { x.run(); } }
fn changed(xs: Option<Vec<Item>>) { use ext::Replace; for x in xs.as_deref().unwrap() { x.run(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.run@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        [
            "Store.direct",
            "Store.mutable",
            "Store.pattern",
            "alias",
            "cell",
            "error",
            "lock",
            "result",
            "slice"
        ]
    );
}

#[test]
fn rust_loop_results_join_only_breaks_targeting_the_expression() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
struct Spot { i: usize }
fn direct(xs: &[Box<dyn Tick>]) { xs[loop { break 0usize }].tick(); }
fn saved(xs: &[Box<dyn Tick>], flag: bool, i: usize) {
    let n = loop { if flag { break i; } break 0; };
    xs.get(n).unwrap().tick();
}
fn nested(xs: &[Box<dyn Tick>], flag: bool) {
    xs['out: loop { let _r = loop { if flag { break 'out 0usize; } break ..; }; break 1; }].tick();
}
fn block(xs: &[Box<dyn Tick>], flag: bool) {
    xs['out: { if flag { break 'out 0usize; } 1 }].tick();
}
fn scoped(xs: &[Box<dyn Tick>], i: std::ops::RangeFull) {
    xs[loop { let i = 1usize; break i; }].tick();
}
fn exits(xs: &[Box<dyn Tick>], i: usize) {
    xs[loop { match i { 0 => continue, 1 => break i, _ => return } }].tick();
}
fn fields(xs: &[Box<dyn Tick>], a: Spot, b: Spot, flag: bool) {
    xs[(loop { if flag { break a; } break b; }).i].tick();
}
fn borrowed(xs: &[Box<dyn Tick>], i: usize) { xs[*(loop { break &i })].tick(); }
fn grouped(xs: &[Box<dyn Tick>], i: usize) { xs[loop { break (i + 1) }].tick(); }
fn pointer(xs: &[Box<dyn Tick>], i: &usize) { xs[loop { break *i }].tick(); }
fn suffix(xs: &[Box<dyn Tick>], i: usize) { xs[loop { break (i).. }].tick(); }
fn ranges(xs: &[Box<dyn Tick>]) { xs[loop { let _i = loop { break 0usize; }; break ..; }].tick(); }
fn labeled(xs: &[Box<dyn Tick>], flag: bool) {
    xs['out: loop { if flag { break 'out ..; } let _n = 'out: loop { break 'out 1usize; }; break ..; }].tick();
}
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "block", "borrowed", "direct", "exits", "fields", "grouped", "nested", "pointer",
            "saved", "scoped"
        ]
    );
}

#[test]
fn rust_loop_exits_need_known_compatible_results() {
    let lib = b"
trait Tick { fn tick(&self); }
fn mixed(xs: &[Box<dyn Tick>], flag: bool) { xs[loop { if flag { break 0; } break ..; }].tick(); }
fn conflict(xs: &[Box<dyn Tick>], flag: bool) { xs[loop { if flag { break 0usize; } break 1u32; }].tick(); }
fn missing(xs: &[Box<dyn Tick>], flag: bool) { xs['out: { if flag { break 'out unknown(); } 1usize }].tick(); }
fn unit(xs: &[Box<dyn Tick>], flag: bool) { xs[loop { if flag { break; } break 1usize; }].tick(); }
fn none(xs: &[Box<dyn Tick>]) { xs[loop { continue }].tick(); }
";
    assert!(rust_loop_index_targets(&[("src/lib.rs", lib)]).is_empty());
}

#[test]
fn rust_loop_result_receivers_agree_before_method_lookup() {
    let lib = b"
pub struct Item;
impl Item { pub fn run(&self) {} }
fn selected(a: Item, b: Item, flag: bool) {
    (loop { if flag { break a; } break b; }).run();
}
fn local(a: &Item) { let x = loop { break a; }; x.run(); }
fn through(a: &[Item], b: &[Item], flag: bool) {
    for x in 'out: { if flag { break 'out a; } b } { x.run(); }
}
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.run@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(found, ["local", "selected", "through"]);
}

#[test]
fn rust_loop_repeated_exits_share_type_evidence_without_hiding_a_conflict() {
    // More exits than the expression budget, but only two distinct proofs.
    let exits: String = (0..36)
        .map(|i| format!("if i == {i} {{ break {i}usize; }} "))
        .collect();
    let lib = format!(
        "trait Tick {{ fn tick(&self); }}
fn same(xs: &[Box<dyn Tick>], i: usize) {{ xs[loop {{ {exits} break i; }}].tick(); }}
fn mixed(xs: &[Box<dyn Tick>], i: usize) {{ xs[loop {{ {exits} break ..; }}].tick(); }}
"
    );
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib.as_bytes())]),
        ["same"]
    );
}

#[test]
fn rust_loop_typed_self_competes_only_at_reachable_receiver_layers() {
    let lib = b"
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
pub struct Item;
impl Item { pub fn ping(&self) {} }
pub struct Other;
impl Other { pub fn ping(&self) {} }
mod ext {
    use crate::Other;
    use std::sync::Arc as Shared;
    pub trait Owned { fn iter(self: Box<Self>) -> std::vec::IntoIter<Other>; }
    impl<T> Owned for Vec<T> {
        fn iter(self: Box<Self>) -> std::vec::IntoIter<Other> { vec![].into_iter() }
    }
    pub trait Nested {
        fn iter(self: &Box<Shared<Self>>) -> Vec<Other> { vec![] }
    }
    impl Nested for Vec<crate::Item> {}
    pub trait Pinned {
        fn iter(self: std::pin::Pin<&mut Self>) -> Vec<Other> { vec![] }
    }
    impl Pinned for Vec<crate::Item> {}
    pub trait Borrow { fn iter(self: &Box<Self>) -> Vec<Other> { vec![] } }
    impl Borrow for Vec<crate::Item> {}
    pub trait Adapter { fn by_ref(self: Rc<Self>) -> Vec<Other> { vec![] } }
    use std::rc::Rc;
    impl Adapter for std::slice::Iter<'_, crate::Item> {}
}
fn boxed(xs: Box<Vec<Item>>) { use ext::Owned; for (_, x) in xs.iter().enumerate() { x.ping(); } }
fn plain(xs: Vec<Item>) { use ext::Owned; for x in xs.iter() { x.ping(); } }
fn explicit(xs: Box<Vec<Item>>) { use ext::Owned; for x in (*xs).iter() { x.ping(); } }
fn hidden(xs: Box<Vec<Item>>) { for x in xs.iter() { x.ping(); } }
fn outer(xs: Box<Box<Vec<Item>>>) { use ext::Owned; for x in xs.iter() { x.ping(); } }
fn nested(xs: Box<Arc<Vec<Item>>>) { use ext::Nested as _; for x in xs.iter() { x.ping(); } }
fn wrong(xs: Box<Rc<Vec<Item>>>) { use ext::Nested; for x in xs.iter() { x.ping(); } }
fn pinned(xs: Pin<&mut Vec<Item>>) { use ext::Pinned; for x in xs.iter() { x.ping(); } }
fn shared(xs: Pin<&Vec<Item>>) { use ext::Pinned; for x in xs.iter() { x.ping(); } }
fn skipped(xs: Pin<Box<Vec<Item>>>) { use ext::Borrow; for x in xs.iter() { x.ping(); } }
fn borrowed(xs: Box<Vec<Item>>) { use ext::Borrow; for x in xs.iter() { x.ping(); } }
fn adapter(xs: Rc<std::slice::Iter<'_, Item>>) { use ext::Adapter; for x in xs.by_ref() { x.ping(); } }
";
    let calls = rust_calls(&[("src/lib.rs", lib)]);
    let found: Vec<_> = calls
        .iter()
        .filter(|(_, to)| to.starts_with("Item.ping@"))
        .map(|(from, _)| from.as_str())
        .collect();
    assert_eq!(
        found,
        ["explicit", "hidden", "plain", "shared", "skipped", "wrong"]
    );
}

#[test]
fn rust_loop_integer_paths_keep_the_declared_result_type() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
use std::primitive::usize as Word;
type Slot = core::primitive::usize;
type Index = Slot;
fn direct(xs: &[Box<dyn Tick>]) { xs[usize::MIN].tick(); }
fn alias(xs: &[Box<dyn Tick>]) { xs[Index::MAX - Slot::MAX].tick(); }
fn saved(xs: &[Box<dyn Tick>]) { let n = Word::MIN; xs.get(n).unwrap().tick(); }
fn bits(xs: &[Box<dyn Tick>], i: usize) { xs[i >> (Slot::BITS - 1)].tick(); }
fn shift(xs: &[Box<dyn Tick>], i: usize) { xs[i << u8::MIN].tick(); }
fn bytes(xs: &[Box<dyn Tick>], i: usize) { xs[Word::from_le_bytes(i.to_le_bytes())].tick(); }
fn convert(xs: &[Box<dyn Tick>]) { xs[Slot::try_from(0i32).unwrap()].tick(); }
fn range(xs: &[Box<dyn Tick>]) { xs[usize::MIN..].tick(); }
fn shadow(xs: &[Box<dyn Tick>]) {
    mod usize { pub const MIN: std::ops::RangeFull = ..; }
    xs[usize::MIN].tick();
}
fn qualified(xs: &[Box<dyn Tick>]) {
    mod usize {}
    xs[std::primitive::usize::MIN].tick();
}
fn bracket(xs: &[Box<dyn Tick>]) { xs[<usize>::from(0u8)].tick(); }
mod scoped {
    use super::Tick;
    mod usize { pub const MIN: std::ops::RangeFull = ..; }
    fn parameter(xs: &[Box<dyn Tick>], i: usize) { xs[i].tick(); }
    fn primitive(xs: &[Box<dyn Tick>]) { xs[<usize>::MIN].tick(); }
}
fn namesake(xs: &[Box<dyn Tick>]) {
    struct usize;
    impl usize { const MAX: std::ops::RangeFull = ..; }
    type Local = usize;
    xs[Local::MAX].tick();
}
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "alias",
            "bits",
            "bracket",
            "bytes",
            "convert",
            "direct",
            "parameter",
            "primitive",
            "qualified",
            "saved",
            "shift"
        ]
    );
}

#[test]
fn rust_loop_non_position_constants_and_unconverted_results_stay_unresolved() {
    let lib = b"
trait Tick { fn tick(&self); }
type Index = usize;
fn bits(xs: &[Box<dyn Tick>]) { xs[Index::BITS].tick(); }
fn narrow(xs: &[Box<dyn Tick>]) { xs[u8::MIN].tick(); }
fn unknown(xs: &[Box<dyn Tick>]) { xs[other::usize::MAX].tick(); }
fn checked(xs: &[Box<dyn Tick>]) { xs[usize::try_from(1i32)].tick(); }
";
    assert!(rust_loop_index_targets(&[("src/lib.rs", lib)]).is_empty());
}

#[test]
fn rust_loop_globs_only_displace_declared_integers_with_visible_types() {
    let lib = b"
pub struct Foo;
impl Foo { pub fn run(&self) {} }
pub trait SliceOnly { fn run(&self); }
impl SliceOnly for [Foo] { fn run(&self) {} }
mod worker;
use std::io::prelude::*;
struct Table { items: Vec<Foo>, cursor: usize }
impl Table { fn field(&self) { self.items[self.cursor].run(); } }
fn parameter(xs: Vec<Foo>, i: usize) { xs[i].run(); }
fn cast(xs: &[Foo], i: u8) { xs[i as usize].run(); }
fn local(xs: &[Foo], i: usize) { type Id = usize; let j: Id = i; xs.get(j).unwrap().run(); }
";
    let worker = b"use super::*;
fn parent(xs: &[Foo], i: usize) { xs[i].run(); }";
    let callers = |sources: &[(&str, &[u8])]| {
        rust_calls(sources)
            .into_iter()
            .filter_map(|(from, to)| to.starts_with("Foo.run@").then_some(from))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        callers(&[("src/lib.rs", lib), ("src/worker.rs", worker)]),
        ["Table.field", "cast", "local", "parameter", "parent"]
    );
    let file = b"
struct Foo;
impl Foo { fn run(&self) {} }
trait SliceOnly { fn run(&self); }
impl SliceOnly for [Foo] { fn run(&self) {} }
mod prelude;
use crate::prelude::*;
fn index(xs: &[Foo], i: usize) { xs[i].run(); }
";
    for (import, element) in [
        ("pub struct Other;", true),
        ("type usize = std::ops::RangeFull;", true),
        ("use std::ops::RangeFull as usize;", true),
        ("pub(super) type usize = std::ops::RangeFull;", false),
        ("pub type usize = std::ops::RangeFull;", false),
        ("pub use std::ops::RangeFull as usize;", false),
    ] {
        let expected: &[&str] = if element { &["index"] } else { &[] };
        assert_eq!(
            callers(&[("src/lib.rs", file), ("src/prelude.rs", import.as_bytes())]),
            expected,
            "{import}"
        );
    }
    let inline = b"
struct Foo;
impl Foo { fn run(&self) {} }
trait SliceOnly { fn run(&self); }
impl SliceOnly for [Foo] { fn run(&self) {} }
enum Kind { A }
use Kind::*;
fn bare(xs: &[Foo], i: usize) { xs[i].run(); }
mod types { pub type usize = std::ops::RangeFull; }
fn hidden(xs: &[Foo], i: types::usize) { use types::*; let j: usize = i; xs[j].run(); }
";
    assert_eq!(callers(&[("src/lib.rs", inline)]), ["bare"]);
}

#[test]
fn rust_loop_integer_operations_keep_the_result_type_before_indexing() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn shift(xs: &[Box<dyn Tick>], i: usize, n: u64) { xs[i >> n.count_ones()].tick(); }
fn cast(xs: &[Box<dyn Tick>], n: i16) { xs[n.leading_zeros() as usize].tick(); }
fn saved(xs: &[Box<dyn Tick>], i: usize, n: i8) { let k = n.overflowing_add(1); xs[i << k.0].tick(); }
fn checked(xs: &[Box<dyn Tick>], i: usize, n: u32) -> Option<()> { xs[i >> n.checked_add(1)?].tick(); Some(()) }
fn signed(xs: &[Box<dyn Tick>], n: isize) { xs[n.abs_diff(0)].tick(); }
fn ranged(xs: &[Box<dyn Tick>], i: usize, n: u64) { xs[(i >> n.count_ones())..].tick(); }
trait Change { fn count_ones(self) -> std::ops::RangeFull; }
impl Change for &u64 { fn count_ones(self) -> std::ops::RangeFull { .. } }
fn custom(xs: &[Box<dyn Tick>], n: &u64) { xs[n.count_ones()].tick(); }
fn wrong(xs: &[Box<dyn Tick>], n: u64) { xs[n.count_ones()].tick(); }
fn flag(xs: &[Box<dyn Tick>], i: usize, n: u64) { xs[i >> n.overflowing_add(1).1].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["cast", "checked", "saved", "shift", "signed"]
    );
}

#[test]
fn rust_loop_pointer_projections_keep_one_reference_to_the_target() {
    let lib = b"
use std::{ops::{Deref, DerefMut}, pin::Pin, rc::Rc, sync::Arc};
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
fn direct(xs: &[Box<dyn Tick>], i: Box<usize>) { xs[*i.as_ref()].tick(); }
fn saved(xs: &[Box<dyn Tick>], mut i: Box<usize>) { let p = i.as_mut(); xs[*p].tick(); }
fn nested(xs: &[Box<dyn Tick>], i: Box<&usize>) { xs[**i.as_ref()].tick(); }
fn shared(xs: &[Box<dyn Tick>], i: Rc<usize>) { xs[*i.deref()].tick(); }
fn atomic(xs: &[Box<dyn Tick>], i: Arc<usize>) { xs[*i.as_ref()].tick(); }
fn pinned(xs: &[Box<dyn Tick>], mut i: Pin<Box<usize>>) { xs[*i.as_mut().get_mut()].tick(); }
fn optional(xs: &[Box<dyn Tick>], mut i: Option<Box<usize>>) -> Option<()> {
    xs[*i.as_mut()?.deref_mut()].tick(); Some(())
}
fn iterated(xs: &[Box<dyn Tick>], v: Vec<Box<usize>>) {
    for i in &v { xs[*i.as_ref()].tick(); }
}
fn sequence(xs: &[Box<dyn Tick>], v: Vec<Box<usize>>) -> Option<()> {
    xs[*v.iter().next()?.as_ref()].tick(); Some(())
}
fn slice(xs: &[Box<dyn Tick>], v: Vec<usize>) { xs[v.as_slice()[0]].tick(); }
fn range(xs: &[Box<dyn Tick>], i: Box<std::ops::RangeFull>) { xs[*i.as_ref()].tick(); }
mod custom {
    use super::{Tick, SliceOnly};
    trait Change { fn as_ref(self) -> &'static std::ops::RangeFull; }
    impl Change for Box<usize> { fn as_ref(self) -> &'static std::ops::RangeFull { &.. } }
    fn earlier(xs: &[Box<dyn Tick>], i: Box<usize>) { xs[*i.as_ref()].tick(); }
}
fn still_borrowed(xs: &[Box<dyn Tick>], i: Box<&usize>) { xs[*i.as_ref()].tick(); }
fn extra(xs: &[Box<dyn Tick>], i: Box<usize>) { xs[**i.as_ref()].tick(); }
fn wrong(xs: &[Box<dyn Tick>], i: Rc<usize>) { xs[*i.as_mut()].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        [
            "atomic", "direct", "iterated", "nested", "optional", "pinned", "saved", "sequence",
            "shared", "slice"
        ]
    );
}

#[test]
fn rust_loop_guards_require_dereferencing_before_indexing() {
    let lib = b"
use std::{cell::RefCell, sync::{Mutex, RwLock}};
trait Tick { fn tick(&self); }
fn read(xs: &[Box<dyn Tick>], i: RefCell<usize>) { xs[*i.borrow()].tick(); }
fn write(xs: &[Box<dyn Tick>], i: RefCell<usize>) { xs[*i.borrow_mut()].tick(); }
fn unique(xs: &[Box<dyn Tick>], mut i: RefCell<usize>) { xs[*i.get_mut()].tick(); }
fn locked(xs: &[Box<dyn Tick>], i: Mutex<usize>) { xs[*i.lock().unwrap()].tick(); }
fn guard(xs: &[Box<dyn Tick>], i: RwLock<usize>) { xs[*i.read().unwrap()].tick(); }
fn raw(xs: &[Box<dyn Tick>], i: RefCell<usize>) { xs[i.borrow()].tick(); }
fn unprojected(xs: &[Box<dyn Tick>], i: RwLock<usize>) { xs[i.write().unwrap()].tick(); }
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["guard", "locked", "read", "unique", "write"]
    );
}

#[test]
fn rust_loop_length_uses_the_selected_string_method() {
    let lib = b"
trait Tick { fn tick(&self); }
trait SliceOnly { fn tick(&self); }
impl SliceOnly for [Box<dyn Tick>] { fn tick(&self) {} }
type Text = String;
fn owned(xs: &[Box<dyn Tick>], s: String) { xs[s.len()].tick(); }
fn alias(xs: &[Box<dyn Tick>], s: &Text) { let i = s.len(); xs[i].tick(); }
fn qualified(xs: &[Box<dyn Tick>], s: std::string::String) { xs.get(s.len()).unwrap().tick(); }
fn path(xs: &[Box<dyn Tick>], s: String) { xs[String::len(&s)].tick(); }
fn view(xs: &[Box<dyn Tick>], s: Box<String>) { xs[s.as_ref().as_str().len()].tick(); }
fn range(xs: &[Box<dyn Tick>], s: String) { xs[s.len()..].tick(); }
mod local {
    use super::{Tick, SliceOnly};
    struct String;
    impl String { fn len(&self) -> std::ops::RangeFull { .. } }
    fn masked(xs: &[Box<dyn Tick>], s: String) { xs[s.len()].tick(); }
}
mod extension {
    use super::{Tick, SliceOnly};
    trait Change { fn len(self) -> std::ops::RangeFull; }
    impl Change for String { fn len(self) -> std::ops::RangeFull { .. } }
    fn earlier(xs: &[Box<dyn Tick>], s: String) { xs[s.len()].tick(); }
    fn inherent(xs: &[Box<dyn Tick>], s: &String) { xs[s.len()].tick(); }
}
";
    assert_eq!(
        rust_loop_index_targets(&[("src/lib.rs", lib)]),
        ["alias", "inherent", "owned", "path", "qualified", "view"]
    );
}

#[test]
fn rust_loop_guard_methods_follow_the_protected_type_until_a_pointer_answers() {
    let lib = b"
use std::{cell::RefCell, sync::{Mutex, RwLock}, rc::Rc, ops::Deref};
struct Item;
impl Clone for Item { fn clone(&self) -> Self { Item } }
impl PartialEq for Item { fn eq(&self, _: &Self) -> bool { true } }
impl AsRef<usize> for Item { fn as_ref(&self) -> &usize { &0 } }
impl Deref for Item { type Target = usize; fn deref(&self) -> &usize { &0 } }
struct Store { state: RefCell<Item> }
impl Store { fn copy(&self) { self.state.borrow().clone(); } }
fn equal(m: &Mutex<Item>, rhs: &Item) { m.lock().unwrap().eq(rhs); }
fn read(m: &RwLock<Item>) { m.read().unwrap().as_ref(); }
fn write(m: &RwLock<Item>) { let v = m.write().unwrap(); v.clone(); }
fn nested(m: &RefCell<Rc<Item>>) { let _ = m.borrow().clone(); }
fn guard(m: &RefCell<Item>) { let _: &Item = m.borrow().deref(); }
trait CopyOut { fn clone(&self); fn as_ref(&self); fn eq(&self); }
fn copied<T: CopyOut>(v: &RefCell<T>) { v.borrow().clone(); }
fn locked<T: CopyOut>(v: &Mutex<T>) { v.lock().unwrap().eq(); }
fn looped<T: CopyOut>(v: &[RefCell<T>]) { for x in v { x.borrow_mut().as_ref(); } }
fn boxed<T: CopyOut>(v: &RefCell<Box<T>>) { v.borrow().as_ref(); }
";
    let found: Vec<_> = rust_calls(&[("src/lib.rs", lib)])
        .into_iter()
        .filter_map(|(from, to)| {
            let target = to.split_once('@')?.0;
            (target.starts_with("Item.") || target.starts_with("CopyOut."))
                .then(|| format!("{from} -> {target}"))
        })
        .collect();
    assert_eq!(
        found,
        [
            "Store.copy -> Item.clone",
            "copied -> CopyOut.clone",
            "equal -> Item.eq",
            "locked -> CopyOut.eq",
            "looped -> CopyOut.as_ref",
            "read -> Item.as_ref",
            "write -> Item.clone"
        ]
    );
}
