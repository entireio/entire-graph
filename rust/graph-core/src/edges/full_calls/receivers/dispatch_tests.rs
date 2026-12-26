//! Calls through a base or interface type, and overrides across more than
//! one level of inheritance. Real source is parsed before resolution.
use super::*;

const PRODUCT: &str = "interface-typed receiver call carried to an implementing method";

/// Every CALLS and OVERRIDES edge as (kind, from, to, confidence, reason),
/// keyed by qualified name, first resolution per pair as in the stream.
fn relations(
    language: &str,
    sources: &[(&str, &str)],
) -> Vec<(String, String, String, f64, String)> {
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
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let names = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect::<HashMap<_, _>>();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if matches!(r.kind.as_str(), "CALLS" | "OVERRIDES") && seen.insert(crate::edge_key(&r)) {
            let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
            out.push((
                r.kind.clone(),
                name(&r.from_id),
                name(&r.to_id),
                r.confidence,
                r.reason.clone(),
            ));
        }
    });
    out.sort_by(|a, b| (&a.0, &a.1, &a.2).cmp(&(&b.0, &b.1, &b.2)));
    out
}

fn edges<'r>(
    all: &'r [(String, String, String, f64, String)],
    kind: &str,
    from: &str,
) -> Vec<(&'r str, f64)> {
    all.iter()
        .filter(|r| r.0 == kind && r.1 == from)
        .map(|r| (r.2.as_str(), r.3))
        .collect()
}

#[test]
fn overrides_reach_a_grandparent_method() {
    // The worker-kit fixture G_grandparent_override.
    let source = r#"
class Base:
    def compute(self, n: int) -> int:
        return n

    def shared(self) -> str:
        return "base"


class Middle(Base):
    def compute(self, n: int) -> int:
        return super().compute(n) * 2


class Derived(Middle):
    def shared(self) -> str:
        return "derived"


class Leaf(Derived):
    def run(self, n: int) -> int:
        return self.compute(n) + len(self.shared())
"#;
    let all = relations("Python", &[("inheritance.py", source)]);
    // Control: the direct override keeps its confidence.
    assert_eq!(
        edges(&all, "OVERRIDES", "Middle.compute"),
        [("Base.compute", 0.85)]
    );
    assert_eq!(
        edges(&all, "OVERRIDES", "Derived.shared"),
        [("Base.shared", 0.8)]
    );
    assert!(edges(&all, "OVERRIDES", "Leaf.run").is_empty());
}

#[test]
fn overrides_stop_at_the_nearest_ancestor_declaration() {
    let source = r#"
class Base {
    int compute() { return 1; }
}
class Middle extends Base {
    int compute() { return 2; }
}
class Derived extends Middle {}
class Leaf extends Derived {
    int compute() { return 3; }
}
"#;
    let all = relations("Java", &[("App.java", source)]);
    assert_eq!(
        edges(&all, "OVERRIDES", "Leaf.compute"),
        [("Middle.compute", 0.8)]
    );
    assert_eq!(
        edges(&all, "OVERRIDES", "Middle.compute"),
        [("Base.compute", 0.85)]
    );
}

#[test]
fn overrides_through_an_interface_ancestor() {
    let source = r#"
interface Shape { double area(); }
abstract class Polygon implements Shape {}
class Square extends Polygon {
    public double area() { return 1; }
}
"#;
    let all = relations("Java", &[("App.java", source)]);
    assert_eq!(
        edges(&all, "OVERRIDES", "Square.area"),
        [("Shape.area", 0.8)]
    );
}

fn assert_interface_fanout(
    language: &str,
    path: &str,
    source: &str,
    caller: &str,
    iface: Option<&str>,
) {
    let all = relations(language, &[(path, source)]);
    let calls = all
        .iter()
        .filter(|r| r.0 == "CALLS" && r.1 == caller)
        .collect::<Vec<_>>();
    let mut expected = Vec::new();
    if let Some(iface) = iface {
        expected.push(iface.to_owned());
    }
    expected.extend(
        ["Cat", "Dog"].map(|c| format!("{c}.{}", if language == "C#" { "Owner" } else { "owner" })),
    );
    let mut got = calls.iter().map(|r| r.2.clone()).collect::<Vec<_>>();
    got.sort();
    expected.sort();
    assert_eq!(got, expected, "{language}: {calls:?}");
    for r in calls
        .iter()
        .filter(|r| r.2.starts_with("Cat.") || r.2.starts_with("Dog."))
    {
        assert!(
            r.3 <= 0.7,
            "{language}: implementation edges stay below the interface edge: {r:?}"
        );
        assert_eq!(r.4, PRODUCT, "{language}");
    }
}

