//! A Kotlin parameter, local, loop variable or lambda parameter named like
//! an object is that variable. Real source is parsed before resolution.
use super::*;

/// CALLS and type-use edges as "KIND from -> to", by qualified name.
fn relations(sources: &[(&str, &str)]) -> Vec<String> {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: "Kotlin".into(),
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
    let mut out = std::collections::BTreeSet::new();
    let mut add = |r: Relation| {
        if matches!(
            r.kind.as_str(),
            "CALLS" | "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE"
        ) {
            let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
            out.insert(format!(
                "{} {} -> {}",
                r.kind,
                name(&r.from_id),
                name(&r.to_id)
            ));
        }
    };
    crate::edges::resolve(&inv, &mut add);
    crate::edges::signature::resolve(&inv, &mut add);
    out.into_iter().collect()
}

fn from<'a>(all: &'a [String], caller: &str) -> Vec<&'a str> {
    let needle = format!(" {caller} -> ");
    all.iter()
        .filter(|r| r.contains(&needle))
        .map(String::as_str)
        .collect()
}

#[test]
fn parameter_named_like_an_object_is_the_parameter() {
    let icons = "package ui\ninterface Greeter { fun greet() {} }\nobject DefaultIcon { fun icon() = 1 }\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nobject Foo : Greeter {}\nclass Panel {\n    fun render() = Fallback.icon()\n    fun shadow(Fallback: Other) = Fallback.icon()\n    fun missing() = Fallback.nope()\n    fun inh() = Foo.greet()\n}\n";
    let solo = "package ui\nobject Solo { fun unique() = 1 }\nfun useSolo() = Solo.unique()\n";
    let all = relations(&[("Icons.kt", icons), ("Solo.kt", solo)]);
    assert_eq!(
        from(&all, "Panel.shadow"),
        [
            "CALLS Panel.shadow -> Other.icon",
            "PARAM_TYPE Panel.shadow -> Other",
            "USES_TYPE Panel.shadow -> Other",
        ]
    );
    // Controls: the unshadowed object, a missing member and a lone object.
    assert_eq!(
        from(&all, "Panel.render"),
        ["CALLS Panel.render -> Fallback.icon"]
    );
    assert_eq!(from(&all, "Panel.missing"), Vec::<&str>::new());
    assert_eq!(
        from(&all, "Panel.inh"),
        ["CALLS Panel.inh -> Greeter.greet"]
    );
    assert_eq!(from(&all, "useSolo"), ["CALLS useSolo -> Solo.unique"]);
}

#[test]
fn local_named_like_an_object_is_the_local() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun viaParam(Fallback: Other) = Fallback.icon()\n    fun viaLocal(): Int { val Fallback = Other(); return Fallback.icon() }\n    fun real() = Fallback.icon()\n}\n";
    let all = relations(&[("S.kt", source)]);
    assert_eq!(
        from(&all, "Panel.viaParam"),
        [
            "CALLS Panel.viaParam -> Other.icon",
            "PARAM_TYPE Panel.viaParam -> Other",
            "USES_TYPE Panel.viaParam -> Other",
        ]
    );
    assert_eq!(
        from(&all, "Panel.viaLocal"),
        ["CALLS Panel.viaLocal -> Other.icon"]
    );
    assert_eq!(
        from(&all, "Panel.real"),
        ["CALLS Panel.real -> Fallback.icon"]
    );
}

#[test]
fn lambda_and_loop_variables_shadow_an_object_in_their_body_only() {
    // The object lives in another file and after its uses, so neither
    // declaration order nor file decides the binding.
    let panel = "package ui\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun lam(items: List<Other>) = items.forEach { Fallback -> Fallback.icon() }\n    fun lamTyped() = run { val f = { Fallback: Other -> Fallback.icon() }; f }\n    fun lamPair(m: Map<Int, Other>) = m.forEach { (k, Fallback) -> Fallback.icon() }\n    fun loop(items: List<Other>) { for (Fallback in items) { Fallback.icon() } }\n    fun loopAfter(items: List<Other>) { for (Fallback in items) { Fallback.icon() }; Fallback.icon() }\n    fun safe(Fallback: Other?) = Fallback?.icon()\n    fun trailing(Fallback: Other) = Fallback.icon { }\n    fun before() { Fallback.icon(); val Fallback = Other(); Fallback.icon() }\n    fun self() { val Fallback = Fallback.icon() }\n    fun pick(x: Any) = when (x) { Fallback -> Fallback.icon() else -> 0 }\n    fun real() = Fallback.icon()\n}\n";
    let object = "package ui\nobject Fallback { fun icon() = 2 }\n";
    let all = relations(&[("A.kt", panel), ("B.kt", object)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS "))
            .collect::<Vec<_>>()
    };
    // An element type the graph cannot infer leaves no edge, never the object.
    assert_eq!(calls("Panel.lam"), Vec::<&str>::new());
    assert_eq!(calls("Panel.lamPair"), Vec::<&str>::new());
    assert_eq!(calls("Panel.loop"), Vec::<&str>::new());
    assert_eq!(
        calls("Panel.lamTyped"),
        ["CALLS Panel.lamTyped -> Other.icon"]
    );
    assert_eq!(calls("Panel.safe"), ["CALLS Panel.safe -> Other.icon"]);
    assert_eq!(
        calls("Panel.trailing"),
        ["CALLS Panel.trailing -> Other.icon"]
    );
    assert_eq!(
        from(&all, "Panel.safe")
            .into_iter()
            .filter(|r| r.contains("Fallback"))
            .count(),
        0
    );
    // Outside the binding's scope the name is the object again.
    assert_eq!(
        calls("Panel.loopAfter"),
        ["CALLS Panel.loopAfter -> Fallback.icon"]
    );
    assert_eq!(
        calls("Panel.before"),
        [
            "CALLS Panel.before -> Fallback.icon",
            "CALLS Panel.before -> Other.icon",
        ]
    );
    assert_eq!(calls("Panel.self"), ["CALLS Panel.self -> Fallback.icon"]);
    // A when branch compares with the object; it binds nothing.
    assert_eq!(calls("Panel.pick"), ["CALLS Panel.pick -> Fallback.icon"]);
    assert_eq!(calls("Panel.real"), ["CALLS Panel.real -> Fallback.icon"]);
}

#[test]
fn parameter_typed_as_the_object_it_shadows_keeps_that_type() {
    let source = "object Fallback { fun icon() = 2 }\nclass Panel {\n    fun same(Fallback: Fallback) = Fallback.icon()\n}\n";
    let all = relations(&[("S.kt", source)]);
    assert_eq!(
        from(&all, "Panel.same"),
        [
            "CALLS Panel.same -> Fallback.icon",
            "PARAM_TYPE Panel.same -> Fallback",
            "USES_TYPE Panel.same -> Fallback",
        ]
    );
}

#[test]
fn function_typed_parameters_do_not_hide_a_later_shadowing_parameter() {
    let source = "object Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun hook(done: (Int) -> Unit, Fallback: Other) = Fallback.icon()\n    fun subject(x: Any) = when (x) { Fallback -> Fallback.icon() else -> 0 }\n}\n";
    let all = relations(&[("S.kt", source)]);
    assert_eq!(
        from(&all, "Panel.hook"),
        [
            "CALLS Panel.hook -> Other.icon",
            "PARAM_TYPE Panel.hook -> Other",
            "USES_TYPE Panel.hook -> Other",
        ]
    );
    assert_eq!(
        from(&all, "Panel.subject"),
        ["CALLS Panel.subject -> Fallback.icon"]
    );
}
