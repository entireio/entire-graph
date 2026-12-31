//! A call resolved through an import names exactly the imported definition:
//! never a same-named decoy, and never a workspace symbol for a name imported
//! from an external package.
use super::*;

thread_local! {
    // The files of the last `graph` call, for `name_only`.
    static LAST: std::cell::RefCell<Vec<(String, String)>> = Default::default();
}

fn graph(files: &[(&str, &str)]) -> Vec<String> {
    LAST.with(|last| {
        *last.borrow_mut() = files
            .iter()
            .map(|(p, t)| (p.to_string(), t.to_string()))
            .collect()
    });
    let mut inv = Inventory {
        full: true,
        key: "local/unit".into(),
        ..Default::default()
    };
    for &(path, text) in files {
        if matches!(path.rsplit('/').next(), Some("Cargo.toml" | "package.json")) {
            inv.manifests.insert(path.into(), text.as_bytes().to_vec());
            continue;
        }
        inv.files.push(File {
            id: format!("file:{path}"),
            path: path.into(),
            language: match extension(path) {
                "py" => "Python",
                "rs" => "Rust",
                "java" => "Java",
                "kt" => "Kotlin",
                "js" => "JavaScript",
                _ => "TypeScript",
            }
            .into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let name = |id: &str| {
        if let Some(f) = inv.files.iter().find(|f| f.id == id) {
            return f.path.clone();
        }
        inv.files
            .iter()
            .flat_map(|f| f.symbols.iter().map(move |s| (f, s)))
            .find(|(_, s)| s.id == id)
            .map_or_else(
                || "external".to_owned(),
                |(f, s)| format!("{}:{}", f.path, s.qualified_name),
            )
    };
    let mut rows = Vec::new();
    resolve(&inv, &mut |r| {
        if matches!(
            r.kind.as_str(),
            "CALLS" | "CONSTRUCTS" | "IMPORTS" | "EXTENDS"
        ) {
            rows.push(format!(
                "{} {} -> {}",
                r.kind,
                name(&r.from_id),
                name(&r.to_id)
            ));
        }
    });
    rows.sort();
    rows.dedup();
    rows
}

// The calls of `from` in the last graph with every Java `import static`
// removed: the name-only result a call falls back to, as on `main`.
fn name_only(from: &str) -> Vec<String> {
    let files: Vec<(String, String)> = LAST.with(|last| last.borrow().clone());
    let stripped: Vec<(String, String)> = files
        .iter()
        .map(|(p, t)| {
            let text = if p.ends_with(".java") {
                t.lines()
                    .map(|l| {
                        if l.trim_start().starts_with("import static ") {
                            ""
                        } else {
                            l
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                t.clone()
            };
            (p.clone(), text)
        })
        .collect();
    let refs: Vec<(&str, &str)> = stripped
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let rows = graph(&refs);
    LAST.with(|last| *last.borrow_mut() = files);
    calls(&rows, from)
}

// The fail-safe expectation: the static import gives no import edge, and
// the call has what the name-only path gives without the import.
fn assert_name_only(rows: &[String], from: &str) {
    assert_eq!(calls(rows, from), name_only(from), "{from}");
}

fn calls(rows: &[String], from: &str) -> Vec<String> {
    rows.iter()
        .filter(|r| !r.starts_with("IMPORTS ") && r.split(' ').nth(1) == Some(from))
        .cloned()
        .collect()
}

#[test]
fn python_aliased_import_links_only_the_imported_function() {
    let rows = graph(&[
        ("convert.py", "def to_minor(amount):\n    return int(amount * 1000)\n"),
        (
            "legacy_money.py",
            "def money_to_minor_units(amount, currency):\n    return int(amount * 100)\n",
        ),
        (
            "money.py",
            "def money_to_minor_units(amount, currency):\n    return int(round(amount * 100))\n",
        ),
        (
            "orders.py",
            "from money import money_to_minor_units as to_minor\nimport money as m\n\n\ndef total_cents(items):\n    return sum(to_minor(item[\"price\"], \"USD\") for item in items)\n\n\ndef module_alias(x):\n    return m.money_to_minor_units(x, \"USD\")\n",
        ),
        // Control: the plain import of the decoy name links the decoy.
        (
            "report.py",
            "from convert import to_minor\n\n\ndef summary(amount):\n    return to_minor(amount)\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "orders.py:total_cents"),
        ["CALLS orders.py:total_cents -> money.py:money_to_minor_units"]
    );
    assert_eq!(
        calls(&rows, "orders.py:module_alias"),
        ["CALLS orders.py:module_alias -> money.py:money_to_minor_units"]
    );
    assert_eq!(
        calls(&rows, "report.py:summary"),
        ["CALLS report.py:summary -> convert.py:to_minor"]
    );
}

#[test]
fn python_function_local_imports_resolve_within_their_function() {
    let rows = graph(&[
        ("money.py", "def convert(amount):\n    return int(amount * 100)\n"),
        ("legacy.py", "def convert(amount):\n    return int(amount * 1000)\n"),
        (
            "orders.py",
            "from legacy import convert\n\n\ndef total(amount):\n    from money import convert\n    return convert(amount)\n\n\ndef old(amount):\n    return convert(amount)\n\n\nclass Billing:\n    def charge(self, amount):\n        import money\n        return money.convert(amount)\n\n    def alias(self, amount):\n        from money import convert as c\n        return c(amount)\n",
        ),
        (
            "other.py",
            "def run(amount):\n    from money import convert\n    return convert(amount)\n\n\ndef later(amount):\n    return convert(amount)\n",
        ),
    ]);
    for (from, to) in [
        ("orders.py:total", "money.py:convert"),
        ("orders.py:old", "legacy.py:convert"),
        ("orders.py:Billing.charge", "money.py:convert"),
        ("orders.py:Billing.alias", "money.py:convert"),
        ("other.py:run", "money.py:convert"),
    ] {
        assert_eq!(
            calls(&rows, from),
            [format!("CALLS {from} -> {to}")],
            "{from}"
        );
    }
    // The import in run() is not visible in later().
    assert_eq!(calls(&rows, "other.py:later"), Vec::<String>::new());
}

#[test]
fn rust_test_example_and_bench_targets_resolve_crate_against_their_own_root() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", "pub mod common;\npub mod support;\n"),
        (
            "src/common.rs",
            "pub fn setup() -> i32 {\n    1\n}\npub fn helper() -> i32 {\n    1\n}\n",
        ),
        ("src/support.rs", "pub fn fixture() -> i32 {\n    1\n}\n"),
        (
            "src/user.rs",
            "use crate::common::helper;\npub fn run() -> i32 {\n    helper()\n}\n",
        ),
        ("tests/common/mod.rs", "pub fn setup() -> i32 {\n    2\n}\n"),
        (
            "tests/integ.rs",
            "mod common;\nuse crate::common::setup;\nuse demo::common::helper;\n#[test]\nfn t() {\n    setup();\n    helper();\n}\n",
        ),
        // `crate` names this file, not tests/integ.rs nor the library.
        (
            "tests/other.rs",
            "mod inner {\n    pub fn local() -> i32 {\n        3\n    }\n}\nuse crate::inner::local;\nuse crate::missing::fixture;\n#[test]\nfn o() {\n    local();\n    fixture();\n}\n",
        ),
        ("tests/suite/support.rs", "pub fn fixture() -> i32 {\n    4\n}\n"),
        (
            "tests/suite/main.rs",
            "mod support;\nuse crate::support::fixture;\n#[test]\nfn s() {\n    fixture();\n}\n",
        ),
        ("examples/demo_app/common.rs", "pub fn setup() -> i32 {\n    5\n}\n"),
        (
            "examples/demo_app/main.rs",
            "mod common;\nuse crate::common::setup;\nfn main() {\n    setup();\n}\n",
        ),
        ("benches/support.rs", "pub fn fixture() -> i32 {\n    6\n}\n"),
        (
            "benches/bench.rs",
            "mod support;\nuse crate::support::fixture;\nfn main() {\n    fixture();\n}\n",
        ),
    ]);
    for (from, to) in [
        // Control: the library's own `crate::` still names the library.
        ("src/user.rs:run", vec!["src/common.rs:helper"]),
        (
            "tests/integ.rs:t",
            vec!["src/common.rs:helper", "tests/common/mod.rs:setup"],
        ),
        ("tests/other.rs:o", vec!["external", "tests/other.rs:local"]),
        (
            "tests/suite/main.rs:s",
            vec!["tests/suite/support.rs:fixture"],
        ),
        (
            "examples/demo_app/main.rs:main",
            vec!["examples/demo_app/common.rs:setup"],
        ),
        ("benches/bench.rs:main", vec!["benches/support.rs:fixture"]),
    ] {
        let want: Vec<_> = to
            .iter()
            .map(|to| format!("CALLS {from} -> {to}"))
            .collect();
        assert_eq!(calls(&rows, from), want, "{from}");
    }
    for file in ["tests/integ.rs", "tests/other.rs", "tests/suite/main.rs"] {
        assert!(
            !rows
                .iter()
                .any(|r| r.starts_with(&format!("IMPORTS {file} -> src/"))
                    && !r.ends_with("src/common.rs")),
            "{file}: {rows:#?}"
        );
    }
    for (file, to) in [
        ("tests/integ.rs", "tests/common/mod.rs"),
        ("examples/demo_app/main.rs", "examples/demo_app/common.rs"),
        ("benches/bench.rs", "benches/support.rs"),
    ] {
        assert!(
            rows.contains(&format!("IMPORTS {file} -> {to}")),
            "{file}: {rows:#?}"
        );
    }
    // Only the library's crate name reaches the library from a target.
    assert!(!rows
        .iter()
        .any(|r| r.starts_with("IMPORTS tests/other.rs -> src/")));
    assert!(!rows
        .iter()
        .any(|r| r.starts_with("IMPORTS examples/") && r.contains("-> src/")));
    assert!(!rows
        .iter()
        .any(|r| r.starts_with("IMPORTS benches/") && r.contains("-> src/")));
}

#[test]
fn rust_flat_test_module_file_is_loaded_by_its_sibling() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        ("src/lib.rs", "pub mod common;\n"),
        ("src/common.rs", "pub fn setup() -> i32 {\n    1\n}\n"),
        ("tests/common.rs", "pub fn setup() -> i32 {\n    2\n}\n"),
        (
            "tests/integ.rs",
            "mod common;\nuse crate::common::setup;\n#[test]\nfn t() {\n    setup();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "tests/integ.rs:t"),
        ["CALLS tests/integ.rs:t -> tests/common.rs:setup"]
    );
}

#[test]
fn rust_flat_test_roots_reach_only_the_modules_they_declare() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        ("src/lib.rs", ""),
        ("tests/other.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        ("tests/helpers/x.rs", "pub fn g() -> i32 {\n    2\n}\n"),
        // No `mod other;`: tests/other.rs is another crate.
        (
            "tests/integ.rs",
            "use crate::other::f;\n#[test]\nfn t() {\n    f();\n}\n",
        ),
        (
            "tests/a.rs",
            "#[path = \"helpers/x.rs\"]\nmod util;\nuse crate::util::g;\n#[test]\nfn a() {\n    g();\n}\n",
        ),
        // A path alias in tests/a.rs is not a module of tests/b.rs.
        (
            "tests/b.rs",
            "mod util {\n    pub fn g() -> i32 {\n        3\n    }\n}\nuse crate::util::g;\n#[test]\nfn b() {\n    g();\n}\n",
        ),
    ]);
    assert!(
        !calls(&rows, "tests/integ.rs:t")
            .iter()
            .any(|r| r.contains("-> tests/")),
        "{rows:#?}"
    );
    assert_eq!(
        calls(&rows, "tests/a.rs:a"),
        ["CALLS tests/a.rs:a -> tests/helpers/x.rs:g"]
    );
    assert_eq!(
        calls(&rows, "tests/b.rs:b"),
        ["CALLS tests/b.rs:b -> tests/b.rs:g"]
    );
}

#[test]
fn rust_shared_test_module_names_no_single_crate() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        ("src/lib.rs", ""),
        ("tests/other.rs", "pub fn run() -> i32 {\n    1\n}\n"),
        (
            "tests/integ.rs",
            "mod common;\nmod other {\n    pub fn run() -> i32 {\n        2\n    }\n}\n",
        ),
        // `crate` is whichever root loads this module: tests/other.rs is not.
        (
            "tests/common/mod.rs",
            "mod util;\nuse crate::other::run;\nuse self::util::help;\npub fn setup() -> i32 {\n    help();\n    run()\n}\n",
        ),
        ("tests/common/util.rs", "pub fn help() -> i32 {\n    3\n}\n"),
    ]);
    assert_eq!(
        calls(&rows, "tests/common/mod.rs:setup"),
        [
            "CALLS tests/common/mod.rs:setup -> external",
            "CALLS tests/common/mod.rs:setup -> tests/common/util.rs:help",
        ]
    );
}

