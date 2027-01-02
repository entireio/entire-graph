//! Exercise the resolver through the normal inventory, including non-code files.
//! The fast profile emits same-file calls but skips ambiguous names and most
//! cross-file methods. Preserve the original resolution and confidence as well
//! as the target whenever the reach check cannot decide.

use crate::model::{Diagnostic, Relation};

type Files<'a> = &'a [(&'a str, &'a str)];
type Call<'a> = (&'a str, &'a str, f64);

fn graph(files: Files<'_>, full: bool) -> (Vec<Relation>, Vec<Diagnostic>) {
    let input: Vec<_> = files.iter().map(|&(p, s)| (p, s.as_bytes())).collect();
    let mut inv = crate::inventory::fixture_bytes(&input);
    inv.full = full;
    crate::populate_with_options(&mut inv, 1, false);
    let mut rows = Vec::new();
    super::resolve(&inv, &mut |r| {
        if r.kind == "CALLS" {
            rows.push(r);
        }
    });
    (rows, inv.failures)
}

fn calls<'a>(rows: &'a [Relation], from: &str) -> Vec<Call<'a>> {
    let mut found: Vec<_> = rows
        .iter()
        .filter(|r| r.from_id.rsplit(':').next() == Some(from))
        .map(|r| {
            (
                r.to_id.rsplit(':').next().unwrap(),
                r.resolution.as_str(),
                r.confidence,
            )
        })
        .collect();
    found.sort_by_key(|c| c.0);
    found
}

fn check(files: Files<'_>, full: bool, from: &str, expected: &[Call<'_>]) {
    let (rows, errors) = graph(files, full);
    assert!(errors.is_empty(), "{errors:?} {files:?}");
    assert_eq!(calls(&rows, from), expected, "{from} full={full} {files:?}");
}

fn local(files: Files<'_>, from: &str, to: &str) {
    for full in [false, true] {
        check(files, full, from, &[(to, "exact", 0.92)]);
    }
}

#[test]
fn csharp_rejects_unrelated_methods_in_the_same_or_another_file() {
    let caller = "class Caller { void own() {} void go() { fetch(); own(); } }";
    let service = "class Service { public void fetch() {} }";
    for full in [false, true] {
        let kept = [("Caller.own", "exact", 0.92)];
        check(
            &[("C.cs", &format!("{service}\n{caller}"))],
            full,
            "Caller.go",
            &kept,
        );
        check(
            &[("C.cs", caller), ("S.cs", service)],
            full,
            "Caller.go",
            &kept,
        );
    }
}

#[test]
fn csharp_unreachable_nearest_namesake_does_not_hide_a_member() {
    for (src, target) in [
        ("class Caller {\n void fetch() {}\n\n\n class Nearby { public void fetch() {} }\n void go() { fetch(); }\n}", "Caller.fetch"),
        ("class Base { protected void fetch() {} }\n\nclass Nearby { public void fetch() {} }\nclass Caller : Base { void go() { fetch(); } }", "Base.fetch"),
    ] {
        let files = [("C.cs", src)];
        // Only the current type or its base can supply this method.
        // The fast profile does not perform receiver inference.
        check(&files, false, "Caller.go", &[]);
        // Local receiver inference has higher confidence than an
        // inherited member selected among same-file namesakes.
        let (resolution, confidence) = if target == "Base.fetch" { ("name_only",0.62) } else { ("type_inferred",0.83) };
        check(&files, true, "Caller.go", &[(target, resolution, confidence)]);
    }
}

#[test]
fn csharp_keeps_outer_and_inherited_members() {
    let files = [(
        "C.cs",
        "class Base { protected static void fetch() {} }
class Caller : Base {
    static void own() {}
    class Inner { void go() { own(); fetch(); } }
}",
    )];
    for full in [false, true] {
        check(
            &files,
            full,
            "Caller.Inner.go",
            &[("Base.fetch", "exact", 0.92), ("Caller.own", "exact", 0.92)],
        );
    }
    local(
        &[(
            "C.cs",
            "interface Base { void fetch() {} } interface Caller : Base { void go() { fetch(); } }",
        )],
        "Caller.go",
        "Base.fetch",
    );
    local(&[("C.cs", "partial class Caller { void go() { fetch(); } }\npartial class Caller { void fetch() {} }")], "Caller.go", "Caller.fetch");
}