#[test]
fn interface_calls_reach_every_implementation_in_java() {
    let source = r#"
interface Pet { String owner(); }
class Dog implements Pet { public String owner() { return "a"; } }
class Cat implements Pet { public String owner() { return "b"; } }
class Callers { String callPet(Pet p) { return p.owner(); } }
"#;
    assert_interface_fanout(
        "Java",
        "App.java",
        source,
        "Callers.callPet",
        Some("Pet.owner"),
    );
}

#[test]
fn interface_calls_reach_every_implementation_in_kotlin() {
    let source = r#"
interface Pet { fun owner(): String }
class Dog : Pet { override fun owner(): String = "a" }
class Cat : Pet { override fun owner(): String = "b" }
fun callPet(p: Pet): String = p.owner()
"#;
    assert_interface_fanout("Kotlin", "App.kt", source, "callPet", Some("Pet.owner"));
}

#[test]
fn interface_calls_reach_every_implementation_in_csharp() {
    let source = r#"
interface IPet { string Owner(); }
class Dog : IPet { public string Owner() { return "a"; } }
class Cat : IPet { public string Owner() { return "b"; } }
class Callers { string CallPet(IPet p) { return p.Owner(); } }
"#;
    assert_interface_fanout(
        "C#",
        "App.cs",
        source,
        "Callers.CallPet",
        Some("IPet.Owner"),
    );
}

#[test]
fn protocol_calls_reach_every_implementation_in_python() {
    let source = r#"
from typing import Protocol


class Pet(Protocol):
    def owner(self) -> str: ...


class Dog(Pet):
    def owner(self) -> str:
        return "a"


class Cat(Pet):
    def owner(self) -> str:
        return "b"


def call_pet(p: Pet) -> str:
    return p.owner()
"#;
    assert_interface_fanout("Python", "app.py", source, "call_pet", Some("Pet.owner"));
}

#[test]
fn interface_calls_reach_two_implementations_in_typescript() {
    let source = r#"
export interface Pet { owner(): string; }
export class Dog implements Pet { owner(): string { return "a"; } }
export class Cat implements Pet { owner(): string { return "b"; } }
export function callPet(p: Pet): string { return p.owner(); }
"#;
    // TypeScript records no method for an interface member.
    assert_interface_fanout("TypeScript", "app.ts", source, "callPet", None);
}

#[test]
fn a_single_typescript_implementation_keeps_its_edge() {
    let source = r#"
export interface Pet { owner(): string; }
export class Dog implements Pet { owner(): string { return "a"; } }
export function callPet(p: Pet): string { return p.owner(); }
"#;
    let all = relations("TypeScript", &[("app.ts", source)]);
    assert_eq!(edges(&all, "CALLS", "callPet"), [("Dog.owner", 0.72)]);
}

#[test]
fn calls_through_a_concrete_base_do_not_fan_out() {
    let python = r#"
class Base:
    def run(self) -> int:
        return 1


class Sub(Base):
    def run(self) -> int:
        return 2


def call_base(b: Base) -> int:
    return b.run()
"#;
    let all = relations("Python", &[("app.py", python)]);
    assert_eq!(edges(&all, "CALLS", "call_base"), [("Base.run", 0.83)]);
    assert_eq!(edges(&all, "OVERRIDES", "Sub.run"), [("Base.run", 0.85)]);
    let java = r#"
class Base { int run() { return 1; } }
class Sub extends Base { int run() { return 2; } }
class Callers { int callBase(Base b) { return b.run(); } }
"#;
    let all = relations("Java", &[("App.java", java)]);
    assert_eq!(
        edges(&all, "CALLS", "Callers.callBase"),
        [("Base.run", 0.83)]
    );
}

#[test]
fn interface_calls_past_the_fanout_cap_stay_on_the_interface() {
    let mut source = String::from("interface Pet { String owner(); }\n");
    for i in 0..=INTERFACE_FANOUT_CAP {
        source.push_str(&format!(
            "class Pet{i} implements Pet {{ public String owner() {{ return \"{i}\"; }} }}\n"
        ));
    }
    source.push_str("class Callers { String callPet(Pet p) { return p.owner(); } }\n");
    let all = relations("Java", &[("App.java", &source)]);
    assert_eq!(
        edges(&all, "CALLS", "Callers.callPet"),
        [("Pet.owner", 0.83)]
    );
}