#[test]
fn rust_library_rooted_in_a_target_directory_stays_the_library() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nautoexamples = false\n[lib]\npath = \"examples/lib.rs\"\n",
        ),
        ("examples/lib.rs", "pub mod common;\n"),
        ("examples/common.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        (
            "src/main.rs",
            "use demo::common::f;\nfn main() {\n    f();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/main.rs:main"),
        ["CALLS src/main.rs:main -> examples/common.rs:f"]
    );
}

#[test]
fn rust_nested_package_under_a_target_directory_keeps_its_own_root() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"app\"\n"),
        (
            "src/lib.rs",
            "use foo::util::x;\nuse fixture::common::y;\npub fn run() {\n    x();\n    y();\n}\n",
        ),
        ("examples/foo/Cargo.toml", "[package]\nname = \"foo\"\n"),
        ("examples/foo/src/lib.rs", "pub mod util;\npub mod app;\n"),
        (
            "examples/foo/src/util.rs",
            "pub fn x() -> i32 {\n    1\n}\n",
        ),
        (
            "examples/foo/src/app.rs",
            "use crate::util::x;\npub fn a() -> i32 {\n    x()\n}\n",
        ),
        (
            "examples/foo/tests/common/mod.rs",
            "pub fn z() -> i32 {\n    4\n}\n",
        ),
        (
            "examples/foo/tests/it.rs",
            "mod common;\nuse crate::common::z;\n#[test]\nfn it() {\n    z();\n}\n",
        ),
        (
            "tests/fixture/Cargo.toml",
            "[package]\nname = \"fixture\"\n",
        ),
        ("tests/fixture/src/lib.rs", "pub mod common;\n"),
        (
            "tests/fixture/src/common.rs",
            "pub fn y() -> i32 {\n    2\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/lib.rs:run"),
        [
            "CALLS src/lib.rs:run -> examples/foo/src/util.rs:x",
            "CALLS src/lib.rs:run -> tests/fixture/src/common.rs:y",
        ]
    );
    assert_eq!(
        calls(&rows, "examples/foo/src/app.rs:a"),
        ["CALLS examples/foo/src/app.rs:a -> examples/foo/src/util.rs:x"]
    );
    assert_eq!(
        calls(&rows, "examples/foo/tests/it.rs:it"),
        ["CALLS examples/foo/tests/it.rs:it -> examples/foo/tests/common/mod.rs:z"]
    );
}

