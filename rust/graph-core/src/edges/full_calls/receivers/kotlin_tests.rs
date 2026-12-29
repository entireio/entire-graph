//! A Kotlin parameter, local, loop variable or lambda parameter named like
//! an object is that variable. Real source is parsed before resolution.
use super::*;

/// CALLS and type-use edges as "KIND from -> to", by qualified name.
fn relations(sources: &[(&str, &str)]) -> Vec<String> {
    let (all, names) = records(sources);
    let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
    all.iter()
        .map(|r| format!("{} {} -> {}", r.kind, name(&r.from_id), name(&r.to_id)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// CALLS and type-use relations, with each symbol id's qualified name.
fn records(sources: &[(&str, &str)]) -> (Vec<Relation>, HashMap<String, String>) {
    records_of(sources, true)
}

/// `relations`, for a source the file parse reports syntax errors in, as it
/// does for some bodies closed on the line of their declaration.
fn relations_despite_errors(sources: &[(&str, &str)]) -> Vec<String> {
    let (all, names) = records_of(sources, false);
    let name = |id: &str| names.get(id).cloned().unwrap_or_else(|| id.to_owned());
    all.iter()
        .map(|r| format!("{} {} -> {}", r.kind, name(&r.from_id), name(&r.to_id)))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn records_of(sources: &[(&str, &str)], strict: bool) -> (Vec<Relation>, HashMap<String, String>) {
    let files = sources
        .iter()
        .map(|&(path, text)| File {
            id: format!("file:{path}"),
            path: path.into(),
            language: if path.ends_with(".java") {
                "Java"
            } else {
                "Kotlin"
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
    assert!(!strict || inv.failures.is_empty(), "{:?}", inv.failures);
    let names = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), s.qualified_name.clone()))
        .collect::<HashMap<_, _>>();
    let mut out = Vec::new();
    let mut add = |r: Relation| {
        if matches!(
            r.kind.as_str(),
            "CALLS" | "CONSTRUCTS" | "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE"
        ) {
            out.push(r);
        }
    };
    crate::edges::resolve(&inv, &mut add);
    crate::edges::signature::resolve(&inv, &mut add);
    (out, names)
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
        [
            "CALLS Panel.viaLocal -> Other.icon",
            "CONSTRUCTS Panel.viaLocal -> Other"
        ]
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

#[test]
fn qualified_and_annotated_forms_keep_their_meaning() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nobject Factory { fun create(): Other = Other() }\nclass create { fun icon() = 9 }\nannotation class Named(val v: String)\nclass Panel {\n    fun visit(cb: (Other) -> Unit) {}\n    fun qual(Fallback: Other) { Fallback.icon(); ui.Fallback.icon() }\n    fun multi(): Int {\n        val Fallback: Int =\n            Fallback.icon()\n        return Fallback\n    }\n    fun nullable(): Int {\n        val Fallback: Other? = null\n        return Fallback?.icon() ?: 0\n    }\n    fun cb() = visit { Fallback -> Fallback.icon() }\n    fun ann(@Named(\"x\") Fallback: Other) = Fallback.icon()\n    @Throws(IllegalStateException::class) fun thrown(Fallback: Other) = Fallback.icon()\n    fun fac(): Int { val Fallback = Factory.create(); return Fallback.icon() }\n}\n";
    let all = relations(&[("A.kt", source)]);
    let edges = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| !r.contains(" -> Named") && !r.contains("Factory.create"))
            .collect::<Vec<_>>()
    };
    // The qualified object call stays; the bare name is the parameter.
    assert_eq!(
        edges("Panel.qual"),
        [
            "CALLS Panel.qual -> Fallback.icon",
            "CALLS Panel.qual -> Other.icon",
            "PARAM_TYPE Panel.qual -> Other",
            "USES_TYPE Panel.qual -> Other",
        ]
    );
    // An initializer on the next line still reads the object.
    assert_eq!(edges("Panel.multi"), ["CALLS Panel.multi -> Fallback.icon"]);
    // A nullable type ends its line with `?`; the next line is a new statement.
    assert_eq!(
        edges("Panel.nullable"),
        ["CALLS Panel.nullable -> Other.icon"]
    );
    // The callback's parameter type types the trailing lambda.
    assert_eq!(
        edges("Panel.cb"),
        [
            "CALLS Panel.cb -> Other.icon",
            "CALLS Panel.cb -> Panel.visit"
        ]
    );
    for caller in ["Panel.ann", "Panel.thrown"] {
        assert_eq!(
            edges(caller),
            [
                format!("CALLS {caller} -> Other.icon"),
                format!("PARAM_TYPE {caller} -> Other"),
                format!("USES_TYPE {caller} -> Other"),
            ]
        );
    }
    // A member call is not a constructor (never `create.icon`); its unique
    // declared return type `Other` types the local.
    assert_eq!(edges("Panel.fac"), ["CALLS Panel.fac -> Other.icon"]);
}

#[test]
fn an_unclosed_loop_header_before_a_multibyte_end_binds_nothing() {
    let from = Symbol {
        language: "Kotlin".into(),
        signature: "fun f()".into(),
        ..Default::default()
    };
    let block = "fun f() { Fallback.icon(); for (x in \u{e9}";
    let facts = crate::syntax::kotlin_members::read("A.kt", block.as_bytes()).unwrap_or_default();
    let visible = super::kotlin::visible(&facts, 0, block.len());
    let shadows = super::kotlin::shadows(
        &from,
        &File::default(),
        block,
        0,
        &visible,
        None,
        &Default::default(),
        &Default::default(),
        |_| true,
        &|_, _| String::new(),
        &|_, _| String::new(),
        &|ty, _| ty.to_owned(),
    );
    assert!(shadows.get("Fallback").is_none());
}

#[test]
fn a_local_aliasing_the_object_keeps_the_object() {
    let source = "package ui\nobject Fallback { fun icon() = 1 }\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun alias() { val Fallback = Fallback; Fallback.icon() }\n    fun qualified() {\n        val Fallback = ui.Fallback\n        Fallback.icon()\n    }\n    fun unknown(make: () -> Other) { val Fallback = make(); Fallback.icon() }\n}\n";
    let all = relations(&[("A.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && !r.ends_with("-> make"))
            .collect::<Vec<_>>()
    };
    assert_eq!(calls("Panel.alias"), ["CALLS Panel.alias -> Fallback.icon"]);
    assert_eq!(
        calls("Panel.qualified"),
        ["CALLS Panel.qualified -> Fallback.icon"]
    );
    // A value of unknown type is still not the object.
    assert_eq!(calls("Panel.unknown"), Vec::<&str>::new());
}

#[test]
fn a_local_aliasing_a_parameter_takes_the_parameter_type() {
    let source = "object Fallback { fun icon() = 2 }\nobject Other { fun icon() = 3 }\nclass Q {\n    fun f(Other: Fallback) { val Fallback = Other; Fallback.icon() }\n    fun g() { val Fallback = Other; Fallback.icon() }\n}\n";
    let all = relations(&[("B.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS "))
            .collect::<Vec<_>>()
    };
    assert_eq!(calls("Q.f"), ["CALLS Q.f -> Fallback.icon"]);
    // Control: with no such value, the name is the object.
    assert_eq!(calls("Q.g"), ["CALLS Q.g -> Other.icon"]);
}

#[test]
fn catch_parameters_when_subjects_and_function_values_are_bindings() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Oops : Exception() { fun icon() = 4 }\nclass P(val Fallback: Other)\nclass Panel {\n    fun ft(Fallback: () -> Other) = Fallback().icon()\n    fun made() = Fallback.icon()\n    fun c() { try { } catch (Fallback: Oops) { Fallback.icon() }; Fallback.icon() }\n    fun w(): Int = when (val Fallback = Other()) { else -> Fallback.icon() }\n    fun subject(x: Any): Int = when (x) { Fallback -> Fallback.icon() else -> 0 }\n}\n";
    let all = relations(&[("A.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS "))
            .collect::<Vec<_>>()
    };
    // Invoking a function-typed parameter constructs nothing.
    assert_eq!(calls("Panel.ft"), Vec::<&str>::new());
    assert_eq!(
        from(&all, "Panel.ft")
            .iter()
            .filter(|r| r.starts_with("CONSTRUCTS "))
            .count(),
        0
    );
    assert_eq!(calls("Panel.made"), ["CALLS Panel.made -> Fallback.icon"]);
    // The caught exception is the binding inside its block only.
    assert_eq!(
        calls("Panel.c"),
        [
            "CALLS Panel.c -> Fallback.icon",
            "CALLS Panel.c -> Oops.icon"
        ]
    );
    assert_eq!(calls("Panel.w"), ["CALLS Panel.w -> Other.icon"]);
    assert_eq!(
        calls("Panel.subject"),
        ["CALLS Panel.subject -> Fallback.icon"]
    );
    // A constructor parameter name is a value: no type use of the object.
    assert_eq!(
        from(&all, "P.constructor")
            .into_iter()
            .filter(|r| r.contains("Fallback"))
            .collect::<Vec<_>>(),
        Vec::<&str>::new()
    );
}

#[test]
fn a_qualified_constructor_names_the_type_beside_a_shadowing_parameter() {
    let source = "package ui\nclass Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun f(Fallback: Other) { Fallback.icon(); ui.Fallback().icon() }\n    fun g(Fallback: () -> Other) = Fallback().icon()\n}\n";
    let all = relations(&[("A.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && !r.ends_with("-> Fallback"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        calls("Panel.f"),
        [
            "CALLS Panel.f -> Fallback.icon",
            "CALLS Panel.f -> Other.icon"
        ]
    );
    assert_eq!(calls("Panel.g"), Vec::<&str>::new());
}

#[test]
fn a_local_class_constructor_property_is_no_local_of_the_function() {
    let source = "object Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Panel {\n    fun f() { class Local(private val Fallback: Other); Fallback.icon() }\n    fun g() { class Tagged(@Volatile var Fallback: Other); Fallback.icon() }\n    fun h() { run({ val Fallback = Other(); Fallback.icon() }) }\n}\n";
    let all = relations(&[("A.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && !r.ends_with("-> Other"))
            .collect::<Vec<_>>()
    };
    // The property is the local class's, so the object call stays. (The
    // flat `val X: T` inference also adds Other.icon, as on main.)
    for caller in ["Panel.f", "Panel.g"] {
        let want = format!("CALLS {caller} -> Fallback.icon");
        assert!(calls(caller).contains(&want.as_str()), "{caller}");
    }
    // A local inside a lambda argument is still a local.
    assert_eq!(calls("Panel.h"), ["CALLS Panel.h -> Other.icon"]);
}

#[test]
fn class_properties_and_type_parameters_named_like_an_object() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Third { fun icon() = 4 }\nclass P(val Fallback: Other) {\n    fun bare() = Fallback.icon()\n    fun self() = this.Fallback.icon()\n    fun local(): Int { val Fallback = Third(); return Fallback.icon() }\n    fun param(Fallback: Third) = this.Fallback.icon()\n}\nclass Q {\n    val Fallback: Third = Third()\n    fun body() = Fallback.icon()\n}\nclass R {\n    val Fallback = make()\n    fun make(): Any = 1\n    fun unknown() = Fallback.icon()\n}\nopen class Base(val Fallback: Other)\nclass Sub : Base(Other()) {\n    fun inherited() = Fallback.icon()\n}\nclass Plain {\n    fun control() = Fallback.icon()\n}\nfun <Fallback : Other> bounded(x: Fallback) = x.icon()\nfun <Fallback> free(x: Fallback) = x.icon()\nclass Box<Fallback : Other>(val item: Fallback) {\n    fun member(x: Fallback) = x.icon()\n}\nfun objectTyped(x: Fallback) = x.icon()\nfun List<Fallback>.extension(x: Fallback) = x.icon()\nfun make(): Fallback = Fallback\nclass Aliased {\n    val Fallback = ui.Fallback\n    fun aliased() = Fallback.icon()\n}\nclass FromParam(Other: Fallback) {\n    val Fallback = Other\n    fun fromParam() = Fallback.icon()\n}\nopen class SplitPrivate(\n    private\n    val Fallback: Other\n)\nclass SplitSub : SplitPrivate(Other()) {\n    fun split() = Fallback.icon()\n}\nopen class AnnotatedPrivate {\n    private\n    @Volatile\n    var Fallback: Other = Other()\n}\nclass AnnotatedSub : AnnotatedPrivate() {\n    fun annotated() = Fallback.icon()\n}\nopen class Prot(protected val Fallback: Other)\nclass ProtSub : Prot(Other()) {\n    fun prot() = Fallback.icon()\n}\nclass Lazy {\n    val Fallback by lazy { Other() }\n    fun lazy() = Fallback.icon()\n}\nclass GetterOnly {\n    val Fallback get() = Other()\n    fun getter() = Fallback.icon()\n}\nclass TypedGetter {\n    val Fallback: Other get() = Other()\n    fun typed() = Fallback.icon()\n}\nclass OneA(val Fallback: Other); class OneB(val Fallback: Third) {\n    fun oneB() = Fallback.icon()\n}\nenum class Kind {\n    ONE;\n    val Fallback: Other = Other()\n    fun kind() = Fallback.icon()\n}\nfun <Fallback> factory() { val x = make(); x.icon() }\nclass Holder(val item: Fallback) {\n    fun <Fallback> method() = item.icon()\n}\nopen class Base2<T>\nclass Adapter : Base2<Fallback>() {\n    fun draw(x: Fallback) = x.icon()\n}\n@Suppress(\"x\") fun <Fallback : Other> annotated(x: Fallback) = x.icon()\nopen class Secret(private val Fallback: Other)\nclass Peek : Secret(Other()) {\n    fun peek() = Fallback.icon()\n}\nopen class Mixed(private val id: Int, val Fallback: Other)\nclass MixedSub : Mixed(1, Other()) {\n    fun mixed() = Fallback.icon()\n}\nprivate open class PrivBase(val Fallback: Other)\nprivate class PrivSub : PrivBase(Other()) {\n    fun priv() = Fallback.icon()\n}\n";
    let all = relations(&[("Members.kt", source)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && !r.ends_with("-> R.make"))
            .collect::<Vec<_>>()
    };
    // A constructor property, bare or after this., and over a parameter.
    assert_eq!(calls("P.bare"), ["CALLS P.bare -> Other.icon"]);
    assert_eq!(calls("P.self"), ["CALLS P.self -> Other.icon"]);
    assert_eq!(calls("P.param"), ["CALLS P.param -> Other.icon"]);
    // A local shadows the property in turn.
    assert_eq!(calls("P.local"), ["CALLS P.local -> Third.icon"]);
    // A body property, one of unknown type, and an inherited one.
    assert_eq!(calls("Q.body"), ["CALLS Q.body -> Third.icon"]);
    assert_eq!(calls("R.unknown"), Vec::<&str>::new());
    assert_eq!(
        calls("Sub.inherited"),
        ["CALLS Sub.inherited -> Other.icon"]
    );
    // Type parameters: through the bound, or nothing without one.
    assert_eq!(calls("bounded"), ["CALLS bounded -> Other.icon"]);
    assert_eq!(calls("free"), Vec::<&str>::new());
    assert_eq!(calls("Box.member"), ["CALLS Box.member -> Other.icon"]);
    // Controls keep the object.
    assert_eq!(
        calls("Plain.control"),
        ["CALLS Plain.control -> Fallback.icon"]
    );
    assert_eq!(calls("objectTyped"), ["CALLS objectTyped -> Fallback.icon"]);
    // Type arguments of an extension receiver or a supertype bind nothing,
    // a function's type parameter does not retype a class property, an
    // annotated generic function still binds its own, and a private property
    // of an ancestor is not visible.
    // A bare name in an initializer is the constructor parameter of that
    // name first.
    assert_eq!(
        calls("FromParam.fromParam"),
        ["CALLS FromParam.fromParam -> Fallback.icon"]
    );
    // A private base property is not inherited, wherever its modifiers sit;
    // a protected one is.
    for caller in ["SplitSub.split", "AnnotatedSub.annotated"] {
        assert_eq!(
            calls(caller),
            [format!("CALLS {caller} -> Fallback.icon")],
            "{caller}"
        );
    }
    assert_eq!(calls("ProtSub.prot"), ["CALLS ProtSub.prot -> Other.icon"]);
    // The member is the declaring class's, even with another class of the
    // same property on that line; enum bodies declare members too.
    assert_eq!(calls("OneB.oneB"), ["CALLS OneB.oneB -> Third.icon"]);
    assert_eq!(calls("Kind.kind"), ["CALLS Kind.kind -> Other.icon"]);
    // A delegate or an untyped getter is a value of unknown type: no edge.
    assert_eq!(calls("Lazy.lazy"), Vec::<&str>::new());
    assert_eq!(calls("GetterOnly.getter"), Vec::<&str>::new());
    assert_eq!(
        calls("TypedGetter.typed"),
        ["CALLS TypedGetter.typed -> Other.icon"]
    );
    // A property initialized with the object has the object's type.
    assert_eq!(
        calls("Aliased.aliased"),
        ["CALLS Aliased.aliased -> Fallback.icon"]
    );
    // A function's type parameter does not retype a factory's declared result.
    assert!(calls("factory").contains(&"CALLS factory -> Fallback.icon"));
    // Only this property's own modifiers make it private.
    for caller in ["MixedSub.mixed", "PrivSub.priv"] {
        assert_eq!(
            calls(caller),
            [format!("CALLS {caller} -> Other.icon")],
            "{caller}"
        );
    }
    for caller in ["extension", "Holder.method", "Adapter.draw", "Peek.peek"] {
        assert_eq!(
            calls(caller),
            [format!("CALLS {caller} -> Fallback.icon")],
            "{caller}"
        );
    }
    // The annotation hides the parameter types from the flat inference, so
    // nothing is inferred; what matters is that the object is not called.
    assert!(calls("annotated").iter().all(|r| !r.contains("Fallback")));
    // No type use of the object from a property or type parameter name.
    for caller in [
        "P.constructor",
        "Base.constructor",
        "Box.constructor",
        "bounded",
    ] {
        assert!(
            from(&all, caller)
                .iter()
                .all(|r| !r.ends_with("-> Fallback")),
            "{caller}"
        );
    }
}

#[test]
fn a_constructor_call_outside_a_binding_scope_still_constructs() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Oops : Exception() { fun icon() = 4 }\nclass Forms {\n    fun visit(cb: (Other) -> Unit) {}\n    fun lambda() = visit { Fallback -> Fallback.icon() }\n    fun typedLambda() = run { val f = { Fallback: Other -> Fallback.icon() }; f }\n    fun loop(items: List<Other>) { for (Fallback: Other in items) { Fallback.icon() }; Fallback.icon() }\n    fun caught() { try { } catch (Fallback: Oops) { Fallback.icon() } }\n    fun subject(): Int = when (val Fallback = Other()) { else -> Fallback.icon() }\n    fun branch(x: Any): Int = when (x) { Fallback -> Fallback.icon() else -> 0 }\n    fun before() { Fallback.icon(); val Fallback = Other(); Fallback.icon() }\n    fun alias() { val Fallback = Fallback; Fallback.icon() }\n    fun qualified(Fallback: Other) { ui.Fallback.icon() }\n    fun invoked(Fallback: () -> Other) = Fallback().icon()\n}\nclass Maker { fun make() = 1 }\nfun ctorBefore() { Maker(); val Maker = 1 }\nfun ctorInit() { val Maker = Maker() }\nfun ctorOutside() { run { val Maker = 1 }; Maker() }\nfun ctorInvoked(Maker: () -> Int) = Maker()\nclass Boxed<T> { fun make() = 1 }\nfun genericBefore() { Boxed<Int>(); val Boxed = 1 }\nfun oneLine(flag: Boolean): Int {\n    val Fallback = if (flag) Other() else Other()\n    return Fallback.icon()\n}\nfun nested(flag: Boolean): Int {\n    val Fallback = pick(if (flag) Other() else Other())\n    return Fallback.icon()\n}\nfun pick(x: Other): Other = x\nfun makeOther(): Other = Other()\nfun fromFactory(): Int {\n    val Fallback = makeOther()\n    return Fallback.icon()\n}\nfun conditional(flag: Boolean): Int {\n    val Fallback = if (flag)\n        Fallback.icon()\n    else\n        Fallback.icon() + 1\n    return Fallback\n}\n";
    let all = relations(&[("Forms.kt", source)]);
    let constructs = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CONSTRUCTS "))
            .collect::<Vec<_>>()
    };
    for caller in ["ctorBefore", "ctorInit", "ctorOutside"] {
        assert_eq!(
            constructs(caller),
            [format!("CONSTRUCTS {caller} -> Maker")],
            "{caller}"
        );
    }
    assert_eq!(constructs("ctorInvoked"), Vec::<&str>::new());
    // A generic constructor call before the local still constructs.
    assert_eq!(
        constructs("genericBefore"),
        ["CONSTRUCTS genericBefore -> Boxed"]
    );
    // A complete one-line `if` initializer ends its statement on that line,
    // so the call after it is the local's.
    for caller in ["oneLine", "nested", "fromFactory"] {
        let calls = from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>();
        if caller == "oneLine" {
            // The `if` expression's type is not inferred; the object must not be.
            assert!(calls.is_empty(), "{caller}: {calls:?}");
        } else {
            // A declared return type types the local.
            assert_eq!(calls, [format!("CALLS {caller} -> Other.icon")], "{caller}");
        }
    }
    // An initializer whose `if` branches sit on the following lines still
    // reads the object.
    let calls = from(&all, "conditional")
        .into_iter()
        .filter(|r| r.starts_with("CALLS "))
        .collect::<Vec<_>>();
    assert_eq!(calls, ["CALLS conditional -> Fallback.icon"]);
    assert_eq!(constructs("Forms.invoked"), Vec::<&str>::new());
}

#[test]
fn a_call_types_a_binding_only_through_its_own_unique_declared_return() {
    let source = "package ui\nimport lib.makeLibOther\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Third { fun icon() = 4 }\nfun makeOther(): Other = Other()\nfun makeThird(): Third = Third()\nfun noType() = Other()\nfun pick(x: Int): Other = Other()\nfun pick(x: String): Third = Third()\nfun <T> same(x: T): T = x\nfun maybe(): Other? = null\nobject Factory { fun create(): Other = Other() }\nfun twoLocals(a: Boolean): Int {\n    if (a) {\n        val Fallback = makeOther()\n        return Fallback.icon()\n    } else {\n        val Fallback = makeThird()\n        return Fallback.icon()\n    }\n}\nfun nestedRedeclared(): Int {\n    val Fallback = makeOther()\n    run {\n        val Fallback = makeThird()\n        Fallback.icon()\n    }\n    return Fallback.icon()\n}\nfun overloaded() { val Fallback = pick(1); Fallback.icon() }\nfun genericLocal() { val Fallback = same(Other()); Fallback.icon() }\nfun untyped() { val Fallback = noType(); Fallback.icon() }\nfun nullable() { val Fallback = maybe(); Fallback?.icon() }\nfun qualifiedFactory() { val Fallback = Factory.create(); Fallback.icon() }\nfun chained() { val Fallback = makeOther().let { it }; Fallback.icon() }\nfun control() = Fallback.icon()\nclass Props {\n    val Fallback = Factory.create()\n    fun prop() = Fallback.icon()\n}\nclass PropsUntyped {\n    val Fallback = noType()\n    fun untyped() = Fallback.icon()\n}\nclass PropsOverloaded {\n    val Fallback = pick(1)\n    fun over() = Fallback.icon()\n}\nclass PropsGeneric {\n    val Fallback = same(Other())\n    fun gen() = Fallback.icon()\n}\nclass Defaults(val Fallback: Other = makeOther()) {\n    fun def() = Fallback.icon()\n}\nclass DefaultsThird(val Fallback: Third = Third()) {\n    fun def() = Fallback.icon()\n}\nopen class BaseMaker { fun make(): Other = Other() }\nclass Inherits : BaseMaker() {\n    fun inherited(): Int {\n        val Fallback = make()\n        return Fallback.icon()\n    }\n}\nclass Cycle {\n    val A = B.f()\n    val B = A.g()\n    val Fallback = A.g()\n    fun cycle() = Fallback.icon()\n}\nclass Wrapper { val b = Factory }\nfun dottedValue(a: Wrapper) { val Fallback = a.b.create(); Fallback.icon() }\nobject OtherFactory { fun create(): Third = Third() }\nfun twoReceivers(flag: Boolean): Int {\n    if (flag) {\n        val f = Factory\n        val Fallback = f.create()\n        return Fallback.icon()\n    } else {\n        val f = OtherFactory\n        val Fallback = f.create()\n        return Fallback.icon()\n    }\n}\nfun makeFallback(): Fallback = Fallback\nfun <Fallback> genericCaller() {\n    val Fallback = makeFallback()\n    Fallback.icon()\n}\nclass HoldsFactory {\n    val Fallback = makeFallback()\n    fun <Fallback> held() = Fallback.icon()\n}\nclass DefaultFallback(val Fallback: Fallback = makeFallback()) {\n    fun <Fallback> defaulted() = Fallback.icon()\n}\nclass Shelf<Fallback> { fun take(): Fallback = error(\"empty\") }\nclass BoundShelf<Fallback : Other> { fun take(): Fallback = error(\"empty\") }\nfun fromShelf(s: Shelf<Other>) { val Fallback = s.take(); Fallback.icon() }\nfun fromBoundShelf(s: BoundShelf<Other>) { val Fallback = s.take(); Fallback.icon() }\nfun crossFile(): Int {\n    val Fallback = lib.makeLibOther()\n    return Fallback.icon()\n}\nfun crossImported(): Int {\n    val Fallback = makeLibOther()\n    return Fallback.icon()\n}\nclass InvokesParameter(makeOther: () -> Fallback) {\n    val Fallback = makeOther()\n    fun invoked() = Fallback.icon()\n}\nfun invokesLocal(makeOther: () -> Third): Int {\n    val Fallback = makeOther()\n    return Fallback.icon()\n}\nfun laterLocal(): Int {\n    val Fallback = makeOther()\n    val r = Fallback.icon()\n    val makeOther = 0\n    return r + makeOther\n}\nfun innermost(x: Third): Int {\n    val x = Other()\n    val Fallback = x\n    return Fallback.icon()\n}\n";
    let all = relations(&[("Factories.kt", source), ("lib/Lib.kt", LIB)]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // Two same-named locals, and a local re-declared in a nested block, each
    // take their own initializer's type.
    for caller in ["twoLocals", "nestedRedeclared"] {
        assert_eq!(
            icons(caller),
            [
                format!("CALLS {caller} -> Other.icon"),
                format!("CALLS {caller} -> Third.icon")
            ],
            "{caller}"
        );
    }
    // A unique declared return, nullable or qualified, types the binding.
    for caller in ["nullable", "qualifiedFactory", "Props.prop", "Defaults.def"] {
        assert_eq!(
            icons(caller),
            [format!("CALLS {caller} -> Other.icon")],
            "{caller}"
        );
    }
    assert_eq!(
        icons("DefaultsThird.def"),
        ["CALLS DefaultsThird.def -> Third.icon"]
    );
    // Overloads, a generic result, no declared return or a chained call:
    // unknown, so shadowed with no edge.
    for caller in [
        "overloaded",
        "genericLocal",
        "untyped",
        "chained",
        "PropsUntyped.untyped",
        "PropsOverloaded.over",
        "PropsGeneric.gen",
    ] {
        assert_eq!(icons(caller), Vec::<&str>::new(), "{caller}");
    }
    assert_eq!(icons("control"), ["CALLS control -> Fallback.icon"]);
    // An inherited factory is reached through the class's ancestors.
    assert_eq!(
        icons("Inherits.inherited"),
        ["CALLS Inherits.inherited -> Other.icon"]
    );
    // Members calling through each other, a dotted value receiver and a
    // receiver declared twice are unknown: shadowed, no edge.
    for caller in ["Cycle.cycle", "dottedValue", "twoReceivers"] {
        assert_eq!(icons(caller), Vec::<&str>::new(), "{caller}");
    }
    // A factory's return type is read where the factory is declared, so a
    // caller's own type parameter of that name does not rebind it, for a
    // local, a property or a constructor default.
    for caller in [
        "genericCaller",
        "HoldsFactory.held",
        "DefaultFallback.defaulted",
    ] {
        assert_eq!(
            icons(caller),
            [format!("CALLS {caller} -> Fallback.icon")],
            "{caller}"
        );
    }
    // A factory returning its generic class's type parameter: the bound,
    // or unknown without one; never the object.
    assert_eq!(
        icons("fromBoundShelf"),
        ["CALLS fromBoundShelf -> Other.icon"]
    );
    assert_eq!(icons("fromShelf"), Vec::<&str>::new());
    // `make()` invoking a constructor parameter or a parameter named like
    // the call is not the top-level factory: unknown, no edge.
    assert_eq!(icons("InvokesParameter.invoked"), Vec::<&str>::new());
    assert_eq!(icons("invokesLocal"), Vec::<&str>::new());
    // A local of that name declared after the binding is not yet in scope:
    // the call is still the factory.
    assert_eq!(icons("laterLocal"), ["CALLS laterLocal -> Other.icon"]);
    // A bare name is the innermost binding: the local `x`, not the parameter.
    assert_eq!(icons("innermost"), ["CALLS innermost -> Other.icon"]);
}

const LIB: &str =
    "package lib\nclass Other { fun icon() = 30 }\nfun makeLibOther(): Other = Other()\n";

#[test]
fn a_factory_in_another_file_resolves_its_return_type_there() {
    let caller = "package ui\nimport lib.makeLibOther\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nfun crossImported(): Int {\n    val Fallback = makeLibOther()\n    return Fallback.icon()\n}\nfun crossFile(): Int {\n    val Fallback = lib.makeLibOther()\n    return Fallback.icon()\n}\n";
    let files = [("Caller.kt", caller), ("lib/Lib.kt", LIB)]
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
    let mut icons = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS"
            && (r.to_id.ends_with("Other.icon") || r.to_id.ends_with("Fallback.icon"))
        {
            icons.push((r.from_id.clone(), r.to_id.clone()));
        }
    });
    let from = |name: &str| {
        icons
            .iter()
            .filter(|(f, _)| f.ends_with(&format!(":{name}")))
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
    };
    // The return type `Other` is read in lib/Lib.kt, not as the caller's
    // own `ui.Other`.
    let imported = from("crossImported");
    assert_eq!(imported.len(), 1, "{imported:?}");
    assert!(imported[0].contains("lib/Lib.kt"), "{imported:?}");
    // A package-qualified call has no receiver value or type: unknown, so
    // shadowed with no edge, never the object.
    assert_eq!(from("crossFile"), Vec::<&str>::new());
}

#[test]
fn a_cpp_namespace_qualified_property_type_is_no_declaration_id() {
    let source = "namespace ns { struct Foo { void bar() {} }; }\nstruct Holder {\n    ns::Foo value;\n    void f() { value.bar(); }\n};\n";
    let mut inv = Inventory {
        files: vec![File {
            id: "file:a.cpp".into(),
            path: "a.cpp".into(),
            language: "C++".into(),
            content: source.into(),
            ..Default::default()
        }],
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut calls = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            calls.push(r.to_id.clone());
        }
    });
    assert!(calls.iter().any(|t| t.ends_with("Foo.bar")), "{calls:?}");
}

#[test]
fn a_nested_type_parameter_shadows_a_local_class() {
    let source = "package example
open class Base { fun run() {} }
fun outer() {
    class Product { fun run() {} }
    fun <Product : Base> use(p: Product) { p.run() }
    fun <Product> unknown(q: Product) { q.run() }
    fun plain(r: Product) { r.run() }
}
fun <Item : Base> enclosing() {
    class Item { fun run() {} }
    fun inside(s: Item) { s.run() }
}
";
    let (edges, names) = records(&[("Client.kt", source)]);
    let targets = |site: &str| {
        edges
            .iter()
            .filter(|r| {
                r.kind == "CALLS"
                    && r.evidence
                        .iter()
                        .any(|e| e.kind == "call_site" && e.detail == site)
            })
            .map(|r| names[&r.to_id].as_str())
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!(targets("p.run"), ["Base.run"].into());
    assert!(targets("q.run").is_empty());
    assert_eq!(targets("r.run"), ["Product.run"].into());
    assert_eq!(targets("s.run"), ["Item.run"].into());
}

#[test]
fn a_type_parameter_in_scope_is_read_before_any_type_of_that_name() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nclass Third { fun icon() = 4 }\nfun make(): Other = Other()\nclass CtorB<Fallback : Other>(val Fallback: Fallback) { fun s() = Fallback.icon() }\nclass CtorTwo<A, Fallback : Other>(val Fallback: Fallback) { fun s() = Fallback.icon() }\nclass CtorLine<\n    Fallback : Other\n>(val Fallback: Fallback) { fun s() = Fallback.icon() }\nclass CtorWhere<Fallback>(val Fallback: Fallback) where Fallback : Third { fun s() = Fallback.icon() }\nclass CtorG<Fallback>(val Fallback: Fallback = make()) { fun s() = Fallback.icon() }\nclass Outer<Fallback : Other> {\n    inner class In { fun s(Fallback: Fallback) = Fallback.icon() }\n    class Nested { fun s(Fallback: Fallback) = Fallback.icon() }\n    inner class Deeper {\n        inner class Deepest {\n            fun s(Fallback: Fallback) = Fallback.icon()\n        }\n    }\n    fun local(): Int { val Fallback: Fallback = error(\"x\"); return Fallback.icon() }\n    fun param(Fallback: Fallback) = Fallback.icon()\n}\nclass Body<Fallback : Other> { val Fallback: Fallback = error(\"x\"); fun s() = Fallback.icon() }\nfun <Fallback : Other> fn(x: Fallback) = x.icon()\nclass Box2<Fallback : Other> { fun take(): Fallback = error(\"x\") }\nfun fromBox(b: Box2<Other>) { val Fallback = b.take(); Fallback.icon() }\nopen class GenericBase<Fallback : Other>(val Fallback: Fallback)\nclass GenericSub : GenericBase<Other>(Other()) { fun sub() = Fallback.icon() }\nfun f(x: Fallback) {\n    fun <Fallback> f() {}\n    x.icon()\n}\nfun f2(x: Fallback) {\n    fun <Fallback : Other> f2(y: Fallback) = y.icon()\n}\nclass Qualified<Other> {\n    val Fallback: ui.Other = ui.Other()\n    fun q() = Fallback.icon()\n}\nclass QualifiedCtor<Other> {\n    val Fallback = ui.Other()\n    fun q() = Fallback.icon()\n}\nopen class Holder(val Fallback: Other)\nfun <Receiver : Holder> Receiver.viaBound() = Fallback.icon()\nfun <Fallback : Holder> Fallback.viaNamedBound() = Fallback.icon()\nfun control() = Fallback.icon()\n";
    let all = relations(&[("TypeParameters.kt", source)]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // Constructor properties, with one or two type parameters, the bound on
    // its own line, or in a `where` clause; an inner class (at any depth),
    // a method's local and parameter, a body property, a function type
    // parameter, an extension receiver, a generic factory's result and an
    // inherited generic property: each through its bound.
    for (caller, ty) in [
        ("CtorB.s", "Other"),
        ("CtorTwo.s", "Other"),
        ("CtorLine.s", "Other"),
        ("CtorWhere.s", "Third"),
        ("Outer.In.s", "Other"),
        ("Outer.Deeper.Deepest.s", "Other"),
        ("Outer.local", "Other"),
        ("Outer.param", "Other"),
        ("Body.s", "Other"),
        ("fn", "Other"),
        ("fromBox", "Other"),
        ("GenericSub.sub", "Other"),
    ] {
        assert_eq!(
            icons(caller),
            [format!("CALLS {caller} -> {ty}.icon")],
            "{caller}"
        );
    }
    // Unbounded, the parameter is of unknown type: no edge, not the object.
    assert_eq!(icons("CtorG.s"), Vec::<&str>::new());
    // A nested class does not see the outer parameter: the name is the
    // object again, as is the unshadowed control.
    assert_eq!(
        icons("Outer.Nested.s"),
        ["CALLS Outer.Nested.s -> Fallback.icon"]
    );
    assert_eq!(icons("control"), ["CALLS control -> Fallback.icon"]);
    // A nested function of the same name declares its own type parameter;
    // the outer function's `x: Fallback` is still the object.
    assert_eq!(icons("f"), ["CALLS f -> Fallback.icon"]);
    // A nested function with its own type parameter reads its own, not the
    // enclosing same-named function's (which declares none).
    assert_eq!(icons("f2"), ["CALLS f2 -> Other.icon"]);
    // A qualified type or constructor names the type, never a same-named
    // type parameter.
    for caller in ["Qualified.q", "QualifiedCtor.q"] {
        assert_eq!(
            icons(caller),
            [format!("CALLS {caller} -> Other.icon")],
            "{caller}"
        );
    }
    // Inside an extension on a bounded type parameter, a property of the
    // bound class shadows the object, whichever name the parameter has.
    for caller in ["viaBound", "viaNamedBound"] {
        assert_eq!(
            icons(caller),
            [format!("CALLS {caller} -> Other.icon")],
            "{caller}"
        );
    }
    // No type use of the object from a type-parameter name.
    for caller in [
        "CtorB.constructor",
        "CtorTwo.constructor",
        "Outer.In.s",
        "Outer.Deeper.Deepest.s",
        "Outer.param",
        "fn",
    ] {
        assert!(
            from(&all, caller)
                .iter()
                .all(|r| !r.ends_with("-> Fallback")),
            "{caller}"
        );
    }
}

#[test]
fn a_qualified_singleton_initializer_types_the_binding_by_its_own_declaration() {
    let a = "package a\nimport f.make\nobject Fallback {}\nobject Other { fun icon() = 1 }\nclass Thing { fun icon() = 4 }\nfun ref() { val Fallback = b.Other; Fallback.icon() }\nfun ctor() { val Fallback = b.Thing(); Fallback.icon() }\nfun near() { val Fallback = a.Other; Fallback.icon() }\nclass Prop {\n    val Fallback = b.Other\n    fun p() = Fallback.icon()\n}\nclass Outer {\n    object Inner { fun icon() = 5 }\n}\nobject Inner { fun icon() = 6 }\nfun nested() { val Fallback = Outer.Inner; Fallback.icon() }\nfun missing() { val Fallback = d.Other; Fallback.icon() }\nfun java(Fallback: lib.Other) = Fallback.icon()\nfun fac() { val Fallback = make(); Fallback.icon() }\nclass Outer2 {\n    object Inner {\n        object Deep { fun icon() = 8 }\n    }\n    fun e() { val Fallback = Inner.Deep; Fallback.icon() }\n}\nclass Prop2 {\n    object Inner {\n        object Deep { fun icon() = 10 }\n    }\n    val Fallback = Inner.Deep\n    fun p() = Fallback.icon()\n}\n";
    let factory = "package f\nfun make(): c.Other = c.Other\n";
    let c = "package c\nobject Other { fun icon() = 7 }\n";
    let java = "package lib;\npublic class Other { public int icon() { return 9; } }\n";
    let b = "package b\nobject Other { fun icon() = 2 }\nclass Thing { fun icon() = 3 }\n";
    let (all, names) = records(&[
        ("a/A.kt", a),
        ("b/B.kt", b),
        ("c/C.kt", c),
        ("f/F.kt", factory),
        ("lib/Other.java", java),
    ]);
    let icons = |caller: &str| {
        let mut ids = all
            .iter()
            .filter(|r| r.kind == "CALLS" && names.get(&r.from_id).is_some_and(|n| n == caller))
            .filter(|r| r.to_id.ends_with(".icon"))
            .map(|r| r.to_id.as_str())
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        ids
    };
    // `b.Other` and `b.Thing()` name package b's declarations, never the
    // same-named ones beside the caller; `a.Other` names its own.
    for (caller, to) in [
        ("ref", ":Kotlin:b/B.kt:method:Other.icon"),
        ("ctor", ":Kotlin:b/B.kt:method:Thing.icon"),
        ("near", ":Kotlin:a/A.kt:method:Other.icon"),
        ("Prop.p", ":Kotlin:b/B.kt:method:Other.icon"),
        ("nested", ":Kotlin:a/A.kt:method:Outer.Inner.icon"),
        ("java", ":Java:lib/Other.java:method:Other.icon"),
        ("fac", ":Kotlin:c/C.kt:method:Other.icon"),
        ("Outer2.e", ":Kotlin:a/A.kt:method:Outer2.Inner.Deep.icon"),
        ("Prop2.p", ":Kotlin:a/A.kt:method:Prop2.Inner.Deep.icon"),
    ] {
        assert_eq!(icons(caller), [to], "{caller}");
    }
    // A path no declaration matches is of unknown type: no edge.
    assert_eq!(icons("missing"), Vec::<&str>::new());
}

#[test]
fn an_extension_on_a_type_parameter_is_contained_by_no_type_of_its_name() {
    let source = "package ui\nobject Fallback { fun icon() = 2 }\nclass Other { fun icon() = 3 }\nfun <Fallback : Other> Fallback.named() = icon()\nclass Box<Fallback : Other> {\n    fun Fallback.member() = icon()\n}\nfun Fallback.real() = icon()\n";
    let mut inv = Inventory {
        files: vec![File {
            id: "file:A.kt".into(),
            path: "A.kt".into(),
            language: "Kotlin".into(),
            content: source.into(),
            ..Default::default()
        }],
        full: true,
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut contains = Vec::new();
    crate::edges::resolve(&inv, &mut |r| {
        if r.kind == "CONTAINS" && r.reason == "extension member declared on the receiver type" {
            contains.push(format!("{} -> {}", r.from_id, r.to_id));
        }
    });
    // Only the extension on the object itself is contained by it.
    assert_eq!(
        contains,
        [":Kotlin:A.kt:class:Fallback -> :Kotlin:A.kt:function:real"]
    );
}

#[test]
fn a_receiver_less_call_in_an_extension_on_a_type_parameter_uses_its_bound() {
    let a = "package ui\nfun <Fallback : Third> Fallback.ext() = only()\nfun Fallback.onObject() = only()\nfun <Fallback> Fallback.free() = only()\n";
    let lib = "package ui\nobject Fallback { fun only() = 1 }\nclass Third { fun only() = 2 }\n";
    let all = relations(&[("A.kt", a), ("Lib.kt", lib)]);
    let calls = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS "))
            .collect::<Vec<_>>()
    };
    // The receiver is the type parameter: its bound's method, never the
    // object's. On the object itself, the object's; unbounded, neither.
    assert_eq!(calls("ext"), ["CALLS ext -> Third.only"]);
    assert_eq!(calls("onObject"), ["CALLS onObject -> Fallback.only"]);
    assert!(
        calls("free").iter().all(|r| !r.ends_with("Fallback.only")),
        "{:?}",
        calls("free")
    );
}

#[test]
fn a_factory_is_the_one_kotlin_sees_not_a_namesake_in_another_package() {
    let a = "package a\nobject Fallback { fun icon() = 1 }\nclass Other { fun icon() = 2 }\nfun make(): Other = Other()\nfun same() { val Fallback = make(); Fallback.icon() }\n";
    let b = "package b\nclass Thing { fun icon() = 3 }\nfun make(): Thing = Thing()\n";
    let c = "package c\nclass Third { fun icon() = 4 }\nfun make(): Third = Third()\n";
    let imported = "package z\nimport b.make\nimport c.*\nobject Fallback { fun icon() = 5 }\nfun named() { val Fallback = make(); Fallback.icon() }\n";
    let star = "package y\nimport c.*\nobject Fallback { fun icon() = 6 }\nfun starred() { val Fallback = make(); Fallback.icon() }\n";
    let none = "package x\nobject Fallback { fun icon() = 7 }\nfun unseen() { val Fallback = make(); Fallback.icon() }\n";
    let all = relations(&[
        ("a/A.kt", a),
        ("b/B.kt", b),
        ("c/C.kt", c),
        ("z/Z.kt", imported),
        ("y/Y.kt", star),
        ("x/X.kt", none),
    ]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // Its own package's, an explicit import over a star import, a star
    // import's; with no visible factory the binding is of unknown type.
    assert_eq!(icons("same"), ["CALLS same -> Other.icon"]);
    assert_eq!(icons("named"), ["CALLS named -> Thing.icon"]);
    assert_eq!(icons("starred"), ["CALLS starred -> Third.icon"]);
    assert_eq!(icons("unseen"), Vec::<&str>::new());
}

#[test]
fn every_binding_kind_resolves_alike_in_either_layout() {
    let multi = "package ui
object Fallback { fun icon() = 1 }
class Other { fun icon() = 2 }
class Third { fun icon() = 3 }
fun top(): Other = Other()
fun param(Fallback: Other) = Fallback.icon()
fun local(): Int {
    val Fallback = Other()
    return Fallback.icon()
}
fun destructured(pair: Any): Int {
    val (Fallback: Third, b) = pair
    return Fallback.icon()
}
fun untyped(pair: Any): Int {
    val (Fallback, b) = pair
    return Fallback.icon()
}
fun lambda(xs: List<Other>) {
    xs.forEach { Fallback: Other ->
        Fallback.icon()
    }
}
fun caught() {
    try {
    } catch (Fallback: Third) {
        Fallback.icon()
    }
}
fun loop(xs: List<Other>) {
    for (Fallback: Other in xs) {
        Fallback.icon()
    }
}
fun subject() {
    when (val Fallback = Third()) {
        else -> Fallback.icon()
    }
}
class P(val Fallback: Other) {
    fun p() = Fallback.icon()
}
class Q {
    val Fallback: Third = Third()
    fun q() = Fallback.icon()
}
class Inner<Fallback : Other> {
    inner class In {
        fun s(Fallback: Fallback) = Fallback.icon()
    }
}
class Outer<Fallback : Other> {
    class Nested {
        fun n(Fallback: Fallback) = Fallback.icon()
    }
}
fun <Fallback : Third> generic(Fallback: Fallback) = Fallback.icon()
fun localFactory(): Int {
    fun top(): Third {
        return Third()
    }
    val Fallback = top()
    return Fallback.icon()
}
fun nestedFactory(flag: Boolean): Int {
    if (flag) {
        fun top(): Third {
            return Third()
        }
        val Fallback = top()
        return Fallback.icon()
    }
    return 0
}
fun untypedFactory(): Int {
    fun top() = Third()
    val Fallback = top()
    return Fallback.icon()
}
fun laterFactory(): Int {
    val Fallback = top()
    fun top(): Third {
        return Third()
    }
    return Fallback.icon()
}
fun topFactory(): Int {
    val Fallback = top()
    return Fallback.icon()
}
fun control() = Fallback.icon()
";
    let one = crate::syntax::kotlin_members::one_line(multi);
    // The edges a binding decides: calls of `icon` and uses of the object
    // as a type. The file parse can lose other symbols on a line it cannot
    // read, which is not this resolution's to change.
    let decided = |all: Vec<String>| {
        all.into_iter()
            .filter(|r| r.contains(".icon") || r.ends_with("-> Fallback"))
            .collect::<Vec<_>>()
    };
    let multi_edges = decided(relations(&[("A.kt", multi)]));
    let one_edges = decided(relations_despite_errors(&[("A.kt", &one)]));
    assert_eq!(one_edges, multi_edges, "{one}");
    for edges in [&multi_edges, &one_edges] {
        let icons = |caller: &str| {
            from(edges, caller)
                .into_iter()
                .filter(|r| r.starts_with("CALLS "))
                .collect::<Vec<_>>()
        };
        for (caller, ty) in [
            ("param", "Other"),
            ("local", "Other"),
            ("destructured", "Third"),
            ("lambda", "Other"),
            ("caught", "Third"),
            ("loop", "Other"),
            ("subject", "Third"),
            ("P.p", "Other"),
            ("Q.q", "Third"),
            ("Inner.In.s", "Other"),
            ("generic", "Third"),
            // A local function of an enclosing block declared before the
            // call decides, at any depth; declared after it, the top-level
            // one does.
            ("localFactory", "Third"),
            ("nestedFactory", "Third"),
            ("laterFactory", "Other"),
            ("topFactory", "Other"),
            // A nested class does not see the outer class's parameter: the
            // object, as is the unshadowed control.
            ("Outer.Nested.n", "Fallback"),
            ("control", "Fallback"),
        ] {
            assert_eq!(
                icons(caller),
                [format!("CALLS {caller} -> {ty}.icon")],
                "{caller}"
            );
        }
        // Shadowed with no known type: no edge, never the object.
        for caller in ["untyped", "untypedFactory"] {
            assert_eq!(icons(caller), Vec::<&str>::new(), "{caller}");
        }
        // A type parameter is no use of the object.
        for caller in ["Inner.In.s", "generic"] {
            assert_eq!(
                from(edges, caller).len(),
                1,
                "{caller}: {:?}",
                from(edges, caller)
            );
        }
    }
}

#[test]
fn a_local_function_return_type_is_read_where_the_function_is_declared() {
    let source = "package ui
object Fallback { fun icon() = 1 }
class Other { fun icon() = 2 }
class Third { fun icon() = 3 }
fun outer(): Int {
    fun make(): Fallback = Fallback
    fun <Fallback : Other> nested(): Int {
        val Fallback = make()
        return Fallback.icon()
    }
    return 0
}
fun <T : Third> bounded(): Int {
    fun make(): T = error(\"x\")
    val Fallback = make()
    return Fallback.icon()
}
";
    let all = relations(&[("A.kt", source)]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // `make` returns the object where it is declared; the caller's type
    // parameter of the same name does not rebind it.
    assert_eq!(icons("nested"), ["CALLS nested -> Fallback.icon"]);
    // A type parameter visible at the local function gives its bound.
    assert_eq!(icons("bounded"), ["CALLS bounded -> Third.icon"]);
}

#[test]
fn a_captured_binding_keeps_the_type_written_where_it_is_declared() {
    let source = "package ui
object Fallback { fun icon() = 1 }
class Other { fun icon() = 2 }
class Third { fun icon() = 3 }
fun outer(Fallback: Fallback) {
    fun <Fallback : Other> nested() = Fallback.icon()
}
fun <T : Third> local() {
    val Fallback: T = error(\"x\")
    fun <T : Other> inner() = Fallback.icon()
}
fun lambdas(xs: List<Fallback>) {
    xs.forEach { Fallback: Fallback ->
        fun <Fallback : Other> nestedInLambda() = Fallback.icon()
    }
}
fun outerClass(Fallback: Other) {
    class P(val Fallback: Third) {
        fun p() = Fallback.icon()
    }
    class R {
        fun r() = Fallback.icon()
    }
}
fun aliasing(X: Other) {
    val Fallback = X
    class P2(val X: Third) {
        fun p2() = Fallback.icon()
    }
}
fun make(): Third = Third()
fun factoryOutside() {
    val Fallback = make()
    class P3 {
        fun make(): Other = Other()
        fun p3() = Fallback.icon()
    }
}
";
    let all = relations(&[("A.kt", source)]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // The captured parameter is of the object's type where it is declared;
    // the nested function's type parameter of that name does not rebind it.
    assert_eq!(icons("nested"), ["CALLS nested -> Fallback.icon"]);
    assert_eq!(
        icons("nestedInLambda"),
        ["CALLS nestedInLambda -> Fallback.icon"]
    );
    // In a local class, the class's own property outranks the enclosing
    // function's parameter; without one, the captured parameter decides.
    assert_eq!(icons("P.p"), ["CALLS P.p -> Third.icon"]);
    assert_eq!(icons("R.r"), ["CALLS R.r -> Other.icon"]);
    // A captured binding's initializer is read where it is declared: the
    // class's property of the same name and its member factory are not in
    // scope there (the factory's result is then unknown, never the member).
    assert_eq!(icons("P2.p2"), ["CALLS P2.p2 -> Other.icon"]);
    assert_eq!(icons("P3.p3"), Vec::<&str>::new());
    // A captured local typed by the outer type parameter keeps its bound.
    assert_eq!(icons("inner"), ["CALLS inner -> Third.icon"]);
}

#[test]
fn a_java_factory_types_a_kotlin_binding() {
    let kotlin = "package ui
object Fallback { fun icon() = 1 }
class P {
    val Fallback = Factory.create()
    fun p() = Fallback.icon()
}
fun local(): Int {
    val Fallback = Factory.create()
    return Fallback.icon()
}
fun generic(): Int {
    val Fallback = Factory.any()
    return Fallback.icon()
}
";
    let java = "package ui;
public class Factory {
    public static Other create() { return new Other(); }
    public static <T> T any() { return null; }
}
";
    let other = "package ui;
public class Other {
    public int icon() { return 2; }
}
";
    let all = relations(&[
        ("ui/A.kt", kotlin),
        ("ui/Factory.java", java),
        ("ui/Other.java", other),
    ]);
    let icons = |caller: &str| {
        from(&all, caller)
            .into_iter()
            .filter(|r| r.starts_with("CALLS ") && r.contains(".icon"))
            .collect::<Vec<_>>()
    };
    // A Java static factory's declared return type types the binding, as a
    // Kotlin one does; a generic one leaves it unknown.
    assert_eq!(icons("P.p"), ["CALLS P.p -> Other.icon"]);
    assert_eq!(icons("local"), ["CALLS local -> Other.icon"]);
    assert_eq!(icons("generic"), Vec::<&str>::new());
}