#[test]
fn java_default_methods_are_reached_through_an_implementing_class() {
    let source = r#"
interface Pet {
    String owner();
    default String greet() { return "hi"; }
    static Pet make() { return null; }
}
class Dog implements Pet { public String owner() { return "a"; } }
class Callers {
    String callGreet(Dog d) { return d.greet(); }
    Pet callMake(Dog d) { return d.make(); }
}
"#;
    let all = relations("Java", &[("App.java", source)]);
    let greet = edges(&all, "CALLS", "Callers.callGreet");
    assert_eq!(greet.len(), 1, "{greet:?}");
    assert_eq!(greet[0].0, "Pet.greet");
    // A static interface method is not inherited by the implementing class.
    assert!(edges(&all, "CALLS", "Callers.callMake").is_empty());
}

#[test]
fn conflicting_java_defaults_resolve_to_nothing() {
    let source = r#"
interface A { default String greet() { return "a"; } }
interface B { default String greet() { return "b"; } }
class Both implements A, B {}
class Callers { String call(Both b) { return b.greet(); } }
"#;
    let all = relations("Java", &[("App.java", source)]);
    assert!(edges(&all, "CALLS", "Callers.call").is_empty());
}

#[test]
fn static_interface_calls_do_not_fan_out() {
    let source = r#"
interface I { static void f() {} }
class C implements I { public static void f() {} }
class Callers { void call() { I.f(); } }
"#;
    let all = relations("Java", &[("App.java", source)]);
    let calls = edges(&all, "CALLS", "Callers.call");
    assert!(calls.iter().all(|(to, _)| *to != "C.f"), "{calls:?}");
}

#[test]
fn abstract_base_classes_count_as_interfaces_in_python() {
    for header in [
        "from abc import ABC\n\n\nclass Pet(ABC):",
        "import abc\n\n\nclass Pet(metaclass=abc.ABCMeta):",
    ] {
        let source = format!(
            r#"{header}
    def owner(self) -> str:
        raise NotImplementedError


class Dog(Pet):
    def owner(self) -> str:
        return "a"


class Cat(Pet):
    def owner(self) -> str:
        return "b"


def call_pet(p: Pet) -> str:
    return p.owner()
"#
        );
        assert_interface_fanout("Python", "app.py", &source, "call_pet", Some("Pet.owner"));
    }
}

#[test]
fn kotlin_interface_methods_with_a_body_are_reached_through_an_implementing_class() {
    let source = r#"
interface Pet {
    fun owner(): String
    fun greet(): String = "hi"
}
class Dog : Pet {
    override fun owner(): String = "a"
}
fun callGreet(d: Dog): String = d.greet()
fun callOwner(d: Dog): String = d.owner()
"#;
    let all = relations("Kotlin", &[("App.kt", source)]);
    let greet = edges(&all, "CALLS", "callGreet");
    assert_eq!(greet.len(), 1, "{greet:?}");
    assert_eq!(greet[0].0, "Pet.greet");
    // Control: a method the class defines resolves to its own declaration.
    let owner = edges(&all, "CALLS", "callOwner");
    assert_eq!(owner.len(), 1, "{owner:?}");
    assert_eq!(owner[0].0, "Dog.owner");
}

#[test]
fn an_abstract_redeclaration_hides_the_default_it_overrides() {
    let source = r#"
interface I { default String f() { return "i"; } }
interface J extends I { String f(); }
abstract class C implements I, J {}
class Callers { String call(C c) { return c.f(); } }
"#;
    let all = relations("Java", &[("App.java", source)]);
    assert!(edges(&all, "CALLS", "Callers.call").is_empty());
    // Control: a subinterface default overrides the one it extends.
    let source = r#"
interface I { default String f() { return "i"; } }
interface J extends I { default String f() { return "j"; } }
class C implements I, J {}
class Callers { String call(C c) { return c.f(); } }
"#;
    let all = relations("Java", &[("App.java", source)]);
    let calls = edges(&all, "CALLS", "Callers.call");
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, "J.f");
}

#[test]
fn interface_fanout_stops_collecting_past_the_cap() {
    let implementers = 5 * INTERFACE_FANOUT_CAP;
    let mut source = String::from("interface Pet { String owner(); }\n");
    for i in 0..implementers {
        source.push_str(&format!(
            "class Pet{i} implements Pet {{ public String owner() {{ return \"{i}\"; }} }}\n"
        ));
    }
    source.push_str("class Callers { String callPet(Pet p) { return p.owner(); } }\n");
    DESCENDANT_LOOKUPS.with(|n| n.set(0));
    let all = relations("Java", &[("App.java", &source)]);
    let lookups = DESCENDANT_LOOKUPS.with(|n| n.get());
    assert_eq!(
        edges(&all, "CALLS", "Callers.callPet"),
        [("Pet.owner", 0.83)]
    );
    // One interface call: the walk stops at the ninth implementation instead
    // of visiting all forty.
    assert!(
        (1..=INTERFACE_FANOUT_CAP + 1).contains(&lookups),
        "{lookups} subtypes examined for {implementers} implementers"
    );
}