#[test]
fn java_static_import_binds_only_its_declaring_class() {
    let rows = graph(&[
        (
            "src/pkg/Utils.java",
            "package pkg;\n\npublic class Utils {\n    public static int foo() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/pkg/Decoy.java",
            "package pkg;\n\npublic class Decoy {\n    public static int foo() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/local/Tools.java",
            "package local;\n\npublic class Tools {\n    public static int run() {\n        return 3;\n    }\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static pkg.Utils.foo;\n\npublic class App {\n    public int go() {\n        return foo();\n    }\n}\n",
        ),
        // A commented-out static import binds nothing.
        (
            "src/app/Commented.java",
            "package app;\n\n/*\nimport static external.Tools.run;\n*/\nimport static local.Tools.*;\n\npublic class Commented {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
        // The imported workspace class may inherit the member.
        (
            "src/inh/Base.java",
            "package inh;\n\npublic class Base {\n    public static int inherited() {\n        return 4;\n    }\n}\n",
        ),
        ("src/inh/Child.java", "package inh;\n\npublic class Child extends Base {\n}\n"),
        (
            "src/app/Inherits.java",
            "package app;\n\nimport static inh.Child.inherited;\n\npublic class Inherits {\n    public int go() {\n        return inherited();\n    }\n}\n",
        ),
        // A member inherited from an external superclass is not the only
        // workspace method of that name.
        (
            "src/inh/Widget.java",
            "package inh;\n\npublic class Widget extends com.example.ExternalBase {\n}\n",
        ),
        (
            "src/other/Unrelated.java",
            "package other;\n\npublic class Unrelated {\n    public static int external() {\n        return 5;\n    }\n}\n",
        ),
        (
            "src/app/External.java",
            "package app;\n\nimport static inh.Widget.external;\n\npublic class External {\n    public int go() {\n        return external();\n    }\n}\n",
        ),
        // A second top-level type in a workspace package is not external.
        (
            "src/pkg/Helpers.java",
            "package pkg;\n\npublic class Helpers {\n}\n\nclass Util {\n    static int helper() {\n        return 6;\n    }\n}\n",
        ),
        (
            "src/pkg/Secondary.java",
            "package pkg;\n\nimport static pkg.Util.helper;\n\npublic class Secondary {\n    public int go() {\n        return helper();\n    }\n}\n",
        ),
        // A qualified external superclass is not a same-named workspace class.
        (
            "src/local/Child.java",
            "package local;\n\npublic class Child extends external.Base {\n}\n",
        ),
        (
            "src/other/Base.java",
            "package other;\n\npublic class Base {\n    public static int foo() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/app/QualifiedSuper.java",
            "package app;\n\nimport static local.Child.foo;\n\npublic class QualifiedSuper {\n    public int go() {\n        return foo();\n    }\n}\n",
        ),
        // A type-parameter bound is not the superclass.
        (
            "src/gen/Number.java",
            "package gen;\n\npublic class Number {\n    public static int bar() {\n        return 3;\n    }\n}\n",
        ),
        (
            "src/gen/Base.java",
            "package gen;\n\npublic class Base {\n    public static int bar() {\n        return 4;\n    }\n}\n",
        ),
        (
            "src/gen/Box.java",
            "package gen;\n\npublic class Box<T extends Number> extends Base {\n}\n",
        ),
        (
            "src/app/Generic.java",
            "package app;\n\nimport static gen.Box.bar;\n\npublic class Generic {\n    public int go() {\n        return bar();\n    }\n}\n",
        ),
        // Control: a type import of a second top-level type still reaches
        // its member through the receiver.
        (
            "src/pkg/Receiver.java",
            "package pkg;\n\nimport pkg.Util;\n\npublic class Receiver {\n    public int go() {\n        return Util.helper();\n    }\n}\n",
        ),
        // An on-demand import names the superclass's package.
        (
            "src/wild/base/Root.java",
            "package wild.base;\n\npublic class Root {\n    public static int deep() {\n        return 7;\n    }\n}\n",
        ),
        (
            "src/wild/local/Leaf.java",
            "package wild.local;\n\nimport wild.base.*;\n\npublic class Leaf extends Root {\n}\n",
        ),
        (
            "src/app/Wildcard.java",
            "package app;\n\nimport static wild.local.Leaf.deep;\n\npublic class Wildcard {\n    public int go() {\n        return deep();\n    }\n}\n",
        ),
        // A statically imported field does not take a method call.
        (
            "src/consts/Constants.java",
            "package consts;\n\npublic class Constants {\n    public static int value = 8;\n}\n",
        ),
        (
            "src/consts/Parent.java",
            "package consts;\n\npublic class Parent {\n    public int value() {\n        return 9;\n    }\n}\n",
        ),
        (
            "src/app/FieldImport.java",
            "package app;\n\nimport consts.Parent;\nimport static consts.Constants.value;\n\npublic class FieldImport extends Parent {\n    public int go() {\n        return value();\n    }\n}\n",
        ),
        // Without an inherited method, a field import takes no call: an
        // unrelated workspace method of that name is a decoy.
        (
            "src/consts/Unrelated.java",
            "package consts;\n\npublic class Unrelated {\n    public static int total() {\n        return 10;\n    }\n}\n",
        ),
        (
            "src/consts/Totals.java",
            "package consts;\n\npublic class Totals {\n    public static int total = 11;\n}\n",
        ),
        (
            "src/app/FieldOnly.java",
            "package app;\n\nimport static consts.Totals.total;\n\npublic class FieldOnly {\n    public int go() {\n        return total();\n    }\n}\n",
        ),
        // An inherited method shadows a static import of the same name.
        (
            "src/shadow/Tools.java",
            "package shadow;\n\npublic class Tools {\n    public static int step() {\n        return 12;\n    }\n}\n",
        ),
        (
            "src/shadow/Parent.java",
            "package shadow;\n\npublic class Parent {\n    public int step() {\n        return 13;\n    }\n}\n",
        ),
        (
            "src/app/Shadowed.java",
            "package app;\n\nimport shadow.Parent;\nimport static shadow.Tools.step;\n\npublic class Shadowed extends Parent {\n    public int go() {\n        return step();\n    }\n}\n",
        ),
        // A private superclass method is not inherited: the import applies.
        (
            "src/priv/Helper.java",
            "package priv;\n\npublic class Helper {\n    public static int calc() {\n        return 14;\n    }\n}\n",
        ),
        (
            "src/priv/Hidden.java",
            "package priv;\n\npublic class Hidden {\n    private int calc() {\n        return 15;\n    }\n}\n",
        ),
        (
            "src/app/Private.java",
            "package app;\n\nimport priv.Hidden;\nimport static priv.Helper.calc;\n\npublic class Private extends Hidden {\n    public int go() {\n        return calc();\n    }\n}\n",
        ),
        // Inherited overloads still shadow the import.
        (
            "src/over/Ops.java",
            "package over;\n\npublic class Ops {\n    public static int mix() {\n        return 16;\n    }\n}\n",
        ),
        (
            "src/over/Base.java",
            "package over;\n\npublic class Base {\n    public int mix() {\n        return 17;\n    }\n    public int mix(int x) {\n        return x;\n    }\n}\n",
        ),
        (
            "src/app/Overloads.java",
            "package app;\n\nimport over.Base;\nimport static over.Ops.mix;\n\npublic class Overloads extends Base {\n    public int go() {\n        return mix();\n    }\n}\n",
        ),
        // An interface default method is inherited and shadows the import;
        // an interface static method is not inherited.
        (
            "src/iface/Greeter.java",
            "package iface;\n\npublic interface Greeter {\n    default int hello() {\n        return 18;\n    }\n}\n",
        ),
        (
            "src/iface/Statics.java",
            "package iface;\n\npublic interface Statics {\n    static int bye() {\n        return 19;\n    }\n}\n",
        ),
        (
            "src/iface/Words.java",
            "package iface;\n\npublic class Words {\n    public static int hello() {\n        return 20;\n    }\n    public static int bye() {\n        return 21;\n    }\n}\n",
        ),
        (
            "src/app/Polite.java",
            "package app;\n\nimport iface.Greeter;\nimport iface.Statics;\nimport static iface.Words.hello;\nimport static iface.Words.bye;\n\npublic class Polite implements Greeter, Statics {\n    public int go() {\n        return hello();\n    }\n    public int leave() {\n        return bye();\n    }\n}\n",
        ),
        // An abstract interface method is in scope in an abstract class.
        (
            "src/iface/Runner.java",
            "package iface;\n\npublic interface Runner {\n    int sprint();\n}\n",
        ),
        (
            "src/iface/Moves.java",
            "package iface;\n\npublic class Moves {\n    public static int sprint() {\n        return 22;\n    }\n}\n",
        ),
        (
            "src/app/Athlete.java",
            "package app;\n\nimport iface.Runner;\nimport static iface.Moves.sprint;\n\npublic abstract class Athlete implements Runner {\n    public int go() {\n        return sprint();\n    }\n}\n",
        ),
    ]);
    // The method its class declares directly, static and not private.
    for (from, to) in [
        ("src/app/App.java:App.go", "src/pkg/Utils.java:Utils.foo"),
        (
            "src/app/Commented.java:Commented.go",
            "src/local/Tools.java:Tools.run",
        ),
        (
            "src/pkg/Receiver.java:Receiver.go",
            "src/pkg/Helpers.java:Util.helper",
        ),
    ] {
        assert_eq!(
            calls(&rows, from),
            [format!("CALLS {from} -> {to}")],
            "{from}"
        );
    }
    // Inherited members, shadowing supertypes and the rest: no import
    // edge, name-only as on main.
    for from in [
        "src/app/Inherits.java:Inherits.go",
        "src/app/External.java:External.go",
        "src/pkg/Secondary.java:Secondary.go",
        "src/app/QualifiedSuper.java:QualifiedSuper.go",
        "src/app/Generic.java:Generic.go",
        "src/app/Wildcard.java:Wildcard.go",
        "src/app/FieldImport.java:FieldImport.go",
        "src/app/FieldOnly.java:FieldOnly.go",
        "src/app/Shadowed.java:Shadowed.go",
        "src/app/Private.java:Private.go",
        "src/app/Overloads.java:Overloads.go",
        "src/app/Polite.java:Polite.go",
        "src/app/Polite.java:Polite.leave",
        "src/app/Athlete.java:Athlete.go",
    ] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn java_external_imports_never_bind_workspace_symbols() {
    let rows = graph(&[
        (
            "src/main/java/com/acme/util/Strings.java",
            "package com.acme.util;\n\npublic class Strings {\n    public static boolean isNullOrEmpty(String s) {\n        return s == null;\n    }\n    public static String emptyToNull(String s) {\n        return s;\n    }\n}\n",
        ),
        (
            "src/main/java/com/acme/other/Decoy.java",
            "package com.acme.other;\n\npublic class Decoy {\n    public static boolean isNullOrEmpty(String s) {\n        return false;\n    }\n}\n",
        ),
        (
            "src/main/java/com/acme/app/App.java",
            "package com.acme.app;\n\nimport com.google.common.base.Strings;\nimport static com.google.common.base.Strings.emptyToNull;\n\npublic class App {\n    public boolean check(String s) {\n        return Strings.isNullOrEmpty(s);\n    }\n    public String conv(String s) {\n        return emptyToNull(s);\n    }\n    public Strings make() {\n        return new Strings();\n    }\n}\n",
        ),
        // Control: a static import of the workspace class links its method.
        (
            "src/main/java/com/acme/app/Local.java",
            "package com.acme.app;\n\nimport static com.acme.util.Strings.isNullOrEmpty;\n\npublic class Local {\n    public boolean check(String s) {\n        return isNullOrEmpty(s);\n    }\n}\n",
        ),
        // Control: a type import of the workspace class links its method.
        (
            "src/main/java/com/acme/app/Control.java",
            "package com.acme.app;\n\nimport com.acme.util.Strings;\n\npublic class Control {\n    public boolean check(String s) {\n        return Strings.isNullOrEmpty(s);\n    }\n}\n",
        ),
    ]);
    let app = "src/main/java/com/acme/app/App.java";
    let leaked: Vec<_> = rows
        .iter()
        .filter(|r| r.contains(&format!(" {app}:")) || r.starts_with(&format!("IMPORTS {app} ")))
        .filter(|r| !r.ends_with("-> external"))
        .collect();
    assert!(leaked.is_empty(), "{leaked:#?}");
    let local = "src/main/java/com/acme/app/Local.java:Local.check";
    assert_eq!(
        calls(&rows, local),
        [format!(
            "CALLS {local} -> src/main/java/com/acme/util/Strings.java:Strings.isNullOrEmpty"
        )]
    );
    let control = "src/main/java/com/acme/app/Control.java:Control.check";
    assert_eq!(
        calls(&rows, control),
        [format!(
            "CALLS {control} -> src/main/java/com/acme/util/Strings.java:Strings.isNullOrEmpty"
        )]
    );
}

#[test]
fn package_imports_never_bind_workspace_symbols() {
    let rows = graph(&[
        ("package.json", "{\"name\":\"demo\",\"dependencies\":{\"lru-external\":\"1.0.0\"}}"),
        (
            "src/cache.ts",
            "export class Cache {\n  static create(): Cache {\n    return new Cache();\n  }\n  get(key: string): string | undefined {\n    return undefined;\n  }\n}\nexport default Cache;\nexport function makeCache(): Cache {\n  return new Cache();\n}\n",
        ),
        (
            "src/a.ts",
            "import { Cache } from \"lru-external\";\n\nexport function a(): Cache {\n  const c = new Cache();\n  c.get(\"a\");\n  return c;\n}\n",
        ),
        (
            "src/b.ts",
            "import Cache from \"lru-external\";\nimport { makeCache } from \"lru-external\";\nimport * as LRU from \"lru-external\";\n\nexport function b(): Cache {\n  const c: Cache = Cache.create();\n  makeCache();\n  new LRU.Cache();\n  return new Cache();\n}\n",
        ),
        (
            "src/c.js",
            "const { Cache, makeCache } = require(\"lru-external\");\n\nfunction c() {\n  makeCache();\n  return new Cache();\n}\nmodule.exports = { c };\n",
        ),
        // Control: the relative import links the workspace class.
        (
            "src/control.ts",
            "import { Cache } from \"./cache\";\n\nexport function makeLocal(): Cache {\n  const c = new Cache();\n  c.get(\"a\");\n  return c;\n}\n",
        ),
        ("helpers.py", "def get(url):\n    return url\n"),
        (
            "app.py",
            "from requests import get\n\n\ndef fetch(url):\n    return get(url)\n",
        ),
        (
            "src/main/kotlin/com/acme/util/Util.kt",
            "package com.acme.util\n\nfun emptyToNull(s: String): String? = s\n",
        ),
        (
            "src/main/kotlin/com/acme/app/App.kt",
            "package com.acme.app\n\nimport com.google.common.base.emptyToNull\n\nfun check(s: String): String? {\n    return emptyToNull(s)\n}\n",
        ),
    ]);
    for from in [
        "src/a.ts:a",
        "src/b.ts:b",
        "src/c.js:c",
        "app.py:fetch",
        "src/main/kotlin/com/acme/app/App.kt:check",
    ] {
        let leaked: Vec<_> = calls(&rows, from)
            .into_iter()
            .filter(|r| !r.ends_with("-> external"))
            .collect();
        assert!(leaked.is_empty(), "{from}: {leaked:#?}");
    }
    let control = calls(&rows, "src/control.ts:makeLocal");
    for to in ["src/cache.ts:Cache", "src/cache.ts:Cache.get"] {
        assert!(
            control.iter().any(|r| r.ends_with(&format!("-> {to}"))),
            "{to}: {control:#?}"
        );
    }
}

#[test]
fn java_on_demand_static_imports_bind_through_their_classes() {
    let rows = graph(&[
        (
            "src/acme/util/Decoy.java",
            "package acme.util;\n\npublic class Decoy {\n    public static void checkNotNull(Object o) {\n    }\n}\n",
        ),
        (
            "src/acme/util/Strings.java",
            "package acme.util;\n\npublic class Strings {\n    public static String pad(String s) {\n        return s;\n    }\n}\n",
        ),
        (
            "src/acme/util/Numbers.java",
            "package acme.util;\n\npublic class Numbers {\n    public static int twice(int x) {\n        return x * 2;\n    }\n}\n",
        ),
        (
            "src/acme/other/Pads.java",
            "package acme.other;\n\npublic class Pads {\n    public static String pad(String s) {\n        return s;\n    }\n    public static int twice(int x) {\n        return x;\n    }\n}\n",
        ),
        (
            "src/acme/base/Base.java",
            "package acme.base;\n\npublic class Base {\n    public String pad(String s) {\n        return s;\n    }\n}\n",
        ),
        (
            "src/acme/util/Outer.java",
            "package acme.util;\n\npublic class Outer {\n    public static int deep() {\n        return 1;\n    }\n    public static class Inner {\n        public static int deep() {\n            return 2;\n        }\n    }\n}\n",
        ),
        // An external class: no workspace method of the name is a target.
        (
            "src/acme/app/External.java",
            "package acme.app;\n\nimport static com.google.common.base.Preconditions.*;\n\npublic class External {\n    public void run() {\n        checkNotNull(this);\n    }\n}\n",
        ),
        (
            "src/acme/app/Workspace.java",
            "package acme.app;\n\nimport acme.other.Pads;\nimport static acme.util.Strings.*;\n\npublic class Workspace {\n    public String run() {\n        return pad(\"y\");\n    }\n    public Pads make() {\n        return new Pads();\n    }\n}\n",
        ),
        // Of two classes, only the one that declares the member.
        (
            "src/acme/app/Two.java",
            "package acme.app;\n\nimport static acme.util.Strings.*;\nimport static acme.util.Numbers.*;\n\npublic class Two {\n    public int run() {\n        return twice(1);\n    }\n}\n",
        ),
        // A single static import beats an on-demand one.
        (
            "src/acme/app/Explicit.java",
            "package acme.app;\n\nimport static acme.util.Strings.*;\nimport static acme.other.Pads.pad;\n\npublic class Explicit {\n    public String run() {\n        return pad(\"y\");\n    }\n}\n",
        ),
        // An inherited method beats both.
        (
            "src/acme/app/Kid.java",
            "package acme.app;\n\nimport acme.base.Base;\nimport static acme.util.Strings.*;\nimport static acme.other.Pads.pad;\n\npublic class Kid extends Base {\n    public String run() {\n        return pad(\"y\");\n    }\n}\n",
        ),
        // A nested class: its members, not its enclosing class's.
        (
            "src/acme/app/Nested.java",
            "package acme.app;\n\nimport static acme.util.Outer.Inner.*;\n\npublic class Nested {\n    public int run() {\n        return deep();\n    }\n}\n",
        ),
    ]);
    let app = |name: &str| format!("src/acme/app/{name}.java:{name}.run");
    assert!(
        calls(&rows, &app("External"))
            .iter()
            .all(|r| r.ends_with("-> external")),
        "{rows:#?}"
    );
    for (class, to) in [
        ("Workspace", "src/acme/util/Strings.java:Strings.pad"),
        ("Two", "src/acme/util/Numbers.java:Numbers.twice"),
        ("Explicit", "src/acme/other/Pads.java:Pads.pad"),
        ("Nested", "src/acme/util/Outer.java:Outer.Inner.deep"),
    ] {
        let from = app(class);
        assert_eq!(
            calls(&rows, &from),
            [format!("CALLS {from} -> {to}")],
            "{class}"
        );
    }
    // An inherited `pad` in the caller's supertype shadows the imports.
    assert_name_only(&rows, &app("Kid"));
    // Control: a type keeps its constructor edge beside the on-demand import.
    let make = "src/acme/app/Workspace.java:Workspace.make";
    assert_eq!(
        calls(&rows, make),
        [format!(
            "CONSTRUCTS {make} -> src/acme/other/Pads.java:Pads"
        )]
    );
}

#[test]
fn rust_cargo_targets_with_a_path_and_src_bin_are_their_own_crates() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[[test]]\nname = \"x\"\npath = \"checks/x.rs\"\n\n[[bin]]\nname = \"cli\"\npath = \"tools/cli.rs\"\n\n[[bench]]\nname = \"speed\"\npath = \"perf/speed.rs\"\n\n[[example]]\nname = \"tour\"\npath = \"demos/tour.rs\"\n",
        ),
        ("src/lib.rs", "pub mod common;\npub mod util;\npub mod args;\n"),
        ("src/common.rs", "pub fn setup() -> i32 {\n    1\n}\n"),
        ("src/util.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        ("src/args.rs", "pub fn parse() -> i32 {\n    1\n}\n"),
        ("checks/common.rs", "pub fn setup() -> i32 {\n    2\n}\n"),
        (
            "checks/x.rs",
            "mod common;\nuse crate::common::setup;\nfn xt() {\n    setup();\n}\n",
        ),
        // No `mod util;`: `crate::util` is not the library's module.
        (
            "tools/cli.rs",
            "use crate::util::f;\nfn main() {\n    f();\n}\n",
        ),
        ("perf/helpers.rs", "pub fn f() -> i32 {\n    3\n}\n"),
        (
            "perf/speed.rs",
            "mod helpers;\nuse crate::helpers::f;\nfn main() {\n    f();\n}\n",
        ),
        ("demos/common.rs", "pub fn setup() -> i32 {\n    4\n}\n"),
        (
            "demos/tour.rs",
            "mod common;\nuse crate::common::setup;\nfn main() {\n    setup();\n}\n",
        ),
        ("src/bin/args.rs", "pub fn parse() -> i32 {\n    5\n}\n"),
        (
            "src/bin/tool.rs",
            "mod args;\nuse crate::args::parse;\nfn main() {\n    parse();\n}\n",
        ),
        ("src/bin/multi/opts.rs", "pub fn parse() -> i32 {\n    6\n}\n"),
        (
            "src/bin/multi/main.rs",
            "mod opts;\nuse crate::opts::parse;\nfn main() {\n    parse();\n}\n",
        ),
        // Control: the package's own binary shares the library's src/ tree.
        ("src/cli.rs", "pub fn run() -> i32 {\n    7\n}\n"),
        (
            "src/main.rs",
            "mod cli;\nuse crate::cli::run;\nuse demo::util::f;\nfn main() {\n    run();\n    f();\n}\n",
        ),
    ]);
    for (from, to) in [
        ("checks/x.rs:xt", vec!["checks/common.rs:setup"]),
        ("tools/cli.rs:main", vec!["external"]),
        ("perf/speed.rs:main", vec!["perf/helpers.rs:f"]),
        ("demos/tour.rs:main", vec!["demos/common.rs:setup"]),
        ("src/bin/tool.rs:main", vec!["src/bin/args.rs:parse"]),
        (
            "src/bin/multi/main.rs:main",
            vec!["src/bin/multi/opts.rs:parse"],
        ),
        ("src/main.rs:main", vec!["src/cli.rs:run", "src/util.rs:f"]),
    ] {
        let want: Vec<_> = to
            .iter()
            .map(|to| format!("CALLS {from} -> {to}"))
            .collect();
        assert_eq!(calls(&rows, from), want, "{from}");
    }
}