#[test]
fn csharp_parse_recovery_anywhere_in_the_file_keeps_the_edge() {
    let src = "class Caller { void go() { fetch(); } }
class Service { public void fetch() {} }
class Bad { int x = ; }";
    for full in [false, true] {
        let (rows, errors) = graph(&[("C.cs", src)], full);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, "E_PARSE_ERROR");
        assert_eq!(
            calls(&rows, "Caller.go"),
            [("Service.fetch", "exact", 0.92)]
        );
    }
}

#[test]
fn csharp_no_class_or_ambiguous_base_keeps_the_edge() {
    for full in [false, true] {
        check(
            &[("C.cs", "fetch();\nclass Service { public void fetch() {} }")],
            full,
            "C.cs",
            &[("Service.fetch", "exact", 0.8)],
        );
    }
    local(&[
        ("C.cs", "using A; using B;\nclass Caller : Base { void go() { fetch(); } }\nclass Service { public void fetch() {} }"),
        ("A.cs", "namespace A { class Base {} }"),
        ("B.cs", "namespace B { class Base {} }"),
    ], "Caller.go", "Service.fetch");
    local(&[
        ("C.cs", "class Caller : Alias { void go() { fetch(); } }\nclass Service { protected void fetch() {} }"),
        ("Alias.cs", "global using Alias = Service;"),
    ], "Caller.go", "Service.fetch");
}

#[test]
fn csharp_line_comments_do_not_swallow_the_base() {
    for header in ["Caller : // comment\n Base", "Caller // comment\n : Base"] {
        let src = format!(
            "class {header} {{ void go() {{ fetch(); other(); }} }}
class Base {{ protected void fetch() {{}} }}
class Service {{ public void other() {{}} }}"
        );
        for full in [false, true] {
            check(
                &[("C.cs", &src)],
                full,
                "Caller.go",
                &[
                    ("Base.fetch", "exact", 0.92),
                    ("Service.other", "exact", 0.92),
                ],
            );
        }
    }
}

#[test]
fn csharp_markup_can_supply_the_only_base_of_a_partial_type_or_ancestor() {
    for markup in [
        (
            "View.razor",
            "@namespace N\n@inherits Service\n<button>Go</button>",
        ),
        // The XAML filename need not be the type name.
        (
            "Other.xaml",
            r#"<local:Service x:Class="N.View" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" xmlns:local="clr-namespace:N"/>"#,
        ),
    ] {
        local(&[
            ("View.cs", "namespace N { partial class View { void go() { fetch(); } }\nclass Service { protected void fetch() {} } }"),
            markup,
        ], "View.go", "Service.fetch");
        local(&[
            ("View.cs", "namespace N { partial class View {} }"),
            ("Caller.cs", "namespace N { class Caller : View { void go() { fetch(); } }\nclass Service { protected void fetch() {} } }"),
            markup,
        ], "Caller.go", "Service.fetch");
    }
}

#[test]
fn csharp_local_and_global_static_imports_keep_the_original_binding() {
    let caller = "class Caller { void go() { fetch(); } }";
    let util = "namespace N { public static class Util { public static void fetch() {} } }";
    let generic = "namespace N { public static class Util<T> { public static void fetch() {} } }";
    for (using, target, resolution, confidence) in [
        ("using static N.Util;", util, "import_resolved", 0.86),
        ("using static N.Util<int>;", generic, "name_only", 0.68),
    ] {
        let src = format!("{using}\n{caller}");
        local(
            &[("C.cs", &format!("{src}\n{target}"))],
            "Caller.go",
            "Util.fetch",
        );
        check(
            &[("C.cs", &src), ("U.cs", target)],
            true,
            "Caller.go",
            &[("Util.fetch", resolution, confidence)],
        );
        let global = format!("global {using}");
        local(
            &[
                ("C.cs", &format!("{caller}\n{target}")),
                ("Global.cs", &global),
            ],
            "Caller.go",
            "Util.fetch",
        );
        check(
            &[("C.cs", caller), ("U.cs", target), ("Global.cs", &global)],
            true,
            "Caller.go",
            &[("Util.fetch", "name_only", 0.68)],
        );
    }
}

#[test]
fn csharp_msbuild_static_imports_keep_the_original_binding() {
    let using =
        r#"<Project><ItemGroup><Using Include="N.Util" Static="true" /></ItemGroup></Project>"#;
    let caller = "class Caller { void go() { fetch(); } }";
    let util = "namespace N { public static class Util { public static void fetch() {} } }";
    for path in ["A.csproj", "Directory.Build.props"] {
        local(
            &[("C.cs", &format!("{caller}\n{util}")), (path, using)],
            "Caller.go",
            "Util.fetch",
        );
        check(
            &[("C.cs", caller), ("U.cs", util), (path, using)],
            true,
            "Caller.go",
            &[("Util.fetch", "name_only", 0.68)],
        );
    }
}