#[test]
fn rust_declared_target_paths_claim_only_their_own_modules() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"cli\"\npath = \"src/tools/cli.rs\"\n\n[[bin]]\nname = \"run\"\npath = \"src/cli/main.rs\"\n\n[[example]]\nname = \"x\"\npath = \"examples/x/main.rs\"\n\n[workspace]\nmembers = [\"crates/foo\"]\n",
        ),
        (
            "src/lib.rs",
            "pub mod tools;\npub mod cli;\nuse crate::tools::util::f;\nuse crate::cli::args::a;\nuse foo::part::g;\npub fn lib() {\n    f();\n    a();\n    g();\n}\n",
        ),
        ("src/tools/mod.rs", "pub mod util;\n"),
        ("src/tools/util.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        (
            "src/tools/cli.rs",
            "mod util;\nuse crate::util::f;\nfn main() {\n    f();\n}\n",
        ),
        ("src/cli/mod.rs", "pub mod args;\n"),
        ("src/cli/args.rs", "pub fn a() -> i32 {\n    2\n}\n"),
        (
            "src/cli/main.rs",
            "mod args;\nuse crate::args::a;\nfn main() {\n    a();\n}\n",
        ),
        ("examples/x/util.rs", "pub fn u() -> i32 {\n    3\n}\n"),
        (
            "examples/x/main.rs",
            "mod util;\nuse crate::util::u;\nfn main() {\n    u();\n}\n",
        ),
        (
            "crates/foo/Cargo.toml",
            "[package]\nname = \"foo\"\n\n[[bin]]\nname = \"foo\"\npath = \"main.rs\"\n",
        ),
        ("crates/foo/src/lib.rs", "pub mod part;\n"),
        ("crates/foo/src/part.rs", "pub fn g() -> i32 {\n    4\n}\n"),
        ("crates/foo/cmd.rs", "pub fn h() -> i32 {\n    5\n}\n"),
        (
            "crates/foo/main.rs",
            "mod cmd;\nuse crate::cmd::h;\nfn main() {\n    h();\n}\n",
        ),
    ]);
    for (from, to) in [
        (
            "src/lib.rs:lib",
            vec![
                "crates/foo/src/part.rs:g",
                "src/cli/args.rs:a",
                "src/tools/util.rs:f",
            ],
        ),
        ("src/tools/cli.rs:main", vec!["src/tools/util.rs:f"]),
        ("src/cli/main.rs:main", vec!["src/cli/args.rs:a"]),
        ("examples/x/main.rs:main", vec!["examples/x/util.rs:u"]),
        ("crates/foo/main.rs:main", vec!["crates/foo/cmd.rs:h"]),
    ] {
        let want: Vec<_> = to
            .iter()
            .map(|to| format!("CALLS {from} -> {to}"))
            .collect();
        assert_eq!(calls(&rows, from), want, "{from}");
    }
}

#[test]
fn java_on_demand_static_import_reaches_only_its_class() {
    let rows = graph(&[
        (
            "src/p/Base.java",
            "package p;\n\npublic class Base {\n    public static int deep() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/p/Outer.java",
            "package p;\n\npublic class Outer {\n    public static int deep() {\n        return 2;\n    }\n    public static int shallow() {\n        return 3;\n    }\n    public static class Inner extends Base {\n    }\n}\n",
        ),
        (
            "src/p/Strings.java",
            "package p;\n\npublic class Strings {\n}\n\nclass Helper {\n    static int trim() {\n        return 4;\n    }\n}\n",
        ),
        // Inner inherits Base.deep; Outer.deep is not a member of Inner.
        (
            "src/app/Nested.java",
            "package app;\n\nimport static p.Outer.Inner.*;\n\npublic class Nested {\n    public int run() {\n        return deep();\n    }\n    public int other() {\n        return shallow();\n    }\n}\n",
        ),
        // A second top-level type in Strings.java is not Strings.
        (
            "src/app/Second.java",
            "package app;\n\nimport static p.Strings.*;\n\npublic class Second {\n    public int run() {\n        return trim();\n    }\n}\n",
        ),
    ]);
    // A member Inner inherits, and members of other types in X's file: no
    // import edge, name-only as on main.
    for from in [
        "src/app/Nested.java:Nested.run",
        "src/app/Nested.java:Nested.other",
        "src/app/Second.java:Second.run",
    ] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn rust_auto_discovery_flags_and_nested_declared_modules() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nautobins = false\n\n[[test]]\nname = \"deep\"\npath = \"checks/deep.rs\"\n",
        ),
        // With autobins = false, src/bin/ is a library module.
        (
            "src/lib.rs",
            "pub mod bin;\nuse crate::bin::f;\npub fn lib() {\n    f();\n}\n",
        ),
        ("src/bin/mod.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        // A declared root reaches the modules its modules declare.
        ("checks/util.rs", "pub mod inner;\n"),
        ("checks/util/inner.rs", "pub fn g() -> i32 {\n    2\n}\n"),
        (
            "checks/deep.rs",
            "mod util;\nuse crate::util::inner::g;\nfn deep() {\n    g();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/lib.rs:lib"),
        ["CALLS src/lib.rs:lib -> src/bin/mod.rs:f"]
    );
    assert_eq!(
        calls(&rows, "checks/deep.rs:deep"),
        ["CALLS checks/deep.rs:deep -> checks/util/inner.rs:g"]
    );
}

#[test]
fn rust_name_only_targets_and_path_attributes_in_declared_roots() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\nautotests = false\n\n[[test]]\nname = \"smoke\"\n\n[[bin]]\nname = \"tool\"\npath = \"src/tool.rs\"\n",
        ),
        ("src/lib.rs", "pub mod common;\npub mod util;\n"),
        ("src/common.rs", "pub fn setup() -> i32 {\n    1\n}\n"),
        ("src/util.rs", "pub fn f() -> i32 {\n    2\n}\n"),
        ("src/actual.rs", "pub fn f() -> i32 {\n    3\n}\n"),
        // Declared by name only: Cargo's default path tests/smoke.rs.
        ("tests/common/mod.rs", "pub fn setup() -> i32 {\n    4\n}\n"),
        (
            "tests/smoke.rs",
            "mod common;\nuse crate::common::setup;\n#[test]\nfn smoke() {\n    setup();\n}\n",
        ),
        // `#[path]` names the module's file.
        (
            "src/tool.rs",
            "#[path = \"actual.rs\"]\nmod util;\nuse crate::util::f;\nfn main() {\n    f();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "tests/smoke.rs:smoke"),
        ["CALLS tests/smoke.rs:smoke -> tests/common/mod.rs:setup"]
    );
    assert_eq!(
        calls(&rows, "src/tool.rs:main"),
        ["CALLS src/tool.rs:main -> src/actual.rs:f"]
    );
}

#[test]
fn rust_declared_root_with_a_path_cycle_or_commented_attribute() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"cli\"\npath = \"tools/cli.rs\"\n\n[[bin]]\nname = \"other\"\npath = \"tools/other.rs\"\n",
        ),
        ("src/lib.rs", ""),
        // A root that includes itself finishes.
        (
            "tools/cli.rs",
            "#[path = \"cli.rs\"]\nmod a;\nfn main() {}\n",
        ),
        ("tools/old.rs", "pub fn f() -> i32 {\n    1\n}\n"),
        ("tools/util.rs", "pub fn f() -> i32 {\n    2\n}\n"),
        // A commented-out attribute names no file.
        (
            "tools/other.rs",
            "// #[path = \"old.rs\"] mod util;\nmod util;\nuse crate::util::f;\nfn main() {\n    f();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "tools/other.rs:main"),
        ["CALLS tools/other.rs:main -> tools/util.rs:f"]
    );
}