#[test]
fn csharp_only_plain_calls_are_judged_even_when_the_name_is_shared() {
    for body in ["d->Open();", "d->Open(); Open();", "Open(); d->Open();"] {
        let src = format!("struct Device {{ public void Open() {{}} }}\nunsafe class Caller {{ void go(Device* d) {{ {body} }} }}");
        local(&[("C.cs", &src)], "Caller.go", "Device.Open");
    }
    for member in [
        "[Open()] void go() {}",
        "void go() { _ = new Open(); }",
        "void go() { Open<int>(); }",
    ] {
        let src =
            format!("class Device {{ public void Open() {{}} }}\nclass Caller {{ {member} }}");
        local(&[("C.cs", &src)], "Caller.go", "Device.Open");
    }
}

#[test]
fn java_generated_base_and_delegation_keep_the_name_match() {
    let service = "class Service { public void fetch() {} }";
    local(
        &[("C.java", &format!("void go() {{ fetch(); }}\n{service}"))],
        "go",
        "Service.fetch",
    );
    for caller in [
        "class Caller extends Hilt_C { void go() { fetch(); } }",
        "class Caller extends Missing { void go() { fetch(); } }",
        "class Caller { @lombok.experimental.Delegate Service s; void go() { fetch(); } }",
    ] {
        local(
            &[("C.java", &format!("{caller}\n{service}"))],
            "Caller.go",
            "Service.fetch",
        );
    }
    local(
        &[
            (
                "C.java",
                &format!("class Caller extends Middle {{ void go() {{ fetch(); }} }}\n{service}"),
            ),
            ("Middle.java", "class Middle extends Base {}"),
            (
                "Base.java",
                "import lombok.experimental.Delegate;\nclass Base { @Delegate Service s; }",
            ),
        ],
        "Caller.go",
        "Service.fetch",
    );
}

#[test]
fn java_qualified_and_inherited_calls_keep_their_targets() {
    local(
        &[(
            "C.java",
            r#"class Caller { void go() { M.<String>of("x"); } }
class M { static <T> T of(T t) { return t; } }"#,
        )],
        "Caller.go",
        "M.of",
    );
    local(&[("C.java", "interface I { default void fetch() {} } class Caller implements I { void go() { fetch(); } }")], "Caller.go", "I.fetch");
    check(
        &[
            (
                "C.java",
                "import static util.Util.*;\nclass Caller { void go() { fetch(); } }",
            ),
            (
                "util/Util.java",
                "package util; public class Util { public static void fetch() {} }",
            ),
        ],
        true,
        "Caller.go",
        &[("Util.fetch", "import_resolved", 0.86)],
    );
    check(
        &[
            (
                "C.java",
                "class Caller extends Base { void go() { fetch(); } }",
            ),
            (
                "Base.kt",
                "open class Base {\n companion object {\n @JvmStatic fun fetch() {}\n }\n}",
            ),
        ],
        true,
        "Caller.go",
        &[("Base.Companion.fetch", "name_only", 0.68)],
    );
    check(&[
        ("C.java", "import p.Base;\nclass Caller {\n void go() {\n new q.Base() {\n public void run() { fetch(); }\n };\n }\n}"),
        ("p/Base.java", "package p; public class Base {}"),
        ("q/Base.java", "package q; public class Base { public void fetch() {} }"),
    ], true, "Caller.run", &[("Base.fetch", "name_only", 0.68)]);
}

#[test]
fn other_languages_preserve_nested_and_out_of_line_calls() {
    local(&[("S.kt", "class Service {\n fun fetch() {}\n}\nfun Service.ext() {\n fun inner() { fetch() }\n inner()\n}")], "inner", "Service.fetch");
    local(&[("X.groovy", "\u{2003}class Caller {\n void go() { fetch() }\n}\nclass Service {\n void fetch() {}\n}")], "Caller.go", "Service.fetch");
    let (rows, errors) = graph(&[("X.cpp", "class MYLIB_API Widget { int run(); int go(); };\nint Widget::run() { return 1; }\nint Widget::go() { return run(); }")], true);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(errors[0].code, "E_PARSE_ERROR");
    assert_eq!(calls(&rows, "go"), [("run", "exact", 0.92)]);
}