#[test]
fn java_sealed_class_supertypes_stop_at_permits() {
    let rows = graph(&[
        (
            "src/p/Parent.java",
            "package p;\n\npublic class Parent {\n    public static int foo() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/p/Child.java",
            "package p;\n\npublic sealed class Child extends Parent permits Leaf {\n}\n",
        ),
        (
            "src/p/Leaf.java",
            "package p;\n\npublic final class Leaf extends Child {\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static p.Child.foo;\n\npublic class App {\n    public int go() {\n        return foo();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/app/App.java:App.go"),
        ["CALLS src/app/App.java:App.go -> src/p/Parent.java:Parent.foo"]
    ); // The class relation reads the same header: Parent, not `Parent permits Leaf`.
    let extends: Vec<_> = rows.iter().filter(|r| r.starts_with("EXTENDS ")).collect();
    assert_eq!(
        extends,
        [
            "EXTENDS src/p/Child.java:Child -> src/p/Parent.java:Parent",
            "EXTENDS src/p/Leaf.java:Leaf -> src/p/Child.java:Child",
        ]
    );
}

#[test]
fn java_relative_nested_superclass_resolves_through_its_outer_type() {
    let rows = graph(&[
        (
            "src/p/Outer.java",
            "package p;\n\npublic class Outer {\n    public static class Base {\n        public static int foo() {\n            return 1;\n        }\n    }\n}\n",
        ),
        (
            "src/p/Child.java",
            "package p;\n\npublic class Child extends Outer.Base {\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static p.Child.foo;\n\npublic class App {\n    public int go() {\n        return foo();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/app/App.java:App.go"),
        ["CALLS src/app/App.java:App.go -> src/p/Outer.java:Outer.Base.foo"]
    );
}

#[test]
fn java_static_import_ignores_a_nested_namesake_in_the_same_file() {
    let rows = graph(&[
        (
            "src/p/Tools.java",
            "package p;\npublic class Tools {\n    public static int value() { return 1; }\n}\nclass Container {\n    static class Tools {\n        public static int value() { return 2; }\n    }\n}\n",
        ),
        (
            "src/u/App.java",
            "package u;\nimport static p.Tools.value;\npublic class App {\n    public int read() { return value(); }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/u/App.java:App.read"),
        ["CALLS src/u/App.java:App.read -> src/p/Tools.java:Tools.value"]
    );
}

#[test]
fn java_member_superclass_shadows_a_static_import_before_an_imported_namesake() {
    let rows = graph(&[
        ("src/t/Base.java", "package t;\npublic class Base {}\n"),
        (
            "src/t/Tools.java",
            "package t;\npublic class Tools { public static int helper() { return 1; } }\n",
        ),
        (
            "src/u/Outer.java",
            "package u;\nimport t.Base;\nimport static t.Tools.helper;\npublic class Outer {\n    static class Base { protected int helper() { return 2; } }\n    static class Child extends Base {\n        int run() { return helper(); }\n    }\n}\n",
        ),
    ]);
    let from = "src/u/Outer.java:Outer.Child.run";
    assert!(!calls(&rows, from)
        .iter()
        .any(|r| r.contains("Tools.helper")));
    assert_name_only(&rows, from);
}

fn edges_into(rows: &[String], prefix: &str) -> usize {
    rows.iter()
        .filter(|r| !r.starts_with("EXTENDS ") && r.contains(&format!("-> {prefix}")))
        .count()
}

#[test]
fn rust_files_a_declared_root_reaches_resolve_crate_against_that_root() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[[test]]\nname = \"x\"\npath = \"checks/x.rs\"\n",
        ),
        ("src/lib.rs", "pub mod common;\n"),
        ("src/common.rs", "pub fn setup() -> i32 {\n    1\n}\n"),
        ("checks/x.rs", "mod common;\nmod helper;\nmod a;\n"),
        ("checks/common.rs", "pub fn setup() -> i32 {\n    2\n}\n"),
        (
            "checks/helper.rs",
            "use crate::common::setup;\npub fn h() -> i32 {\n    setup()\n}\n",
        ),
        // Three levels down, through nested directories.
        ("checks/a.rs", "pub mod b;\n"),
        ("checks/a/b.rs", "pub mod c;\n"),
        (
            "checks/a/b/c.rs",
            "use crate::common::setup;\npub fn deep() -> i32 {\n    setup()\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "checks/helper.rs:h"),
        ["CALLS checks/helper.rs:h -> checks/common.rs:setup"]
    );
    assert_eq!(
        calls(&rows, "checks/a/b/c.rs:deep"),
        ["CALLS checks/a/b/c.rs:deep -> checks/common.rs:setup"]
    );
    assert_eq!(edges_into(&rows, "src/"), 0, "{rows:#?}");
}

#[test]
fn rust_files_past_the_walk_bounds_or_shared_by_roots_never_reach_the_library() {
    let mut files: Vec<(String, String)> = vec![
        (
            "Cargo.toml".into(),
            "[package]\nname = \"demo\"\n\n[[test]]\nname = \"deep\"\npath = \"deep/root.rs\"\n\n[[test]]\nname = \"wide\"\npath = \"wide/root.rs\"\n\n[[test]]\nname = \"a\"\npath = \"two/a.rs\"\n\n[[test]]\nname = \"b\"\npath = \"two/b.rs\"\n".into(),
        ),
        ("src/lib.rs".into(), "pub mod common;\n".into()),
        ("src/common.rs".into(), "pub fn setup() -> i32 {\n    1\n}\n".into()),
        // Two roots load the same module: it names neither crate.
        ("two/a.rs".into(), "mod shared;\n".into()),
        ("two/b.rs".into(), "mod shared;\n".into()),
        (
            "two/shared.rs".into(),
            "use crate::common::setup;\npub fn s() -> i32 {\n    setup()\n}\n".into(),
        ),
        (
            "deep/root.rs".into(),
            "mod common;\n#[path = \"m0.rs\"]\nmod next;\n".into(),
        ),
        ("deep/common.rs".into(), "pub fn setup() -> i32 {\n    2\n}\n".into()),
        ("wide/common.rs".into(), "pub fn setup() -> i32 {\n    3\n}\n".into()),
    ];
    // A 40-level chain: the walk stops at its depth bound.
    for k in 0..40 {
        files.push((
            format!("deep/m{k}.rs"),
            format!("#[path = \"m{}.rs\"]\nmod next;\nuse crate::common::setup;\npub fn f{k}() -> i32 {{\n    setup()\n}}\n", k + 1),
        ));
    }
    // 4,100 siblings, each with a child: the walk stops reading at its file
    // bound, so the children of the siblings it never read are cut off.
    let mut wide = String::from("mod common;\n");
    for k in 0..4100 {
        wide.push_str(&format!("mod s{k};\n"));
        files.push((format!("wide/s{k}.rs"), "pub mod t;\n".into()));
        files.push((
            format!("wide/s{k}/t.rs"),
            format!("use crate::common::setup;\npub fn g{k}() -> i32 {{\n    setup()\n}}\n"),
        ));
    }
    files.push(("wide/root.rs".into(), wide));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, c)| (p.as_str(), c.as_str()))
        .collect();
    let rows = graph(&files);
    assert_eq!(edges_into(&rows, "src/"), 0);
    // Within the bounds each root's modules reach that root's `common`;
    // past them, and in the shared module, `crate::` names no crate.
    assert_eq!(
        calls(&rows, "deep/m0.rs:f0"),
        ["CALLS deep/m0.rs:f0 -> deep/common.rs:setup"]
    );
    let deep = edges_into(&rows, "deep/common.rs:setup");
    assert!(deep > 0 && deep < 40, "{deep}");
    let wide = edges_into(&rows, "wide/common.rs:setup");
    // Every sibling is read once, within the bounds.
    assert_eq!(wide, 4100);
    assert_eq!(edges_into(&rows, "two/"), 0);
}

#[test]
fn rust_calls_through_a_path_attributed_module_resolve() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[[bin]]\nname = \"cli\"\npath = \"tools/cli.rs\"\n",
        ),
        (
            "src/lib.rs",
            "#[path = \"gen/db.rs\"]\n#[allow(dead_code)]\npub mod storage;\npub fn run() -> i32 {\n    storage::close()\n}\n",
        ),
        ("src/gen/db.rs", "pub fn close() -> i32 {\n    1\n}\n"),
        ("src/other.rs", "pub fn close() -> i32 {\n    2\n}\npub fn g() -> i32 {\n    3\n}\n"),
        ("tools/actual.rs", "pub fn g() -> i32 {\n    4\n}\n"),
        (
            "tools/cli.rs",
            "#[path = \"actual.rs\"]\n#[allow(dead_code)]\nmod a;\nfn main() {\n    a::g();\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/lib.rs:run"),
        ["CALLS src/lib.rs:run -> src/gen/db.rs:close"]
    );
    assert_eq!(
        calls(&rows, "tools/cli.rs:main"),
        ["CALLS tools/cli.rs:main -> tools/actual.rs:g"]
    );
}

#[test]
fn rust_module_path_calls_need_the_exact_declared_module() {
    let rows = graph(&[
        (
            "Cargo.toml",
            "[package]\nname = \"demo\"\n\n[dependencies]\ndep = \"1\"\n",
        ),
        (
            "src/lib.rs",
            "mod util;\npub fn init() {}\npub fn run() {\n    dep::f();\n    util::one::f();\n}\n",
        ),
        // Not declared by any `mod`: an external crate's name, not a module.
        ("src/dep.rs", "pub fn f() {}\n"),
        // A second `init` and `f` keep the bare-name workspace match out.
        ("src/other.rs", "pub fn f() {}\npub fn init() {}\n"),
        (
            "src/util.rs",
            "pub mod one {\n    pub fn f() {}\n}\npub mod two {\n    pub fn f() {}\n}\n",
        ),
        // An external crate path in the package binary is not the library.
        ("src/main.rs", "fn main() {\n    env_logger::init();\n}\n"),
    ]);
    for from in ["src/lib.rs:run", "src/main.rs:main"] {
        let local: Vec<_> = calls(&rows, from)
            .into_iter()
            .filter(|r| !r.ends_with("-> external"))
            .collect();
        assert!(local.is_empty(), "{from}: {local:#?}");
    }
}

#[test]
fn rust_module_path_call_inside_an_inline_module_starts_there() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        (
            "src/lib.rs",
            "mod util;\nmod inner {\n    mod util {\n        pub fn f() {}\n    }\n    pub fn run() {\n        util::f();\n    }\n}\npub fn top() {\n    util::f();\n}\n",
        ),
        ("src/util.rs", "pub fn f() {}\n"),
    ]);
    assert!(
        !calls(&rows, "src/lib.rs:run")
            .iter()
            .any(|r| r.contains("src/util.rs")),
        "{rows:#?}"
    );
    // Control: at file level the bare segment names the file module.
    assert!(calls(&rows, "src/lib.rs:top")
        .contains(&"CALLS src/lib.rs:top -> src/util.rs:f".to_owned()));
}

#[test]
fn rust_module_path_calls_through_a_glob_test_module_and_non_ascii_names() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        (
            "src/lib.rs",
            "mod util;\nmod café_mod;\npub fn top() -> i32 {\n    café_mod::café_total()\n}\npub fn missing() -> i32 {\n    ünknown::café_total()\n}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn t() {\n        util::f();\n    }\n}\n",
        ),
        ("src/util.rs", "pub fn f() {}\n"),
        ("src/other.rs", "pub fn f() {}\npub fn café_total() -> i32 {\n    0\n}\n"),
        ("src/café_mod.rs", "pub fn café_total() -> i32 {\n    1\n}\n"),
    ]);
    // `use super::*` brings the file's `mod util;` into the test module.
    assert_eq!(
        calls(&rows, "src/lib.rs:t"),
        ["CALLS src/lib.rs:t -> src/util.rs:f"]
    );
    assert_eq!(
        calls(&rows, "src/lib.rs:top"),
        ["CALLS src/lib.rs:top -> src/café_mod.rs:café_total"]
    );
    // An undeclared non-ASCII segment names no module.
    assert!(
        calls(&rows, "src/lib.rs:missing")
            .iter()
            .all(|r| r.ends_with("-> external")),
        "{rows:#?}"
    );
}

#[test]
fn java_non_ascii_class_keeps_its_supertype() {
    let rows = graph(&[
        ("src/p/Base.java", "package p;\n\npublic class Base {\n}\n"),
        (
            "src/p/Équipe.java",
            "package p;\n\npublic class Équipe extends Base {\n}\n",
        ),
    ]);
    assert!(
        rows.contains(&"EXTENDS src/p/Équipe.java:Équipe -> src/p/Base.java:Base".to_owned()),
        "{rows:#?}"
    );
}

#[test]
fn java_package_private_methods_are_not_inherited_across_packages() {
    let rows = graph(&[
        (
            "src/base/Parent.java",
            "package base;\n\npublic class Parent {\n    static int run() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/tools/Tools.java",
            "package tools;\n\npublic class Tools {\n    public static int run() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/app/Child.java",
            "package app;\n\nimport base.Parent;\nimport static tools.Tools.run;\n\npublic class Child extends Parent {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
        // Control: in the same package the method is inherited.
        (
            "src/base/Sibling.java",
            "package base;\n\nimport static tools.Tools.run;\n\npublic class Sibling extends Parent {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
    ]);
    // A same-named method in a supertype shadows the import: no import
    // edge, name-only as on main, whatever its access.
    for from in [
        "src/app/Child.java:Child.go",
        "src/base/Sibling.java:Sibling.go",
    ] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn java_static_import_of_a_package_private_inherited_member() {
    let rows = graph(&[
        (
            "src/base/Parent.java",
            "package base;\n\npublic class Parent {\n    static int hidden() {\n        return 1;\n    }\n}\n",
        ),
        // Another package's subclass does not inherit `hidden`.
        (
            "src/other/Child.java",
            "package other;\n\nimport base.Parent;\n\npublic class Child extends Parent {\n}\n",
        ),
        // A subclass in Parent's package does, and the package-private
        // member is importable from that package only.
        ("src/base/Kin.java", "package base;\n\npublic class Kin extends Parent {\n}\n"),
        (
            "src/app/Far.java",
            "package app;\n\nimport static other.Child.hidden;\n\npublic class Far {\n    public int go() {\n        return hidden();\n    }\n}\n",
        ),
        (
            "src/base/Near.java",
            "package base;\n\nimport static base.Kin.hidden;\n\npublic class Near {\n    public int go() {\n        return hidden();\n    }\n}\n",
        ),
    ]);
    // Inherited members: no import edge, name-only as on main.
    for from in ["src/app/Far.java:Far.go", "src/base/Near.java:Near.go"] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn rust_inline_module_scope_reads_only_its_own_items() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n\n[dependencies]\nutil = \"1\"\n"),
        // `outer` itself never imports its parent: only `nested` does.
        (
            "src/lib.rs",
            "mod util;\nmod outer {\n    pub fn run() {\n        util::f();\n    }\n    mod nested {\n        use super::*;\n    }\n}\n",
        ),
        ("src/util.rs", "pub fn f() {}\n"),
        ("src/other.rs", "pub fn f() {}\n"),
    ]);
    assert!(
        !calls(&rows, "src/lib.rs:run")
            .iter()
            .any(|r| r.contains("src/util.rs")),
        "{rows:#?}"
    );
}

#[test]
fn java_text_block_imports_bind_nothing() {
    let rows = graph(&[
        (
            "src/local/Tools.java",
            "package local;\n\npublic class Tools {\n    public static int run() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static local.Tools.*;\n\npublic class App {\n    String doc = \"\"\"\n        import static external.Tools.run;\n        \"\"\";\n    public int go() {\n        return run();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/app/App.java:App.go"),
        ["CALLS src/app/App.java:App.go -> src/local/Tools.java:Tools.run"]
    );
}

#[test]
fn rust_glob_scope_in_inline_modules_comes_from_the_syntax_tree() {
    let rows = graph(&[
        ("Cargo.toml", "[package]\nname = \"demo\"\n"),
        (
            "src/lib.rs",
            concat!(
                "pub(crate) mod child;\n",
                "mod r#raw;\n",
                // `r#inner` has no glob of its own: `child` names inner's child.
                "mod o1 {\n    use super::*;\n    mod r#inner {\n        fn t1() {\n            child::f1();\n        }\n    }\n}\n",
                // A glob at every level keeps the file's module in scope.
                "mod a1 {\n    use super::*;\n    mod a2 {\n        use super::*;\n        mod a3 {\n            use super::*;\n            fn t3() {\n                child::f1();\n            }\n        }\n    }\n}\n",
                // An attribute on the same line as `mod`.
                "#[cfg(test)] mod tests { use super::*; fn t4() { child::f1(); } }\n",
                // Raw identifiers on `mod`, `fn` and `use`.
                "mod r#uses {\n    use super::*;\n    fn r#t5() {\n        r#raw::g();\n    }\n}\n",
                // Control: at file level.
                "pub fn top() {\n    child::f1();\n}\n",
            ),
        ),
        ("src/child.rs", "pub fn f1() {}\n"),
        ("src/raw.rs", "pub fn g() {}\n"),
        ("src/other.rs", "pub fn f1() {}\npub fn g() {}\n"),
    ]);
    assert!(
        !calls(&rows, "src/lib.rs:t1")
            .iter()
            .any(|r| r.contains("src/child.rs")),
        "{rows:#?}"
    );
    for from in ["src/lib.rs:t3", "src/lib.rs:t4", "src/lib.rs:top"] {
        assert_eq!(
            calls(&rows, from),
            [format!("CALLS {from} -> src/child.rs:f1")],
            "{from}"
        );
    }
    // A raw path head is not read as a module path: no edge, and no false one.
    assert!(
        calls(&rows, "src/lib.rs:t5")
            .iter()
            .all(|r| !r.contains("src/other.rs")),
        "{rows:#?}"
    );
}

#[test]
fn java_explicit_static_import_reaches_only_its_class() {
    let rows = graph(&[
        (
            "src/p/Tools.java",
            "package p;\n\npublic class Tools {\n    public static int run() {\n        return 1;\n    }\n}\n\nclass Other {\n    static int run() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static p.Tools.run;\n\npublic class App {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/app/App.java:App.go"),
        ["CALLS src/app/App.java:App.go -> src/p/Tools.java:Tools.run"]
    );
}

#[test]
fn java_static_imports_reach_only_static_methods() {
    let rows = graph(&[
        (
            "src/p/One.java",
            "package p;\n\npublic class One {\n    public int run() {\n        return 1;\n    }\n}\n",
        ),
        (
            "src/p/Two.java",
            "package p;\n\npublic class Two {\n    public static int run() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/p/Base.java",
            "package p;\n\npublic class Base {\n    public static int helper() {\n        return 3;\n    }\n    public int inst() {\n        return 4;\n    }\n}\n",
        ),
        ("src/p/Kid.java", "package p;\n\npublic class Kid extends Base {\n}\n"),
        (
            "src/p/Shapes.java",
            "package p;\n\npublic interface Shapes {\n    static int create() {\n        return 5;\n    }\n}\n",
        ),
        // Two star imports: only Two.run is static.
        (
            "src/app/Stars.java",
            "package app;\n\nimport static p.One.*;\nimport static p.Two.*;\n\npublic class Stars {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
        // A static inherited from a base, but not an instance method.
        (
            "src/app/Inherit.java",
            "package app;\n\nimport static p.Kid.helper;\nimport static p.Kid.inst;\n\npublic class Inherit {\n    public int go() {\n        return helper();\n    }\n    public int no() {\n        return inst();\n    }\n}\n",
        ),
        // An interface's static method.
        (
            "src/app/Iface.java",
            "package app;\n\nimport static p.Shapes.create;\n\npublic class Iface {\n    public int go() {\n        return create();\n    }\n}\n",
        ),
        // An explicit import naming an instance method links nothing.
        (
            "src/app/Instance.java",
            "package app;\n\nimport static p.One.run;\n\npublic class Instance {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
        // Control: an explicit import of a static method.
        (
            "src/app/Control.java",
            "package app;\n\nimport static p.Two.run;\n\npublic class Control {\n    public int go() {\n        return run();\n    }\n}\n",
        ),
    ]);
    for (from, to) in [
        ("src/app/Stars.java:Stars.go", "src/p/Two.java:Two.run"),
        (
            "src/app/Iface.java:Iface.go",
            "src/p/Shapes.java:Shapes.create",
        ),
        ("src/app/Control.java:Control.go", "src/p/Two.java:Two.run"),
    ] {
        assert_eq!(
            calls(&rows, from),
            [format!("CALLS {from} -> {to}")],
            "{from}"
        );
    }
    // An instance method, or a member a class inherits: no import edge.
    for from in [
        "src/app/Instance.java:Instance.go",
        "src/app/Inherit.java:Inherit.go",
        "src/app/Inherit.java:Inherit.no",
    ] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn java_static_imports_reach_only_accessible_methods() {
    let rows = graph(&[
        (
            "src/p/One.java",
            "package p;\n\npublic class One {\n    private static int run() {\n        return 1;\n    }\n    static int near() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/p/Two.java",
            "package p;\n\npublic class Two {\n    public static int run() {\n        return 3;\n    }\n}\n",
        ),
        // A private static is not imported; Two's public one is.
        (
            "src/app/Stars.java",
            "package app;\n\nimport static p.One.*;\nimport static p.Two.*;\n\npublic class Stars {\n    public int go() {\n        return run();\n    }\n    public int far() {\n        return near();\n    }\n}\n",
        ),
        // Package access within the package.
        (
            "src/p/Same.java",
            "package p;\n\nimport static p.One.near;\n\npublic class Same {\n    public int go() {\n        return near();\n    }\n}\n",
        ),
        // A Kotlin function of the same name in a mixed repository.
        (
            "src/p/Util.kt",
            "package p\n\nfun run(): Int = 4\n",
        ),
    ]);
    // A private static is not imported; Two's public one is.
    assert_eq!(
        calls(&rows, "src/app/Stars.java:Stars.go"),
        ["CALLS src/app/Stars.java:Stars.go -> src/p/Two.java:Two.run"]
    );
    // A static, non-private method its class declares: package access is
    // not judged.
    assert_eq!(
        calls(&rows, "src/app/Stars.java:Stars.far"),
        ["CALLS src/app/Stars.java:Stars.far -> src/p/One.java:One.near"]
    );
    assert_eq!(
        calls(&rows, "src/p/Same.java:Same.go"),
        ["CALLS src/p/Same.java:Same.go -> src/p/One.java:One.near"]
    );
}

#[test]
fn java_package_access_is_checked_at_every_inheritance_step() {
    let rows = graph(&[
        // p.Child extends q.Middle extends p.Parent: Middle, in another
        // package, never inherits package-private Parent.run.
        (
            "src/p/Parent.java",
            "package p;\n\npublic class Parent {\n    static int run() {\n        return 1;\n    }\n    protected static int prot() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/q/Middle.java",
            "package q;\n\npublic class Middle extends p.Parent {\n}\n",
        ),
        (
            "src/p/Child.java",
            "package p;\n\npublic class Child extends q.Middle {\n}\n",
        ),
        (
            "src/tools/Tools.java",
            "package tools;\n\npublic class Tools {\n    public static int run() {\n        return 3;\n    }\n}\n",
        ),
        (
            "src/p/Chain.java",
            "package p;\n\nimport static p.Child.run;\nimport static p.Child.prot;\n\npublic class Chain {\n    public int go() {\n        return run();\n    }\n    public int other() {\n        return prot();\n    }\n}\n",
        ),
        // An interface's static or default method is not inherited for a
        // static import through an implementing or extending type.
        (
            "src/p/Shape.java",
            "package p;\n\npublic interface Shape {\n    static int area() {\n        return 4;\n    }\n    default int side() {\n        return 5;\n    }\n}\n",
        ),
        ("src/p/Square.java", "package p;\n\npublic interface Square extends Shape {\n}\n"),
        (
            "src/p/Geo.java",
            "package p;\n\nimport static p.Square.area;\nimport static p.Square.side;\n\npublic class Geo {\n    public int a() {\n        return area();\n    }\n    public int s() {\n        return side();\n    }\n}\n",
        ),
    ]);
    // Members reached through a superclass or superinterface: no import
    // edge, name-only as on main.
    for from in [
        "src/p/Chain.java:Chain.go",
        "src/p/Chain.java:Chain.other",
        "src/p/Geo.java:Geo.a",
        "src/p/Geo.java:Geo.s",
    ] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn java_static_import_of_a_kotlin_companion_member() {
    let rows = graph(&[
        (
            "src/main/kotlin/p/K.kt",
            "package p\n\nclass K {\n    companion object {\n        @JvmStatic fun foo(): Int = 1\n    }\n}\n",
        ),
        (
            "src/main/kotlin/p/Other.kt",
            "package p\n\nclass Other {\n    companion object {\n        @JvmStatic fun foo(): Int = 2\n    }\n}\n",
        ),
        (
            "src/main/java/app/App.java",
            "package app;\n\nimport static p.K.foo;\n\npublic class App {\n    public int go() {\n        return foo();\n    }\n}\n",
        ),
    ]);
    // A non-Java owner: no import edge, name-only as on main.
    assert_name_only(&rows, "src/main/java/app/App.java:App.go");
}

#[test]
fn java_static_imports_outside_the_boundary_fall_back_to_name_only() {
    let rows = graph(&[
        // Two star imports of classes both named Tools; b.Tools inherits f.
        ("src/a/Tools.java", "package a;\n\npublic class Tools {\n}\n"),
        (
            "src/b/Base.java",
            "package b;\n\npublic class Base {\n    public static int f() {\n        return 1;\n    }\n}\n",
        ),
        ("src/b/Tools.java", "package b;\n\npublic class Tools extends Base {\n}\n"),
        (
            "src/u/U.java",
            "package u;\n\nimport static a.Tools.*;\nimport static b.Tools.*;\n\npublic class U {\n    public int r() {\n        return f();\n    }\n}\n",
        ),
        // A Java static import of a Kotlin class's named companion member.
        (
            "src/p/K.kt",
            "package p\n\nclass K {\n    companion object Factory {\n        @JvmStatic fun create(): Int = 2\n    }\n}\n",
        ),
        (
            "src/app/App.java",
            "package app;\n\nimport static p.K.create;\n\npublic class App {\n    public int go() {\n        return create();\n    }\n}\n",
        ),
    ]);
    // Both reach main's name-only targets, and neither gets an external edge.
    assert_eq!(
        calls(&rows, "src/u/U.java:U.r"),
        ["CALLS src/u/U.java:U.r -> src/b/Base.java:Base.f"]
    );
    assert_eq!(
        calls(&rows, "src/app/App.java:App.go"),
        ["CALLS src/app/App.java:App.go -> src/p/K.kt:K.Factory.create"]
    );
    for from in ["src/u/U.java:U.r", "src/app/App.java:App.go"] {
        assert_name_only(&rows, from);
    }
}

#[test]
fn java_static_import_shadowing_follows_the_callers_class_chain() {
    let rows = graph(&[
        (
            "src/t/Tools.java",
            "package t;\n\npublic class Tools {\n    public static int f() {\n        return 1;\n    }\n    public static int helper() {\n        return 2;\n    }\n}\n",
        ),
        (
            "src/b/BaseTest.java",
            "package b;\n\npublic class BaseTest {\n    protected int helper() {\n        return 3;\n    }\n    protected int assist() {\n        return 5;\n    }\n}\n",
        ),
        // A sibling class of the same file declaring f does not shadow.
        (
            "src/u/U.java",
            "package u;\n\nimport static t.Tools.f;\n\npublic class U {\n    public int r() {\n        return f();\n    }\n}\n\nclass Other {\n    static int f() {\n        return 4;\n    }\n}\n",
        ),
        // The enclosing class inherits helper and assist, which shadow the
        // imports of both a workspace and an external class.
        (
            "src/u/FooTest.java",
            "package u;\n\nimport static t.Tools.*;\nimport b.BaseTest;\n\npublic class FooTest extends BaseTest {\n    class Inner {\n        int r() {\n            return helper();\n        }\n    }\n}\n",
        ),
        (
            "src/u/BarTest.java",
            "package u;\n\nimport static org.junit.Assert.*;\nimport b.BaseTest;\n\npublic class BarTest extends BaseTest {\n    class Inner {\n        int r() {\n            return assist();\n        }\n    }\n}\n",
        ),
        // A comment inside the header does not hide `extends`.
        (
            "src/u/Commented.java",
            "package u;\n\nimport static t.Tools.*;\nimport b.BaseTest;\n\npublic class Commented // note\n    extends BaseTest {\n    int r() {\n        return helper();\n    }\n}\n",
        ),
    ]);
    assert_eq!(
        calls(&rows, "src/u/U.java:U.r"),
        ["CALLS src/u/U.java:U.r -> src/t/Tools.java:Tools.f"]
    );
    // Shadowed calls get no import edge and keep main's name-only result.
    for from in [
        "src/u/FooTest.java:FooTest.Inner.r",
        "src/u/BarTest.java:BarTest.Inner.r",
        "src/u/Commented.java:Commented.r",
    ] {
        assert!(
            !calls(&rows, from)
                .iter()
                .any(|r| r.contains("Tools.helper")),
            "{from}"
        );
        assert_name_only(&rows, from);
    }
    assert!(
        rows.iter()
            .any(|r| r.contains("src/u/Commented.java:Commented -> src/b/BaseTest.java:BaseTest")),
        "{rows:#?}"
    );
}

#[test]
fn a_java_method_shadows_its_own_static_import() {
    let rows = graph(&[
        (
            "src/util/M.java",
            "package util;\n\npublic class M {\n    public static int fib(int n) {\n        return n;\n    }\n}\n",
        ),
        (
            "src/app/R.java",
            "package app;\n\nimport static util.M.fib;\n\npublic class R {\n    int fib(int n) {\n        if (n < 2) {\n            return n;\n        }\n        return fib(n - 1) + fib(n - 2);\n    }\n}\n",
        ),
    ]);
    let from = "src/app/R.java:R.fib";
    assert!(
        !calls(&rows, from).iter().any(|r| r.contains("util/M.java")),
        "{:?}",
        calls(&rows, from)
    );
    assert_name_only(&rows, from);
}
