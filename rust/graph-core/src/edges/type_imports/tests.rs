use super::*;

// Exercise the parser and all edge producers together: an independent call
// pass must not reintroduce a second, incorrect target.
fn check(language: &str, source: &str, chosen: &str, other: &str, expected: &[(&str, &str)]) {
    let ext = match language {
        "Java" => "java",
        "C#" => "cs",
        "C++" => "cpp",
        "PHP" => "php",
        "Swift" => "swift",
        "Python" => "py",
        "TypeScript" => "ts",
        _ => unreachable!(),
    };
    for (right, wrong) in [("a", "z"), ("z", "a")] {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        let source = source.replace("TARGET", right);
        for (path, code) in [
            (right, chosen),
            (wrong, other),
            ("consumer", source.as_str()),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: format!("{path}.{ext}"),
                language: language.to_owned(),
                content: code.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        inv.files.sort_by(|a, b| a.path.cmp(&b.path));
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let symbols: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s))
            .collect();
        let mut actual = HashSet::new();
        let mut inspect = |r: Relation| {
            let (Some(from), Some(to)) = (symbols.get(&r.from_id), symbols.get(&r.to_id)) else {
                return;
            };
            if !from.file_path.starts_with("consumer.") || from.file_path == to.file_path {
                return;
            }
            assert_eq!(to.file_path.as_str(), format!("{right}.{ext}"), "{r:?}");
            actual.insert((r.kind, to.name.clone()));
        };
        super::super::resolve(&inv, &mut inspect);
        signature::resolve(&inv, &mut inspect);
        if expected.is_empty() {
            assert!(actual.is_empty(), "{language}: {actual:?}");
        }
        for &(kind, name) in expected {
            assert!(
                actual.contains(&(kind.into(), name.into())),
                "{language}: missing {kind} {name} in {actual:?}"
            );
        }
    }
}

#[test]
fn imported_receivers_and_signatures() {
    let expected = [
        ("CALLS", "ping"),
        ("CALLS", "load"),
        ("CONSTRUCTS", "Item"),
        ("PARAM_TYPE", "Item"),
        ("USES_TYPE", "Item"),
        ("RETURNS_TYPE", "Item"),
    ];
    check("C#", "using Good;\nclass Client { Item run(Item it) { it.ping(); Item.load(); return new Item(); } }",
          "namespace Good { class Item { public void ping() {} public static void load() {} } }",
          "namespace Bad { class Item { public void ping() {} public static void load() {} } }", &expected);
    check("PHP", "<?php\nnamespace User;\nuse Good\\Item;\nfunction run(Item $it): Item { $it->ping(); Item::load(); return new Item(); }",
          "<?php namespace Good; class Item { public function ping() {} public static function load() {} }",
          "<?php namespace Bad; class Item { public function ping() {} public static function load() {} }", &expected);
    check("Java", "import good.Outer.Item;\nclass Client { Item run(Item it) { it.ping(); Item.load(); new Item().ping(); return new Item(); } }",
          "package good; class Outer { static class Item { void ping() {} static void load() {} } }",
          "package bad; class Outer { static class Item { void ping() {} static void load() {} } }", &expected);
}

#[test]
fn nested_owners() {
    check(
        "Swift",
        "func run(_ it: Good.Item) { it.ping(); Good.Item.load() }",
        "struct Good { struct Item { func ping() {}; static func load() {} } }",
        "struct Bad { struct Item { func ping() {}; static func load() {} } }",
        &[("CALLS", "ping"), ("CALLS", "load"), ("PARAM_TYPE", "Item")],
    );
    check("Java", "import good.Outer;\nclass Client { void run(Outer.Item it) { it.ping(); new Outer.Item().ping(); } }",
          "package good; class Outer { static class Item { void ping() {} } }",
          "package bad; class Outer { static class Item { void ping() {} } }",
          &[("CALLS","ping"), ("PARAM_TYPE","Item")]);
}

#[test]
fn java_nested_bases_ignore_spacing_around_dots() {
    let edges = fixture(
        true,
        &[(
            "Client.java",
            "Java",
            "class Outer { static class Base { void ping() {} } }
         class Child extends Outer . Base { void ping() {} }",
        )],
    );
    for kind in ["EXTENDS", "INHERITS"] {
        targets(&edges, "Child", kind, "Client.java:class:Outer.Base");
    }
    targets(&edges, "Child.ping", "OVERRIDES", "Outer.Base.ping");

    check(
        "Java",
        "import good.Outer; class Child extends Outer . Base implements good . Outer . Task { public void ping() {} }",
        "package good; class Outer { static class Base {} interface Task { void ping(); } }",
        "package bad; class Outer { static class Base {} interface Task { void ping(); } }",
        &[("EXTENDS", "Base"), ("IMPLEMENTS", "Task"), ("OVERRIDES", "ping")],
    );
}

#[test]
fn imported_bases_and_overrides() {
    let expected = [
        ("EXTENDS", "Base"),
        ("INHERITS", "Base"),
        ("OVERRIDES", "ping"),
    ];
    let python = "class Base:\n    def ping(self): pass\n";
    check(
        "Python",
        "from TARGET import Base\nclass Child(Base):\n    def ping(self): pass\n",
        python,
        python,
        &expected,
    );
    for prefix in [
        "if TYPE_CHECKING:\n    from TARGET import Base\n",
        "try:\n    from TARGET import Base\nexcept ImportError:\n    pass\n",
    ] {
        check(
            "Python",
            &format!("{prefix}class Child(Base):\n    def ping(self): pass\n"),
            python,
            python,
            &expected,
        );
    }
    let ts = "export class Base { ping() {} }";
    check(
        "TypeScript",
        "import { Base } from './TARGET';\nclass Child extends Base { ping() {} }",
        ts,
        ts,
        &expected,
    );
}

#[test]
fn external_and_ambiguous_names_do_not_bind_locally() {
    check(
        "Java",
        "import java.util.UUID;\nclass Client { void run(UUID id) { UUID.randomUUID(); } }",
        "package local; class UUID { static UUID randomUUID() { return null; } }",
        "class Other {}",
        &[],
    );
    check("TypeScript", "import * as lib from 'external';\nclass Child extends lib.Item {}\nfunction run(it: lib.Item) { it.ping(); lib.Item.load(); new lib.Item().ping(); const x: lib.Item = it; x.ping(); }",
          "export class Item { ping() {} static load() {} }", "export class Other {}", &[]);
    check(
        "C#",
        "using Good;\nusing Bad;\nclass Client { void run(Item it) { it.ping(); Item.load(); } }",
        "namespace Good { class Item { public void ping() {} public static void load() {} } }",
        "namespace Bad { class Item { public void ping() {} public static void load() {} } }",
        &[],
    );
}

fn python_import_targets(mut files: Vec<(&str, &str, &str)>, expected: &[&str]) {
    for full in [false, true] {
        for _ in 0..2 {
            let edges = fixture(full, &files);
            let mut imports = Vec::new();
            for r in edges
                .iter()
                .filter(|r| r.kind == "IMPORTS" && r.from_id.ends_with("client.py"))
            {
                let external = r.to_id.starts_with("external:");
                assert_eq!(r.target_kind, if external { "external" } else { "file" });
                assert_eq!(
                    r.resolution,
                    if external {
                        "name_only"
                    } else {
                        "import_resolved"
                    }
                );
                imports.push(r.to_id.as_str());
            }
            imports.sort_unstable();
            assert_eq!(imports, expected, "full={full}, files={files:?}");
            files.reverse();
        }
    }
}

#[test]
fn python_imports_resolve_nearer_packages_and_keep_ties_external() {
    for root in ["a/src/pkg", "z/src/pkg", "unrelated"] {
        let caller = format!("{root}/client.py");
        let files = vec![
            ("a/src/pkg/__init__.py", "Python", ""),
            ("a/src/pkg/base.py", "Python", "class Base: pass"),
            ("z/src/pkg/__init__.py", "Python", ""),
            ("z/src/pkg/base.py", "Python", "class Base: pass"),
            (caller.as_str(), "Python", "import pkg\nimport pkg.base"),
        ];
        if root == "unrelated" {
            // Without a known search path order neither project owns this import.
            python_import_targets(files, &["external:import:pkg", "external:import:pkg.base"]);
        } else {
            python_import_targets(
                files,
                &[
                    &format!("file:{root}/__init__.py"),
                    &format!("file:{root}/base.py"),
                ],
            );
        }
    }
}

#[test]
fn python_imports_prefer_a_package_to_a_sibling_module() {
    let mut files = vec![
        ("pkg.py", "Python", "class Module: pass"),
        ("pkg.pyi", "Python", "class Module: ..."),
        ("pkg/base.py", "Python", "class Base: pass"),
        ("client.py", "Python", "import pkg"),
    ];
    python_import_targets(files.clone(), &["file:pkg.py"]);
    files.push(("pkg/__init__.py", "Python", "class Package: pass"));
    python_import_targets(files, &["file:pkg/__init__.py"]);
}

#[test]
fn repeated_python_package_exports_follow_the_importing_project() {
    let source = r#"from pkg import Base, Public as Alias
class Child(Base):
    def run(self): pass
def use(x: Base) -> Alias: pass
"#;
    let base = "class Base:\n    def run(self): pass";
    for export in [
        "from .base import Base, Base as Public",
        "from pkg.base import Base, Base as Public",
    ] {
        for reverse in [false, true] {
            for root in ["a/src/pkg", "z/src/pkg", "unrelated"] {
                let caller = format!("{root}/client.py");
                let mut files = [
                    ("a/src/pkg/__init__.py", "Python", export),
                    ("a/src/pkg/base.py", "Python", base),
                    ("z/src/pkg/__init__.py", "Python", export),
                    ("z/src/pkg/base.py", "Python", base),
                    (caller.as_str(), "Python", source),
                ];
                if reverse {
                    files.reverse();
                }
                let edges = fixture(true, &files);
                for (kind, from) in [
                    ("EXTENDS", "Child"),
                    ("INHERITS", "Child"),
                    ("OVERRIDES", "Child.run"),
                    ("PARAM_TYPE", "use"),
                    ("RETURNS_TYPE", "use"),
                    ("USES_TYPE", "use"),
                ] {
                    if root == "unrelated" {
                        assert!(
                            !edges
                                .iter()
                                .any(|r| r.kind == kind && r.from_id.ends_with(from)),
                            "{kind}: {edges:?}"
                        );
                    } else {
                        targets(&edges, from, kind, &format!("{root}/base.py"));
                    }
                }
            }
        }
    }
}

#[test]
fn repeated_python_module_uses_importing_tree() {
    for project in ["a", "z"] {
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, code) in [
            ("a/pkg/base.py".into(), "class Base: pass"),
            ("z/pkg/base.py".into(), "class Base: pass"),
            (
                format!("{project}/app/main.py"),
                "from pkg.base import Base\nclass Child(Base): pass",
            ),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path,
                language: "Python".into(),
                content: code.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        let mut edges = vec![];
        super::super::resolve(&inv, &mut |r| {
            if r.kind == "EXTENDS" {
                edges.push(r.to_id);
            }
        });
        assert_eq!(edges.len(), 1);
        assert!(
            edges[0].contains(&format!(":{project}/pkg/base.py:")),
            "{edges:?}"
        );
    }
}

fn inventory(full: bool, files: &[(&str, &str, &str)]) -> Inventory {
    let inv = parsed(full, files);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv
}

// The inventory of `files`, with whatever failures parsing them reports.
fn parsed(full: bool, files: &[(&str, &str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full,
        ..Default::default()
    };
    for &(path, language, content) in files {
        inv.files.push(File {
            id: format!("file:{path}"),
            path: path.into(),
            language: language.into(),
            content: content.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate_with_options(&mut inv, 1, false);
    inv
}

fn fixture(full: bool, files: &[(&str, &str, &str)]) -> Vec<Relation> {
    let inv = inventory(full, files);
    let mut edges = vec![];
    super::super::resolve(&inv, &mut |r| edges.push(r));
    if full {
        signature::resolve(&inv, &mut |r| edges.push(r));
    }
    edges
}

fn targets(edges: &[Relation], from: &str, kind: &str, path: &str) {
    let matches: Vec<_> = edges
        .iter()
        .filter(|r| r.from_id.ends_with(from) && r.kind == kind)
        .collect();
    assert!(
        !matches.is_empty() && matches.iter().all(|r| r.to_id.contains(path)),
        "expected {from} {kind} to {path}: {matches:?}"
    );
}

#[test]
fn namespace_blocks_and_import_edges_agree() {
    for (lang, ext, definitions, consumer) in [
        (
            "PHP",
            "php",
            "<?php namespace A { class Item {} } namespace B { class Thing {} }",
            "<?php namespace X { use B\\Thing; function run(Thing $x) {} }",
        ),
        (
            "C#",
            "cs",
            "namespace A { class Item {} } namespace B { class Thing {} }",
            "namespace X { using B; class Test { void run(Thing x) {} } }",
        ),
    ] {
        let path = format!("defs.{ext}");
        let edges = fixture(
            true,
            &[
                (&path, lang, definitions),
                (&format!("consumer.{ext}"), lang, consumer),
            ],
        );
        targets(&edges, "run", "PARAM_TYPE", &path);
        targets(&edges, &format!("consumer.{ext}"), "IMPORTS", &path);
    }
}

#[test]
fn java_imports_kotlin_and_prefers_enclosing_type() {
    let edges=fixture(true,&[
        ("Item.kt","Kotlin","package other\nclass Item {\n fun ping() {}\n}\n"),
        ("Client.java","Java","import other.Item; class Client { void run(Item it) { it.ping(); } }"),
        ("Outer.java","Java","import other.Item; class Outer { static class Item { void ping() {} } void use(Item it) { it.ping(); } }"),
    ]);
    for kind in ["PARAM_TYPE", "CALLS"] {
        targets(&edges, "Client.run", kind, "Item.kt");
        targets(&edges, "Outer.use", kind, "Outer.java");
    }
}

#[test]
fn python_lexical_constructors_in_both_profiles() {
    for full in [false, true] {
        let edges=fixture(full,&[
            ("a.py","Python","class Item: pass"),
            ("b.py","Python","class Item: pass"),
            ("client.py","Python","def left():\n    from a import Item\n    Item()\n\ndef right():\n    from b import Item\n    Item()\n"),
        ]);
        targets(&edges, "left", "CONSTRUCTS", "a.py");
        targets(&edges, "right", "CONSTRUCTS", "b.py");
    }
}

#[test]
fn php_trait_use_is_not_a_namespace_import() {
    for import in ["", "use App\\HasFactory;"] {
        let code = format!("<?php namespace App; {import}\nclass Test {{\n use HasFactory;\n}}\nfunction work(HasFactory $x) {{}}");
        let edges = fixture(
            true,
            &[
                (
                    "Other.php",
                    "PHP",
                    "<?php namespace Other; trait HasFactory {}",
                ),
                (
                    "Factory.php",
                    "PHP",
                    "<?php namespace App; trait HasFactory {}",
                ),
                ("Test.php", "PHP", &code),
            ],
        );
        targets(&edges, "work", "PARAM_TYPE", "Factory.php");
        targets(&edges, "Test", "INHERITS", "Factory.php");
        assert_eq!(
            edges.iter().filter(|r| r.kind == "IMPORTS").count(),
            usize::from(!import.is_empty())
        );
    }
}

#[test]
fn php_absolute_base_bypasses_local_namespace() {
    check(
        "PHP",
        "<?php namespace Local; class Child extends \\Other\\Item {}",
        "<?php namespace Other; class Item {}",
        "<?php namespace Local; class Item {}",
        &[("EXTENDS", "Item")],
    );
}

fn check_swift_module_import(import: &str) {
    let source = format!("{import}\nfunc use(_ p: Product) {{ p.run() }}");
    both_orders(
        &[
            ("Sources/Client/Use.swift", "Swift", &source),
            (
                "Sources/A/Product.swift",
                "Swift",
                "public class Product { public func run() {} }",
            ),
            (
                "Sources/B/Product.swift",
                "Swift",
                "public class Product { public func run() {} }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "Use.swift", "IMPORTS", "import:A");
            for kind in ["USES_TYPE", "PARAM_TYPE", "CALLS"] {
                targets(&edges, "use", kind, "Sources/A/Product.swift");
            }
        },
    );
}

#[test]
fn swift_multiline_module_import() {
    check_swift_module_import("import\nA");
}

#[test]
fn swift_submodule_import_keeps_root_open() {
    check_swift_module_import("import A.Submodule");
    let edges = fixture(
        true,
        &[
            (
                "Sources/Client/Use.swift",
                "Swift",
                "import A.Submodule\nfunc local(_ x: Submodule) { x.run() }",
            ),
            (
                "Sources/Client/Local.swift",
                "Swift",
                "class Submodule { func run() {} }",
            ),
        ],
    );
    for kind in ["USES_TYPE", "CALLS"] {
        targets(&edges, "local", kind, "Local.swift");
    }
}

#[test]
fn swift_receiver_scope_precedes_method_availability() {
    both_orders(
        &[
            (
                "Use.swift",
                "Swift",
                "class Product: Thread {}\nfunc use(_ p: Product) { p.run() }",
            ),
            (
                "Sources/b/Product.swift",
                "Swift",
                "public class Product { public func run() {} }",
            ),
            (
                "Sources/a/Product.swift",
                "Swift",
                "class Product: Thread {}",
            ),
            (
                "Sources/a/Imported.swift",
                "Swift",
                "import b.Product\nfunc imported(_ p: Product) { p.run() }",
            ),
            (
                "Sources/a/Missing.swift",
                "Swift",
                "import class Missing.Product\nfunc missing(_ p: Product) { p.run() }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "use", "USES_TYPE", "Use.swift:class:Product");
            for kind in ["CALLS", "USES_TYPE"] {
                targets(&edges, "imported", kind, "Sources/b/Product.swift");
            }
            assert!(!edges.iter().any(|r| {
                (r.from_id.ends_with(":use") || r.from_id.ends_with(":missing"))
                    && r.kind == "CALLS"
                    && r.to_id.ends_with("Product.run")
            }));
        },
    );
}

#[test]
fn swift_package_targets_and_imports() {
    check(
        "Swift",
        "func run() { let x = Good.Item(); x.ping() }",
        "struct Good { struct Item { func ping() {} } }",
        "struct Bad { struct Item { func ping() {} } }",
        &[("CALLS", "ping")],
    );
    let edges = fixture(
        true,
        &[
            (
                "Sources/A/Config.swift",
                "Swift",
                "struct Config { func read() {} }",
            ),
            (
                "Sources/B/Config.swift",
                "Swift",
                "struct Config { func read() {} }",
            ),
            (
                "Sources/B/Run.swift",
                "Swift",
                "func local(_ x: Config) { x.read() }",
            ),
            (
                "Sources/Client/Run.swift",
                "Swift",
                "import A\nfunc remote(_ x: Config) { x.read() }",
            ),
        ],
    );
    for kind in ["PARAM_TYPE", "CALLS"] {
        targets(&edges, "local", kind, "Sources/B/Config.swift");
        targets(&edges, "remote", kind, "Sources/A/Config.swift");
    }
}

#[test]
fn typescript_local_alias_and_conflicting_annotations() {
    let edges=fixture(true,&[
        ("src/services/api.ts","TypeScript","export function load() {}"),
        ("src/model.ts","TypeScript","export class Item { ping() {} }"),
        ("use.ts","TypeScript","import * as api from '@/services/api';\nimport * as m from '@/model';\nfunction run(it: m.Item) { api.load(); it.ping(); }\nfunction conflict() { { let x: m.Item; } { let x: other.Item; x.ping(); } }"),
    ]);
    targets(&edges, "run", "PARAM_TYPE", "src/model.ts");
    assert!(edges.iter().any(|r| r.from_id.ends_with("run")
        && r.kind == "CALLS"
        && r.to_id.contains("src/services/api.ts")));
    assert!(!edges
        .iter()
        .any(|r| r.from_id.ends_with("conflict") && r.to_id.ends_with("ping")));
}

#[test]
fn qualified_method_is_not_a_constructor() {
    let edges = fixture(
        true,
        &[
            (
                "Create.ts",
                "TypeScript",
                "export class Create { ping() {} }",
            ),
            (
                "run.ts",
                "TypeScript",
                "function run(foo: any) { const x = foo.Create(); x.ping(); }",
            ),
        ],
    );
    assert!(!edges
        .iter()
        .any(|r| r.from_id.ends_with("run") && r.to_id.ends_with("ping")));
}

#[test]
fn python_annotations_use_definition_scope() {
    let edges = fixture(true,&[
        ("backup.py","Python","class Mailer: pass"),
        ("primary.py","Python","class Mailer: pass"),
        ("unrelated.py","Python","class ExternalMailer: pass"),
        ("annotated.py","Python","from primary import Mailer\nfrom third_party import ExternalMailer\nclass Outer:\n    def use(self, m: Mailer, x: ExternalMailer):\n        from backup import Mailer\nclass Inner:\n    from backup import Mailer\n    def use(self, m: Mailer): pass\n")
    ]);
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&edges, "Outer.use", kind, "primary.py");
        targets(&edges, "Inner.use", kind, "backup.py");
    }
}

#[test]
fn python_nested_annotations_use_the_enclosing_definition_scope() {
    for (first, second) in [("a", "z"), ("z", "a")] {
        let code = format!(
            r#"def outer():
    from {first} import Item
    def use(x: Item) -> Item:
        from {second} import Item
    from {second} import Item
    def later(x: Item) -> Item: pass
    from {first} import Item as Result
    @decorate
    def many(x: list[Result]) -> list[Result]: pass
    import {first} as lib
    def qualified(x: lib.Item) -> lib.Item: pass
    import {second} as other
    def convert(x: lib.Item) -> other.Item: pass
def another():
    from {second} import Item
    def sibling(x: Item) -> Item: pass
"#
        );
        let edges = fixture(
            true,
            &[
                ("a.py", "Python", "class Item: pass"),
                ("caller.py", "Python", &code),
                ("z.py", "Python", "class Item: pass"),
            ],
        );
        targets(
            &edges,
            "convert",
            "PARAM_TYPE",
            &format!("{first}.py:class:Item"),
        );
        targets(
            &edges,
            "convert",
            "RETURNS_TYPE",
            &format!("{second}.py:class:Item"),
        );
        for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
            for name in ["use", "many", "qualified"] {
                targets(&edges, name, kind, &format!("{first}.py:class:Item"));
            }
            for name in ["later", "sibling"] {
                targets(&edges, name, kind, &format!("{second}.py:class:Item"));
            }
        }
    }
}

#[test]
fn python_dotted_imports_do_not_hide_local_annotations() {
    for (first, second) in [("a", "z"), ("z", "a")] {
        let code = format!(
            r#"from {second} import Item as Inner
class Outer:
    class Inner: pass
    class Item: pass
def outer():
    import {first} as lib
    def mixed(x: lib . Item, y: Outer . Inner) -> Outer.Inner: pass
    def fallback(x: lib.Item, y: unknown.Inner) -> unknown.Inner: pass
    def both(x: lib.Item, y: Outer.Item) -> Outer.Item: pass
    def bare(x: Inner) -> lib . Result: pass
def unrelated():
    import {second} as Outer
"#
        );
        let types = "class Item: pass\nclass Result: pass";
        let edges = fixture(
            true,
            &[
                ("a.py", "Python", types),
                ("client.py", "Python", &code),
                ("z.py", "Python", types),
            ],
        );
        for (function, leaf) in [("mixed", "Inner"), ("both", "Item"), ("fallback", "Inner")] {
            for kind in ["PARAM_TYPE", "USES_TYPE"] {
                let ids: Vec<_> = edges
                    .iter()
                    .filter(|r| r.from_id.ends_with(function) && r.kind == kind)
                    .map(|r| &r.to_id)
                    .collect();
                assert_eq!(ids.len(), 2, "{function} {kind}: {ids:?}");
                assert!(
                    ids.iter()
                        .any(|id| id.contains(&format!("{first}.py:class:Item"))),
                    "{ids:?}"
                );
                assert!(
                    ids.iter()
                        .any(|id| id.ends_with(&format!("client.py:class:Outer.{leaf}"))),
                    "{ids:?}"
                );
            }
            targets(
                &edges,
                function,
                "RETURNS_TYPE",
                &format!("client.py:class:Outer.{leaf}"),
            );
        }
        targets(
            &edges,
            "bare",
            "PARAM_TYPE",
            &format!("{second}.py:class:Item"),
        );
        targets(
            &edges,
            "bare",
            "RETURNS_TYPE",
            &format!("{first}.py:class:Result"),
        );
    }
}

#[test]
fn python_dotted_imports_respect_shadowed_class_names() {
    let source = r#"class Outer:
    class Inner: pass
def parameter(Outer):
    import a as lib
    def hidden(x: lib.Item) -> Outer.Inner: pass
def assignment():
    import a as lib
    def before(x: lib.Item) -> Outer.Inner: pass
    Outer = choose()
    def after(x: lib.Item) -> Outer.Inner: pass
"#;
    let edges = fixture(
        true,
        &[
            ("a.py", "Python", "class Item: pass"),
            ("client.py", "Python", source),
        ],
    );
    for function in ["hidden", "before", "after"] {
        for kind in ["USES_TYPE", "PARAM_TYPE"] {
            targets(&edges, function, kind, "a.py:class:Item");
        }
        assert!(!edges
            .iter()
            .any(|r| r.from_id.ends_with(function) && r.kind == "RETURNS_TYPE"));
    }
}

#[test]
fn python_nested_annotations_respect_shadowing_and_source_order() {
    let source = r#"from a import Item
def before():
    def early(x: Item) -> Item: pass
    from z import Item
    def after(x: Item) -> Item: pass
def shadow(Item):
    def hidden(x: Item) -> Item: pass
def replace():
    from z import Item
    Item = choose()
    def replaced(x: Item) -> Item: pass
def local():
    class Item: pass
    def nearby(x: Item) -> Item: pass
def unrelated(x: Item) -> Item: pass
"#;
    let edges = fixture(
        true,
        &[
            ("a.py", "Python", "class Item: pass"),
            ("client.py", "Python", source),
            ("z.py", "Python", "class Item: pass"),
        ],
    );
    for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
        targets(&edges, "unrelated", kind, "a.py:class:Item");
        targets(&edges, "after", kind, "z.py:class:Item");
        targets(&edges, "nearby", kind, "client.py:class:Item");
        for child in ["early", "hidden", "replaced"] {
            assert!(
                !edges
                    .iter()
                    .any(|r| r.kind == kind && r.from_id.ends_with(child)),
                "{edges:?}"
            );
        }
    }
}

#[test]
fn python_method_results_use_the_class_import_visible_at_definition() {
    for (primary, backup) in [("a", "z"), ("z", "a")] {
        let code = format!("class Owner:\n    from {primary} import Item\n    def run(self) -> Item:\n        from {backup} import Item\n    from {backup} import Item\n    def later(self) -> Item: pass\n    from {primary} import Item as Result\n    def many(self) -> list[Result]: pass\n");
        let edges = fixture(
            true,
            &[
                ("a.py", "Python", "class Item: pass"),
                ("caller.py", "Python", &code),
                ("z.py", "Python", "class Item: pass"),
            ],
        );
        for kind in ["RETURNS_TYPE", "USES_TYPE"] {
            targets(&edges, "Owner.run", kind, &format!("{primary}.py"));
            targets(&edges, "Owner.later", kind, &format!("{backup}.py"));
            targets(&edges, "Owner.many", kind, &format!("{primary}.py"));
        }
    }
}

#[test]
fn module_receivers_do_not_call_same_named_class_members() {
    for (language, ext, definitions, consumer) in [
        (
            "TypeScript",
            "ts",
            "export class Item { static load() {} }\nexport function load() {}",
            "import * as Item from './Item';\nexport function run() { Item.load(); }",
        ),
        (
            "Python",
            "py",
            "class Item:\n    def load(self): pass\n\ndef load(): pass\n",
            "import Item\n\ndef run():\n    Item.load()\n",
        ),
    ] {
        let file = format!("Item.{ext}");
        let edges = fixture(
            true,
            &[
                (&file, language, definitions),
                (&format!("user.{ext}"), language, consumer),
            ],
        );
        targets(&edges, "run", "CALLS", &format!("{file}:function:load"));
    }
}

#[test]
fn imported_object_without_a_type_keeps_qualified_method() {
    let mut inv = inventory(
        true,
        &[
            (
                "store.ts",
                "TypeScript",
                "export const store = { load() {} };",
            ),
            (
                "user.ts",
                "TypeScript",
                "import { store } from './store';\nexport function run() { store.load(); }",
            ),
        ],
    );
    // The TS extractor emits only the leaf name for object methods. Supply
    // the qualified symbol directly to exercise that resolver path.
    inv.files[0]
        .symbols
        .iter_mut()
        .find(|s| s.name == "load")
        .unwrap()
        .qualified_name = "store.load".into();
    let mut edges = vec![];
    super::super::resolve(&inv, &mut |r| edges.push(r));
    assert!(
        edges.iter().any(|r| r.from_id.ends_with("run")
            && r.kind == "CALLS"
            && r.to_id.contains("store.ts")
            && r.reason.contains("qualified method")),
        "{edges:?}"
    );
}

#[test]
fn root_relative_module_receiver_requires_a_complete_path_suffix() {
    let edges = fixture(
        true,
        &[
            (
                "src/services/api.ts",
                "TypeScript",
                "export function load() {}",
            ),
            (
                "src/other-services/api.ts",
                "TypeScript",
                "export function load() {}",
            ),
            (
                "user.ts",
                "TypeScript",
                "import * as api from 'services/api';\nexport function run() { api.load(); }",
            ),
        ],
    );
    targets(&edges, "run", "CALLS", "src/services/api.ts");
}

#[test]
fn only_inheritance_requires_early_import_bindings() {
    let files = [
        ("base.py", "Python", "class Base: pass"),
        ("base.ts", "TypeScript", "export class Base {}"),
        (
            "sub.py",
            "Python",
            "from base import Base\nclass Sub(Base): pass",
        ),
        (
            "sub.ts",
            "TypeScript",
            "import { Base } from './base';\nclass Sub extends Base {}",
        ),
    ];
    let inv = inventory(true, &files);
    for file in &inv.files {
        assert_eq!(
            super::super::full_calls::has_bases(file),
            file.path.starts_with("sub."),
            "{}",
            file.path
        );
    }
    let fast = fixture(false, &files);
    let full = fixture(true, &files);
    for ext in ["py", "ts"] {
        let from = format!("file:sub.{ext}");
        let to = format!("file:base.{ext}");
        for edges in [&fast, &full] {
            assert_eq!(
                edges
                    .iter()
                    .filter(|r| r.from_id == from && r.kind == "IMPORTS" && r.to_id == to)
                    .count(),
                1,
                "{from} imports {to}"
            );
        }
        targets(
            &full,
            &format!("sub.{ext}:class:Sub"),
            "EXTENDS",
            &format!("base.{ext}:class:Base"),
        );
    }
}

#[test]
fn commonjs_require_can_return_the_exported_class() {
    for definition in [
        "class Item { static load() {} }\nexport = Item;",
        "class Item { static load() {} }\nmodule.exports = Item;",
    ] {
        let edges = fixture(
            true,
            &[
                ("Item.ts", "TypeScript", definition),
                (
                    "other.ts",
                    "TypeScript",
                    "export class Item { static load() {} }",
                ),
                (
                    "user.ts",
                    "TypeScript",
                    "const Item = require('./Item');\nexport function run() { Item.load(); }",
                ),
            ],
        );
        targets(&edges, "run", "CALLS", "Item.ts:method:Item.load");
    }
}

#[test]
fn python_bases_use_the_import_visible_at_the_class_header() {
    let base = "class Base:\n    def run(self): pass";
    for (left, right) in [("a", "z"), ("z", "a")] {
        let source = format!(
            r#"from {right} import Base
def first():
    class Early(Base): pass
    from {left} import Base
    class Child(Base):
        def run(self): pass
    from {right} import Base
    class Later(Base): pass
def second():
    from {left} import Base as Parent
    class Alias(Parent): pass
    import {left} as lib
    class Qualified(lib.Base): pass
    class Sibling(Base): pass
def hidden(Base):
    class Parameter(Base): pass
def replaced():
    from {left} import Base
    Base = choose()
    class Rebound(Base): pass
class Outside(Base): pass
"#
        );
        let files = [
            ("a.py", "Python", base),
            ("caller.py", "Python", source.as_str()),
            ("z.py", "Python", base),
        ];
        let edges = fixture(true, &files);
        for kind in ["EXTENDS", "INHERITS"] {
            for child in ["Child", "Alias", "Qualified"] {
                targets(&edges, child, kind, &format!("{left}.py:class:Base"));
            }
            for child in ["Later", "Sibling", "Outside"] {
                targets(&edges, child, kind, &format!("{right}.py:class:Base"));
            }
            for child in ["Early", "Parameter", "Rebound"] {
                assert!(
                    !edges
                        .iter()
                        .any(|r| r.from_id.ends_with(child) && r.kind == kind),
                    "{edges:?}"
                );
            }
        }
        targets(
            &edges,
            "Child.run",
            "OVERRIDES",
            &format!("{left}.py:method:Base.run"),
        );
    }
}

#[test]
fn python_imports_only_use_module_level_classes() {
    let caller = r#"from a import Base
class Child(Base):
    def run(self): pass
def use(x: Base) -> Base: pass
"#;
    for scope in ["class Outer:", "def factory():"] {
        for public in [false, true] {
            let mut module = format!("{scope}\n    class Base:\n        def run(self): pass\n");
            if public {
                module.push_str("class Base:\n    def run(self): pass\n");
            }
            let inv = inventory(
                true,
                &[
                    ("a.py", "Python", &module),
                    ("caller.py", "Python", caller),
                    ("other.py", "Python", "class Base: pass"),
                ],
            );
            let mut edges = Vec::new();
            super::super::resolve(&inv, &mut |r| edges.push(r));
            signature::resolve(&inv, &mut |r| edges.push(r));
            for (kind, from, line) in [
                ("EXTENDS", "Child", 4),
                ("INHERITS", "Child", 4),
                ("OVERRIDES", "Child.run", 5),
                ("PARAM_TYPE", "use", 4),
                ("RETURNS_TYPE", "use", 4),
                ("USES_TYPE", "use", 4),
            ] {
                let ids: Vec<_> = edges
                    .iter()
                    .filter(|r| r.kind == kind && r.from_id.ends_with(from))
                    .map(|r| &r.to_id)
                    .collect();
                let expected: Vec<_> = inv.files[0]
                    .symbols
                    .iter()
                    .filter(|s| public && s.relation_start() == line)
                    .map(|s| &s.id)
                    .collect();
                assert_eq!(expected.len(), usize::from(public));
                assert_eq!(ids, expected, "{scope} {public} {kind}");
            }
        }
    }
}

#[test]
fn python_package_reexports_keep_bases_and_annotations() {
    for (export, import, parent) in [
        ("from .base import Base", "from pkg import Base", "Base"),
        (
            "if flag:\n    from .base import Base\nelse:\n    from .base import Base",
            "from pkg import Base",
            "Base",
        ),
        (
            "from .base import Base as Public",
            "from pkg import Public as Parent",
            "Parent",
        ),
        (
            "from .base import Base as Public",
            "import pkg as p",
            "p.Public",
        ),
        (
            "from .inner import Intermediate as Public",
            "from pkg import Public",
            "Public",
        ),
        (
            "from .base import Outer as Public",
            "from pkg import Public as Alias",
            "Alias.Inner",
        ),
    ] {
        let source = format!(
            r#"{import}
class Child({parent}):
    def run(self): pass
def use(x: {parent}) -> {parent}: pass
"#
        );
        let definitions = r#"class Base:
    def run(self): pass
class Outer:
    class Inner:
        def run(self): pass
"#;
        let edges = fixture(
            true,
            &[
                ("pkg/__init__.py", "Python", export),
                (
                    "pkg/inner/__init__.py",
                    "Python",
                    "from ..base import Base as Intermediate",
                ),
                ("pkg/base.py", "Python", definitions),
                (
                    "other.py",
                    "Python",
                    "class Base:\n    def run(self): pass\nclass Inner: pass",
                ),
                ("client.py", "Python", &source),
            ],
        );
        let class = if parent.ends_with(".Inner") {
            "Outer.Inner"
        } else {
            "Base"
        };
        let path = format!("pkg/base.py:class:{class}");
        for kind in ["EXTENDS", "INHERITS"] {
            targets(&edges, "Child", kind, &path);
        }
        targets(
            &edges,
            "Child.run",
            "OVERRIDES",
            &format!("pkg/base.py:method:{class}.run"),
        );
        for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
            targets(&edges, "use", kind, &path);
        }
    }
}

#[test]
fn python_package_reexports_do_not_guess_cycles_or_ambiguous_classes() {
    let source = "from pkg import Base\nclass Child(Base):\n    def run(self): pass\ndef use(x: Base) -> Base: pass";
    for (export, target) in [
        (
            "from .base import Base",
            "if flag:\n    class Base: pass\nelse:\n    class Base: pass",
        ),
        (
            "from .base import Base\nBase = factory()",
            "class Base: pass",
        ),
        ("from other import Base", "class Base: pass"),
        (
            "if flag:\n    from .base import Base\nelse:\n    from decoy import Base",
            "class Base: pass",
        ),
    ] {
        let edges = fixture(
            true,
            &[
                ("pkg/__init__.py", "Python", export),
                ("pkg/base.py", "Python", target),
                ("other/__init__.py", "Python", "from pkg import Base"),
                ("decoy.py", "Python", "class Base:\n    def run(self): pass"),
                ("client.py", "Python", source),
            ],
        );
        assert!(
            !edges.iter().any(|r| matches!(
                r.kind.as_str(),
                "EXTENDS" | "INHERITS" | "OVERRIDES" | "PARAM_TYPE" | "RETURNS_TYPE" | "USES_TYPE"
            )),
            "{export}: {edges:?}"
        );
    }
}

#[test]
fn python_imports_keep_single_guarded_or_recovered_classes() {
    let base = "class Base:\n    def run(self): pass";
    let guarded = "    class Base:\n        def run(self): pass";
    for module in [
        format!("if flag:\n{guarded}"),
        format!("try:\n{guarded}\nexcept ImportError:\n    pass"),
        format!("for item in items:\n{guarded}"),
        format!("while flag:\n{guarded}"),
        "match mode:\n    case 1:\n        class Base:\n            def run(self): pass".into(),
        format!("{base}\nbroken ="),
    ] {
        let module = format!("class Outer:\n    class Item: pass\n{module}");
        let source = r#"from pkg.a import Base, Outer
from pkg.a import Base as Parent
import pkg.a
class Child(Base):
    def run(self): pass
class Qualified(pkg.a.Base):
    def run(self): pass
class Nested(Outer.Item): pass
def use(x: Parent) -> pkg.a.Base: pass
def nested(x: Outer.Item) -> Outer.Item: pass
"#;
        let mut inv = Inventory {
            full: true,
            ..Default::default()
        };
        for (path, content) in [
            ("pkg/a.py", module.as_str()),
            ("app.py", source),
            ("other.py", base),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Python".into(),
                content: content.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        if module.ends_with("broken =") {
            assert!(inv
                .failures
                .iter()
                .any(|d| d.file_path == "pkg/a.py" && d.code == "E_PARSE_ERROR"));
        } else {
            assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        }
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| edges.push(r));
        signature::resolve(&inv, &mut |r| edges.push(r));
        targets(&edges, "Nested", "EXTENDS", "pkg/a.py:class:Outer.Item");
        for kind in ["PARAM_TYPE", "RETURNS_TYPE"] {
            targets(&edges, "nested", kind, "pkg/a.py:class:Outer.Item");
        }
        for child in ["Child", "Qualified"] {
            for kind in ["EXTENDS", "INHERITS"] {
                targets(&edges, child, kind, "pkg/a.py:class:Base");
            }
            targets(
                &edges,
                &format!("{child}.run"),
                "OVERRIDES",
                "pkg/a.py:method:Base.run",
            );
        }
        for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
            targets(&edges, "use", kind, "pkg/a.py:class:Base");
        }
    }
}

#[test]
fn python_single_guarded_nested_class_is_visible_locally_and_through_imports() {
    let module = r#"if enabled:
    class Outer:
        if available:
            class Base:
                def run(self): pass
class Local(Outer.Base):
    def run(self): pass
"#;
    let client = r#"from a import Outer
class Child(Outer.Base):
    def run(self): pass
def use(x: Outer.Base) -> Outer.Base: pass
"#;
    let edges = fixture(
        true,
        &[
            ("a.py", "Python", module),
            ("client.py", "Python", client),
            ("other.py", "Python", "class Base: pass"),
        ],
    );
    for child in ["Local", "Child"] {
        targets(&edges, child, "EXTENDS", "a.py:class:Outer.Base");
        targets(
            &edges,
            &format!("{child}.run"),
            "OVERRIDES",
            "a.py:method:Outer.Base.run",
        );
    }
    for kind in ["PARAM_TYPE", "RETURNS_TYPE"] {
        targets(&edges, "use", kind, "a.py:class:Outer.Base");
    }
}

#[test]
fn python_imported_nested_types_keep_the_module_and_class_path() {
    let classes = r#"class Base:
    def run(self): pass
class Other:
    class Base:
        def run(self): pass
class Outer:
    class Base:
        def run(self): pass
    class Middle:
        class Base:
            def run(self): pass
"#;
    for (import, owner) in [
        ("from pkg.a import Outer", "Outer"),
        ("from .a import Outer as Alias", "Alias"),
        ("import pkg.a", "pkg.a.Outer"),
        ("import pkg.a as lib", "lib.Outer"),
        ("from pkg import a as lib", "lib.Outer"),
        ("from . import a", "a.Outer"),
    ] {
        let source = format!(
            r#"{import}
class Child({owner}.Base):
    def run(self): pass
class Deep({owner}.Middle.Base):
    def run(self): pass
def use(x: {owner}.Base) -> {owner}.Middle.Base: pass
"#
        );
        let inv = inventory(
            true,
            &[
                ("pkg/a.py", "Python", classes),
                ("pkg/client.py", "Python", &source),
                ("pkg/z.py", "Python", classes),
            ],
        );
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| edges.push(r));
        signature::resolve(&inv, &mut |r| edges.push(r));
        for (kind, caller, line) in [
            ("EXTENDS", "Child", 7),
            ("INHERITS", "Child", 7),
            ("OVERRIDES", "Child.run", 8),
            ("EXTENDS", "Deep", 10),
            ("INHERITS", "Deep", 10),
            ("OVERRIDES", "Deep.run", 11),
            ("PARAM_TYPE", "use", 7),
            ("RETURNS_TYPE", "use", 10),
        ] {
            let expected = &inv.files[0]
                .symbols
                .iter()
                .find(|s| s.relation_start() == line)
                .unwrap()
                .id;
            let ids: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == kind && r.from_id.ends_with(caller))
                .map(|r| &r.to_id)
                .collect();
            assert_eq!(ids, [expected], "{import}: {caller} {kind}");
        }
    }
}

#[test]
fn python_imported_nested_types_prefer_an_exported_class_to_a_submodule() {
    let owner = "class Outer:\n    class Base:\n        def run(self): pass";
    for import in ["from . import Outer", "from pkg import Outer"] {
        let source = format!("{import}\nclass Child(Outer.Base):\n    def run(self): pass");
        let edges = fixture(
            true,
            &[
                ("pkg/__init__.py", "Python", owner),
                (
                    "pkg/Outer.py",
                    "Python",
                    "class Base:\n    def run(self): pass",
                ),
                ("pkg/client.py", "Python", &source),
            ],
        );
        for kind in ["EXTENDS", "INHERITS"] {
            targets(&edges, "Child", kind, "pkg/__init__.py:class:Outer.Base");
        }
        targets(
            &edges,
            "Child.run",
            "OVERRIDES",
            "pkg/__init__.py:method:Outer.Base.run",
        );
    }
}

#[test]
fn python_imported_nested_types_reject_shadowed_or_missing_owners() {
    let source = r#"from a import Outer
class Child(Outer.Base):
    def run(self): pass
def use(x: Outer.Base) -> Outer.Base: pass
"#;
    for module in [
        "class Other:\n    class Base: pass",
        "class Outer:\n    class Base: pass\n    Base = factory()",
        "class Outer:\n    class Base: pass\nOuter = factory()",
        "class Outer:\n    if flag:\n        class Base: pass\n    else:\n        class Base: pass",
        "def hidden():\n    class Outer:\n        class Base: pass",
        "if flag:\n    class Outer:\n        class Base: pass\nelse:\n    class Outer:\n        class Base: pass",
    ] {
        let edges = fixture(
            true,
            &[
                ("a.py", "Python", module),
                ("client.py", "Python", source),
                ("other.py", "Python", "class Base:\n    def run(self): pass"),
            ],
        );
        assert!(
            !edges.iter().any(|r| matches!(
                r.kind.as_str(),
                "EXTENDS" | "INHERITS" | "OVERRIDES" | "PARAM_TYPE" | "RETURNS_TYPE" | "USES_TYPE"
            )),
            "{module}: {edges:?}"
        );
    }
}

#[test]
fn python_base_follows_visible_nested_class_instead_of_shadowed_import() {
    let other = "class Outer:\n    class Base:\n        def run(self): pass";
    for import in ["from foreign import Outer", "import foreign as Outer", ""] {
        let source = format!(
            r#"{import}
class Unrelated:
    class Base:
        def run(self): pass
class Outer:
    class Base:
        def run(self): pass
    class Middle:
        class Base: pass
        class Base:
            def run(self): pass
class Child(Outer.Base):
    def run(self): pass
@decorate
class Deep(Outer . Middle . Base):
    def run(self): pass
"#
        );
        let inv = inventory(
            true,
            &[
                ("client.py", "Python", &source),
                ("foreign.py", "Python", other),
            ],
        );
        let mut edges = Vec::new();
        super::super::resolve(&inv, &mut |r| edges.push(r));
        let target = |line| {
            &inv.files[0]
                .symbols
                .iter()
                .find(|s| s.relation_start() == line)
                .unwrap()
                .id
        };
        for (child, base) in [("Child", 6), ("Deep", 10)] {
            for (kind, from, to) in [
                ("EXTENDS", child.to_string(), target(base)),
                ("INHERITS", child.to_string(), target(base)),
                ("OVERRIDES", format!("{child}.run"), target(base + 1)),
            ] {
                let ids: Vec<_> = edges
                    .iter()
                    .filter(|r| r.kind == kind && r.from_id.ends_with(&from))
                    .map(|r| &r.to_id)
                    .collect();
                assert_eq!(ids, [to], "{import}: {from} {kind}");
            }
        }
    }
}

#[test]
fn python_nested_base_does_not_guess_a_hidden_or_ambiguous_member() {
    let source = r#"from foreign import Outer
class Base:
    def run(self): pass
class Outer:
    class Missing: pass
    class Inner:
        class Base: pass
        Base = factory()
    class Conditional:
        if flag:
            class Base: pass
        else:
            class Base: pass
class Absent(Outer.Missing.Base):
    def run(self): pass
class Rebound(Outer.Inner.Base):
    def run(self): pass
class Ambiguous(Outer.Conditional.Base):
    def run(self): pass
def hidden(Outer):
    class Hidden(Outer.Base): pass
class Unresolved(unknown.External): pass
"#;
    let edges = fixture(
        true,
        &[
            ("client.py", "Python", source),
            (
                "foreign.py",
                "Python",
                "class Outer:\n    class Base:\n        def run(self): pass",
            ),
        ],
    );
    for kind in ["EXTENDS", "INHERITS"] {
        targets(&edges, "Unresolved", kind, "external:type:External");
    }
    assert!(
        !edges.iter().any(
            |r| matches!(r.kind.as_str(), "EXTENDS" | "INHERITS" | "OVERRIDES")
                && ["Absent", "Rebound", "Ambiguous", "Hidden"]
                    .iter()
                    .any(|name| r.from_id.contains(name))
        ),
        "{edges:?}"
    );
}

#[test]
fn python_local_base_imports_are_isolated_between_scopes() {
    let base = "class Base:\n    def run(self): pass";
    for (left, right) in [("a", "z"), ("z", "a")] {
        let source = format!(
            r#"def first():
    from {left} import Base
    class Child(Base):
        from {right} import Base
        def run(self): pass
    def inner():
        class Captured(Base): pass
def other():
    from {right} import Base
    @decorate
    class Other(Base):
        def run(self): pass
class Unrelated(Base): pass
class Host:
    from {left} import Base
    class Nested(Base): pass
    class Container:
        class Invisible(Base): pass
    def method(self):
        class Hidden(Base): pass
"#
        );
        let files = [
            ("a.py", "Python", base),
            ("client.py", "Python", source.as_str()),
            ("z.py", "Python", base),
        ];
        let edges = fixture(true, &files);
        for kind in ["EXTENDS", "INHERITS"] {
            for child in ["Child", "Captured", "Nested"] {
                targets(&edges, child, kind, &format!("{left}.py:class:Base"));
            }
            targets(&edges, "Other", kind, &format!("{right}.py:class:Base"));
            for child in ["Unrelated", "Hidden", "Invisible"] {
                assert!(
                    !edges
                        .iter()
                        .any(|r| r.from_id.ends_with(child) && r.kind == kind),
                    "{edges:?}"
                );
            }
        }
        for (child, module) in [("Child.run", left), ("Other.run", right)] {
            targets(
                &edges,
                child,
                "OVERRIDES",
                &format!("{module}.py:method:Base.run"),
            );
        }
    }
}

#[test]
fn python_conditional_base_fallback_does_not_guess_a_supertype() {
    // Either branch can supply Base. A fallback assignment leaves no
    // unambiguous parent, even with just one workspace class named Base.
    for conditional in [
        "try:\n    from a import Base\nexcept ImportError:\n    Base = object",
        "if TYPE_CHECKING:\n    from a import Base\nelse:\n    Base = object",
    ] {
        let code = format!(
            "{conditional}
class Child(Base):
    def run(self): pass
def uncertain(x: Base) -> Base: pass
from a import Base
class Known(Base):
    def run(self): pass
def restored(x: Base) -> Base: pass"
        );
        let edges = fixture(
            true,
            &[
                ("a.py", "Python", "class Base:\n    def run(self): pass"),
                ("caller.py", "Python", &code),
            ],
        );
        for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
            assert!(
                !edges
                    .iter()
                    .any(|r| r.kind == kind && r.from_id.ends_with("uncertain")),
                "{edges:?}"
            );
            targets(&edges, "restored", kind, "a.py:class:Base");
        }
        for kind in ["EXTENDS", "INHERITS", "OVERRIDES"] {
            assert!(
                !edges
                    .iter()
                    .any(|r| r.kind == kind && r.from_id.contains("Child")),
                "{edges:?}"
            );
            targets(
                &edges,
                if kind == "OVERRIDES" {
                    "Known.run"
                } else {
                    "Known"
                },
                kind,
                "a.py",
            );
        }
    }
}

#[test]
fn python_local_import_does_not_change_unrelated_headers() {
    let edges=fixture(true,&[
        ("backup.py","Python","class Base: pass"),
        ("local.py","Python","class Base: pass\nclass Child(Base): pass\ndef use(arg: Base): pass\ndef unrelated():\n    from backup import Base\n"),
    ]);
    targets(&edges, "Child", "EXTENDS", "local.py:class:Base");
    targets(&edges, "use", "PARAM_TYPE", "local.py:class:Base");
}

#[test]
fn computed_commonjs_require_can_return_a_class() {
    let edges=fixture(true,&[
        ("Item.ts","TypeScript","class Item { static load() {} }\nmodule.exports = Item;"),
        ("user.ts","TypeScript","const path = require('path');\nconst Item = require(path.join(__dirname, 'Item'));\nexport function run() { Item.load(); }"),
    ]);
    targets(&edges, "run", "CALLS", "Item.ts:method:Item.load");
}

// Vary both the order of the inventory and the path sort order used by
// later resolution passes. Keep the filenames themselves stable for imports.
fn both_orders(files: &[(&str, &str, &str)], mut check: impl FnMut(&[(&str, &str, &str)])) {
    for (first, second) in [("a", "z"), ("z", "a")] {
        let a = format!("{first}/{}", files[0].0);
        let b = format!("{second}/{}", files[1].0);
        let mut ordered = files.to_vec();
        ordered[0].0 = &a;
        ordered[1].0 = &b;
        ordered.sort_by_key(|f| f.0);
        check(&ordered);
    }
}

#[test]
fn java_qualified_constructors_follow_the_owner_path() {
    both_orders(
        &[
            (
                "Group.java",
                "Java",
                "package good; public class Group { public static class Item<T> { public Item(){} } }",
            ),
            (
                "Other.java",
                "Java",
                "package other; class Group { static class Item {} }",
            ),
            ("Item.java", "Java", "package app; class Item {}"),
            (
                "Use.java",
                "Java",
                r#"package app;
import good.Group;
class Use {
    void nested() { new Group.Item(); } void neighbor() {}
    void spaced() { new Group . Item<String>(); }
    void absolute() { new other.Group.Item(); }
    void missing() { new missing.Group.Item(); }
    void unrelated() {
        String ignored = "new Group.Item()";
        /* new other.Group.Item(); */
        Group.Item();
    }
}"#,
            ),
        ],
        |files| {
            for full in [false, true] {
                let edges = fixture(full, files);
                let mut hits = Vec::new();
                for edge in edges
                    .iter()
                    .filter(|e| e.kind == "CONSTRUCTS" && e.from_id.contains("Use.java:"))
                {
                    assert_eq!(edge.resolution, "import_resolved");
                    let caller = edge.from_id.rsplit('.').next().unwrap();
                    let target = edge.to_id.rsplit('/').next().unwrap();
                    if full {
                        let site = &edge.evidence[0];
                        assert_eq!(site.kind, "call_site");
                        assert_eq!(site.file_path, "Use.java");
                        let (line, text) = match caller {
                            "nested" => (4, "Group.Item"),
                            "spaced" => (5, "Group . Item"),
                            "absolute" => (6, "other.Group.Item"),
                            _ => panic!("unexpected constructor {edge:?}"),
                        };
                        assert_eq!(site.start_line, line);
                        assert_eq!(site.detail, text);
                    }
                    hits.push((caller, target));
                }
                hits.sort_unstable();
                assert_eq!(hits, [
                    ("absolute", "Other.java:class:Group.Item"),
                    ("nested", "Group.java:class:Group.Item"),
                    ("spaced", "Group.java:class:Group.Item"),
                ]);
            }
        },
    );
}

#[test]
fn csharp_qualified_types_resolve_fsharp_namespaces() {
    let item = (
        "Item.fs",
        "F#",
        "namespace Lib
(*
namespace Ignored
*)
type Item = { Value: int }
namespace More
type Extra = { Value: int }
module Nested =
    type Special = { Value: int }",
    );
    let client = (
        "Client.cs",
        "C#",
        "class Client {
        void Run(Lib.Item x) {}
        void Wrong(Elsewhere.Item x) {}
        void Nested(More.Nested.Special x) {}
        void Missing(More.Special x) {}
        void Extra(global::More.Extra x) {}
    }",
    );
    both_orders(&[item, client], |files| {
        let edges = fixture(true, files);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&edges, "Client.Run", kind, "Item.fs:type:Item");
            targets(&edges, "Client.Nested", kind, "Item.fs:type:Special");
            targets(&edges, "Client.Extra", kind, "Item.fs:type:Extra");
            for method in ["Client.Wrong", "Client.Missing"] {
                assert!(
                    !edges
                        .iter()
                        .any(|r| r.from_id.ends_with(method) && r.kind == kind),
                    "{edges:?}"
                );
            }
        }
    });
    let other = ("Other.cs", "C#", "namespace Other { class Item {} }");
    let consumer = (
        "Consumer.cs",
        "C#",
        "using Lib; class Consumer {
        void Run(Item x) {}
        void Global(global::Lib.Item x) {}
        void Local(Other.Item x) {}
    }",
    );
    both_orders(&[item, other, consumer], |files| {
        let edges = fixture(true, files);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&edges, "Consumer.Run", kind, "Item.fs:type:Item");
            targets(&edges, "Consumer.Global", kind, "Item.fs:type:Item");
            targets(&edges, "Consumer.Local", kind, "Other.cs:class:Item");
        }
    });
}

#[test]
fn csharp_relative_using_prefers_enclosing_fsharp_namespace() {
    let local = (
        "Local.fs",
        "F#",
        "namespace App.Lib\ntype Item = { Value: int }",
    );
    let global = ("Global.cs", "C#", "namespace Lib { class Item {} }");
    let consumer = (
        "Consumer.cs",
        "C#",
        "namespace App {
        using Lib;
        class Consumer {
            void Run(Item x) {}
            void Global(global::Lib.Item x) {}
        }
    }",
    );
    both_orders(&[local, global, consumer], |files| {
        let edges = fixture(true, files);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&edges, "Consumer.Run", kind, "Local.fs:type:Item");
            targets(&edges, "Consumer.Global", kind, "Global.cs:class:Item");
        }
    });
}

#[test]
fn csharp_qualified_type_beats_open_namespace() {
    both_orders(&[
        ("Bad.cs","C#","namespace Bad { class Item {} }"),
        ("Client.cs","C#","using Bad; namespace Good { class Item {} } class Client { void Run(Good.Item x) {} }"),
    ], |files| {
        let edges = fixture(true, files);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&edges, "Client.Run", kind, "Client.cs");
        }
    });
}

#[test]
fn csharp_global_type_beats_open_namespace() {
    both_orders(
        &[
            ("Good.cs", "C#", "namespace Good { class Item {} }"),
            (
                "Client.cs",
                "C#",
                "using Good; class Item {} class Client { void Run(Item x) {} }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            for kind in ["PARAM_TYPE", "USES_TYPE"] {
                targets(&edges, "Client.Run", kind, "Client.cs");
            }
        },
    );
}

#[test]
fn java_qualified_nested_types_precede_imports() {
    let local = fixture(
        true,
        &[(
            "Outer.java",
            "Java",
            "import java.util.*;
         class Outer { static class Group { static class Item {} } void run(Group.Item x) {} }
         class Outside { void missing(Group.Item x) {} }",
        )],
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(
            &local,
            "Outer.run",
            kind,
            "Outer.java:class:Outer.Group.Item",
        );
        assert!(!local
            .iter()
            .any(|r| r.kind == kind && r.from_id.ends_with("Outside.missing")));
    }
    for import in [
        "import lib.*;",
        "import lib.Group;",
        "import static lib.Factory.Group;",
    ] {
        let source = format!(
            r#"package app; {import}
class Outer {{
    static class Group {{ static class Item {{ void ping() {{}} }} }}
    static class Nested {{
        Group.Item run(Group.Item x) {{ x.ping(); return x; }}
    }}
    static class Child extends Group.Item {{}}
}}
class Sibling {{ void other(Group.Item x) {{}} }}"#
        );
        let imported = if import.contains("static") {
            "package lib; public class Factory { public static class Group { public static class Item { public void ping() {} } } }"
        } else {
            "package lib; public class Group { public static class Item { public void ping() {} } }"
        };
        both_orders(
            &[
                ("Outer.java", "Java", &source),
                ("Library.java", "Java", imported),
            ],
            |files| {
                let edges = fixture(true, files);
                targets(
                    &edges,
                    "Outer.Nested.run",
                    "CALLS",
                    "Outer.java:method:Outer.Group.Item.ping",
                );
                for kind in ["PARAM_TYPE", "USES_TYPE", "RETURNS_TYPE"] {
                    targets(
                        &edges,
                        "Outer.Nested.run",
                        kind,
                        "Outer.java:class:Outer.Group.Item",
                    );
                }
                for kind in ["EXTENDS", "INHERITS"] {
                    targets(
                        &edges,
                        "Outer.Child",
                        kind,
                        "Outer.java:class:Outer.Group.Item",
                    );
                }
                for kind in ["PARAM_TYPE", "USES_TYPE"] {
                    let target = if import.contains("static") {
                        "Library.java:class:Factory.Group.Item"
                    } else {
                        "Library.java:class:Group.Item"
                    };
                    targets(&edges, "Sibling.other", kind, target);
                }
            },
        );
    }
}

#[test]
fn swift_qualified_nested_types_precede_imports() {
    let source = r#"import Lib
struct Outer {
    struct Group { struct Item {} }
    struct Nested {
        func run(_ x: Group.Item) -> Group.Item { x }
    }
}
func other(_ x: Group.Item) {}"#;
    both_orders(
        &[
            ("Sources/App/Outer.swift", "Swift", source),
            (
                "Sources/Lib/Group.swift",
                "Swift",
                "struct Group { struct Item {} }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            for kind in ["PARAM_TYPE", "USES_TYPE", "RETURNS_TYPE"] {
                targets(
                    &edges,
                    "Outer.Nested.run",
                    kind,
                    "Outer.swift:struct:Outer.Group.Item",
                );
            }
            for kind in ["PARAM_TYPE", "USES_TYPE"] {
                targets(&edges, "other", kind, "Group.swift:struct:Group.Item");
            }
        },
    );
}

#[test]
fn csharp_qualified_nested_types_precede_namespace_and_import_candidates() {
    let local = fixture(
        true,
        &[(
            "Outer.cs",
            "C#",
            "class Outer { class Group { public class Item {} } void Run(Group.Item x) {} }",
        )],
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&local, "Outer.Run", kind, "Outer.cs:class:Outer.Group.Item");
    }

    both_orders(
        &[
            (
                "Global.cs",
                "C#",
                "namespace Group { public class Item {} }",
            ),
            (
                "Imported.cs",
                "C#",
                "namespace Lib.Group { public class Item {} }",
            ),
            (
                "Outer.cs",
                "C#",
                "namespace App { using Lib; class Outer {
            class Group { public class Item {} }
            class Nested { Group.Item Run(Group.Item x) { return x; } }
            void Absolute(global::Group.Item x) {}
        } class Sibling { void Other(Group.Item x) {} } }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            for kind in ["PARAM_TYPE", "USES_TYPE", "RETURNS_TYPE"] {
                targets(
                    &edges,
                    "Outer.Nested.Run",
                    kind,
                    "Outer.cs:class:Outer.Group.Item",
                );
            }
            for kind in ["PARAM_TYPE", "USES_TYPE"] {
                targets(&edges, "Outer.Absolute", kind, "Global.cs:class:Item");
                targets(&edges, "Sibling.Other", kind, "Imported.cs:class:Item");
            }
        },
    );
}

#[test]
fn import_resolution_keeps_qualified_and_nested_owners() {
    both_orders(&[
        ("Item.cs","C#","namespace Good { class Item { public void Ping() {} } }"),
        ("Outer.cs","C#","using Good; class Outer { class Item { public void Ping(){} } void Run(Item x) { x.Ping(); } }"),
    ], |files| {
        let edges = fixture(true, files);
        for kind in ["PARAM_TYPE", "CALLS"] {
            targets(&edges, "Outer.Run", kind, "Outer.cs");
        }
    });
    both_orders(
        &[
            (
                "Bad.php",
                "PHP",
                "<?php\nnamespace Bad;\nclass Item { static function ping() {} }",
            ),
            (
                "App.php",
                "PHP",
                r"<?php
namespace Good;
class Item { static function ping() {} }
namespace App;
use Bad\Item;
function run() { \Good\Item::ping(); }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "run", "CALLS", "App.php");
        },
    );
}

#[test]
fn imported_static_overload_uses_factory_return_type() {
    both_orders(&[
        ("Events.java","Java","package good; class Events { static void send(String x) {} static void send(Item x) {} }"),
        ("Events.java","Java","package bad; class Events { static void send(Item x) {} }"),
        ("consumer/Demo.java","Java","package good; class Demo { Item build(){ return null; } void run(){ Events.send(build()); } }"),
    ], |files| {
        let inv = inventory(true,files);
        let expected = inv.files.iter().find(|f| f.content.starts_with(b"package good; class Events")).unwrap()
            .symbols
            .iter()
            .find(|s| s.name == "send" && s.signature.contains("Item"))
            .unwrap();
        let mut targets = HashSet::new();
        super::super::resolve(&inv, &mut |r| {
            if r.from_id.ends_with("Demo.run") && r.kind == "CALLS" && r.to_id.contains("Events.send") {
                targets.insert(r.to_id);
            }
        });
        assert_eq!(targets, HashSet::from([expected.id.clone()]));
    });
}

#[test]
fn csharp_partial_declarations_share_type_and_member_owners() {
    for (local, other) in [("a.cs", "z.cs"), ("z.cs", "a.cs")] {
        let mut files = [
            (
                local,
                "C#",
                "namespace N { partial class Item { void Run(Item x) { x.Ping(); } } }",
            ),
            (
                other,
                "C#",
                "namespace N { partial class Item { public void Ping() {} } }",
            ),
            (
                "consumer.cs",
                "C#",
                "using N; class Client { void Use(Item x) { x.Ping(); } }",
            ),
            (
                "decoy.cs",
                "C#",
                "namespace Other { class Item { public void Ping() {} } }",
            ),
        ];
        files.sort_by_key(|f| f.0);
        let edges = fixture(true, &files);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&edges, "Item.Run", kind, local);
            targets(&edges, "Client.Use", kind, "a.cs");
        }
        for source in ["Item.Run", "Client.Use"] {
            targets(&edges, source, "CALLS", other);
        }
    }
}

#[test]
fn csharp_namespace_declarations_and_imports_follow_lexical_order() {
    for (client, expected) in [
        ("namespace A { namespace B { class Client { void Run(Item x) { x.Ping(); } } } }", "A.cs"),
        ("namespace A.B { class Client { void Run(Item x) { x.Ping(); } } }", "A.cs"),
        ("namespace A.B; class Client { void Run(Item x) { x.Ping(); } }", "A.cs"),
        ("namespace A { namespace B { using Inner; class Client { void Run(Item x) { x.Ping(); } } } }", "Inner.cs"),
        ("namespace C { using Inner; namespace B { class Client { void Run(Item x) { x.Ping(); } } } }", "Inner.cs"),
        ("namespace C { using Inner; } namespace C { class Client { void Run(Item x) { x.Ping(); } } }", "Other.cs"),
    ] {
        both_orders(&[
            ("A.cs", "C#", "namespace A { class Item { public void Ping() {} } }"),
            ("Other.cs", "C#", "namespace Other { class Item { public void Ping() {} } }"),
            ("Inner.cs", "C#", "namespace Inner { class Item { public void Ping() {} } }"),
            ("Client.cs", "C#", &format!("using Other; {client}")),
        ], |files| {
            let edges = fixture(true, files);
            for kind in ["PARAM_TYPE", "USES_TYPE", "CALLS"] {
                targets(&edges, "Client.Run", kind, expected);
            }
        });
    }
}

#[test]
fn csharp_parent_types_own_bases_and_constructors() {
    for (here, other) in [("a.cs", "z.cs"), ("z.cs", "a.cs")] {
        let mut files = [
            (here, "C#", "using Other; namespace A { class Item {} namespace B { class Client : Item { void Run(Item x) { new Item(); } } } }"),
            (other, "C#", "namespace Other { class Item {} }"),
        ];
        files.sort_by_key(|f| f.0);
        let edges = fixture(true, &files);
        targets(&edges, "Client", "EXTENDS", here);
        for kind in ["USES_TYPE", "PARAM_TYPE", "CONSTRUCTS"] {
            targets(&edges, "Client.Run", kind, here);
        }
        targets(&fixture(false, &files), "Client.Run", "CONSTRUCTS", here);
    }
}

#[test]
fn csharp_equal_priority_imports_do_not_collapse_distinct_partial_types() {
    both_orders(
        &[
            ("Left.cs", "C#", "namespace Left { partial class Item {} }"),
            (
                "Right.cs",
                "C#",
                "namespace Right { partial class Item {} }",
            ),
            (
                "Client.cs",
                "C#",
                "using Left; using Right; namespace App { class Client { void Run(Item x) {} } }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            assert!(
                !edges.iter().any(|r| r.from_id.ends_with("Client.Run")
                    && matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE")),
                "{edges:?}"
            );
        },
    );
}

#[test]
fn csharp_unique_partial_type_keeps_static_calls_without_explicit_using() {
    both_orders(
        &[
            (
                "Extra.cs",
                "C#",
                "namespace Lib { static partial class Item {} }",
            ),
            (
                "Methods.cs",
                "C#",
                "namespace Lib { static partial class Item { public static void Ping() {} } }",
            ),
            (
                "Client.cs",
                "C#",
                "namespace App { class Client { void Run() { Item.Ping(); } } }",
            ),
        ],
        |files| targets(&fixture(true, files), "Client.Run", "CALLS", "Methods.cs"),
    );
}

#[test]
fn csharp_method_types_follow_each_occurrence() {
    both_orders(
        &[
            ("A.cs", "C#", "namespace A { class Item {} }"),
            (
                "B.cs",
                "C#",
                "namespace B {
                class Item {}
                class Client {
                    A.Item Run(B.Item x) { return null; }
                    Item Local(A.Item x) { return null; }
                    A.Item Remote(Item x) { return null; }
                    void Mix(A.Item x, B.Item y, Item z, A.Item w) {}
                    void Only(B.Item x, Item y) {}
                }
            }",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            let check = |source: &str, kind: &str, expected: &[&str]| {
                let mut actual: Vec<_> = edges
                    .iter()
                    .filter(|r| r.from_id.ends_with(source) && r.kind == kind)
                    .map(|r| {
                        r.to_id
                            .split('/')
                            .next_back()
                            .unwrap()
                            .split(':')
                            .next()
                            .unwrap()
                    })
                    .collect();
                actual.sort_unstable();
                assert_eq!(actual, expected, "{source} {kind}");
            };
            for (source, parameter, result) in [
                ("Client.Run", "B.cs", "A.cs"),
                ("Client.Local", "A.cs", "B.cs"),
                ("Client.Remote", "B.cs", "A.cs"),
            ] {
                check(source, "PARAM_TYPE", &[parameter]);
                check(source, "RETURNS_TYPE", &[result]);
                check(source, "USES_TYPE", &["A.cs", "B.cs"]);
            }
            for kind in ["PARAM_TYPE", "USES_TYPE"] {
                check("Client.Mix", kind, &["A.cs", "B.cs"]);
                check("Client.Only", kind, &["B.cs"]);
            }
        },
    );
}

#[test]
fn csharp_relative_using_follows_the_declaring_namespace() {
    for (scope, target) in [
        ("namespace A { using B; CLIENT }", "Local.cs"),
        (
            "namespace A { using B; namespace C { CLIENT } }",
            "Local.cs",
        ),
        ("namespace A.C.D { using B; CLIENT }", "Local.cs"),
        ("namespace A { using global::B; CLIENT }", "Global.cs"),
        ("using B; namespace A { CLIENT }", "Global.cs"),
    ] {
        let client = scope.replace(
            "CLIENT",
            "class Client : Item { void Run(Item x) { x.Ping(); new Item(); } }",
        );
        both_orders(
            &[
                (
                    "Local.cs",
                    "C#",
                    "namespace A.B { class Item { public void Ping() {} } }",
                ),
                (
                    "Global.cs",
                    "C#",
                    "namespace B { class Item { public void Ping() {} } }",
                ),
                ("Client.cs", "C#", &client),
            ],
            |files| {
                let edges = fixture(true, files);
                targets(&edges, "Client", "EXTENDS", target);
                targets(&edges, "Client.cs", "IMPORTS", target);
                for kind in ["USES_TYPE", "PARAM_TYPE", "CALLS", "CONSTRUCTS"] {
                    targets(&edges, "Client.Run", kind, target);
                }
                targets(&fixture(false, files), "Client.Run", "CONSTRUCTS", target);
            },
        );
    }
}

#[test]
fn csharp_imports_keep_source_spelling_across_namespace_scopes() {
    let client = "namespace A { using B; using global::B; using global::Missing; class X {} }
                  namespace C { using B; class Y {} }";
    for full in [false, true] {
        let edges = fixture(
            full,
            &[
                ("A.cs", "C#", "namespace A.B { class One {} }"),
                ("C.cs", "C#", "namespace C.B { class Two {} }"),
                ("Root.cs", "C#", "namespace B { class Three {} }"),
                ("Client.cs", "C#", client),
                ("Plain.cs", "C#", "using Missing; class Plain {}"),
            ],
        );
        assert!(edges.iter().any(|r| {
            r.kind == "IMPORTS"
                && r.from_id == "file:Plain.cs"
                && r.to_id == "external:import:Missing"
                && r.evidence[0].detail == "Missing"
        }));
        let mut imports: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "IMPORTS" && r.from_id == "file:Client.cs")
            .map(|r| (r.to_id.as_str(), r.evidence[0].detail.as_str()))
            .collect();
        imports.sort_unstable();
        assert_eq!(
            imports,
            [
                ("external:import:Missing", "global::Missing"),
                ("file:A.cs", "B"),
                ("file:C.cs", "B"),
                ("file:Root.cs", "global::B"),
            ]
        );
    }
}

#[test]
fn csharp_using_and_global_qualification_can_differ_in_one_file() {
    both_orders(
        &[
            (
                "Client.cs",
                "C#",
                "namespace A.B { class Item {} }
            namespace A { using B; class Client { global::B.Item Run(Item x) { return null; } } }",
            ),
            ("Other.cs", "C#", "namespace B { class Item {} }"),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "Client.Run", "PARAM_TYPE", "Client.cs");
            targets(&edges, "Client.Run", "RETURNS_TYPE", "Other.cs");
        },
    );
}

#[test]
fn csharp_relative_using_miss_does_not_probe_global_namesake() {
    both_orders(
        &[
            (
                "Client.cs",
                "C#",
                "namespace A.B { class Unrelated {} }
             namespace A { using B; class Client { void Run(Item x) {} } }",
            ),
            ("Other.cs", "C#", "namespace B { class Item {} }"),
        ],
        |files| {
            let edges = fixture(true, files);
            assert!(
                !edges.iter().any(|r| r.from_id.ends_with("Client.Run")
                    && matches!(r.kind.as_str(), "USES_TYPE" | "PARAM_TYPE")),
                "{edges:?}"
            );
        },
    );
}

#[test]
fn renamed_constructor_uses_exported_member_before_name_lookup() {
    for full in [false, true] {
        let edges = fixture(full, &[
            ("good.ts","TypeScript","export class Widget {}"),
            ("other.ts","TypeScript","export class Widget {}\nexport class Alias {}"),
            ("consumer.ts","TypeScript","import { Widget as Alias } from './good';\nfunction run() { return new Alias(); }"),
        ]);
        targets(&edges, "run", "CONSTRUCTS", "good.ts:class:Widget");
    }
}

#[test]
fn php_alias_wins_over_a_same_namespace_type() {
    for full in [false, true] {
        for (good, other) in [("A.php", "Z.php"), ("Z.php", "A.php")] {
            let mut files = [
                (
                    good,
                    "PHP",
                    "<?php namespace Good; class Item { function hit() {} } class Extra {}",
                ),
                (
                    other,
                    "PHP",
                    "<?php namespace App; class Entity { function hit() {} } class Extra {}",
                ),
                (
                    "Consumer.php",
                    "PHP",
                    r"<?php namespace App; use Good\Item as Entity, Good\Extra; class Child extends Entity {} function run(Entity $x): Entity { $x->hit(); return new Entity(); }
function second(Extra $x) {}",
                ),
            ];
            files.sort_by_key(|f| f.0);
            let edges = fixture(full, &files);
            targets(&edges, "Consumer.php", "IMPORTS", good);
            targets(&edges, "run", "CONSTRUCTS", good);
            if full {
                for kind in ["PARAM_TYPE", "RETURNS_TYPE", "CALLS"] {
                    targets(&edges, "run", kind, good);
                }
                targets(&edges, "second", "PARAM_TYPE", good);
                targets(&edges, "Child", "INHERITS", good);
            }
        }
    }
}

#[test]
fn php_qualified_names_expand_namespace_imports() {
    for import in [r"Good\Tools", r"Good\More as Tools"] {
        let code = format!(
            r"<?php namespace Client; use {import}; function run() {{ Tools\Item::ping(); }}"
        );
        let ns = import.split_whitespace().next().unwrap();
        let definition =
            format!("<?php namespace {ns}; class Item {{ static function ping() {{}} }}");
        let edges = fixture(
            true,
            &[
                ("Good.php", "PHP", &definition),
                (
                    "Other.php",
                    "PHP",
                    r"<?php namespace Client\Tools; class Item { static function ping() {} }",
                ),
                ("Client.php", "PHP", &code),
            ],
        );
        targets(&edges, "run", "CALLS", "Good.php");
    }
}

#[test]
fn php_non_type_imports_are_preserved_without_shadowing_types() {
    for full in [false, true] {
        let edges = fixture(
            full,
            &[
                (
                    "Client.php",
                    "PHP",
                    r"<?php namespace Client; use function Good\helper as Entity, Good\other; use const Good\X; function run(Entity $x) {}",
                ),
                (
                    "Entity.php",
                    "PHP",
                    "<?php namespace Client; class Entity {}",
                ),
            ],
        );
        let imports: Vec<_> = edges.iter().filter(|r| r.kind == "IMPORTS").collect();
        assert_eq!(imports.len(), 3, "{imports:?}");
        if full {
            targets(&edges, "run", "PARAM_TYPE", "Entity.php");
        }
    }
}

#[test]
fn php_inferred_receivers_keep_constructor_and_annotation_paths() {
    for (caller, other) in [("a.php", "z.php"), ("z.php", "a.php")] {
        let mut files = [
            (
                caller,
                "PHP",
                r"<?php
                namespace Good;
                class Item { function ping() {} }
                namespace Client;
                use Good as Tools;
                function local() { $x = new \Good\Item(); $x->ping(); }
                function alias() { $x = new Tools\Item; $x->ping(); }
                function chain() { (new \Good\Item())->ping(); }
                function parameter(\Good\Item $x) { $x->ping(); }
                function unqualified() { $x = new Item(); $x->ping(); }
                function absent() { $x = new \Missing\Item(); $x->ping(); }
                class Service {
                    private \Good\Item $item;
                    function property() { $this->item->ping(); }
                    function build(): \Good\Item { return new \Good\Item(); }
                    function factory() { $x = $this->build(); $x->ping(); }
                    /** @return \Good\Item */
                    function make() { return new \Good\Item(); }
                    function documented() { $x = $this->make(); $x->ping(); }
                    /** @var \Good\Item */
                    private $entry;
                    function field() { $this->entry->ping(); }
                }
            ",
            ),
            (
                other,
                "PHP",
                r"<?php namespace Client; class Item { function ping() {} }",
            ),
        ];
        files.sort_by_key(|f| f.0);
        for full in [false, true] {
            let edges = fixture(full, &files);
            for name in ["local", "chain", "alias"] {
                targets(&edges, name, "CONSTRUCTS", caller);
            }
            targets(&edges, "unqualified", "CONSTRUCTS", other);
            assert!(!edges.iter().any(|r| r.from_id.ends_with("absent")
                && matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS")));
            if full {
                for name in [
                    "local",
                    "alias",
                    "chain",
                    "parameter",
                    "Service.property",
                    "Service.field",
                ] {
                    targets(&edges, name, "CALLS", caller);
                }
                for name in ["Service.factory", "Service.documented"] {
                    targets(&edges, name, "CALLS", caller);
                    assert!(
                        edges
                            .iter()
                            .any(|r| r.from_id.ends_with(name) && r.to_id.ends_with("Item.ping")),
                        "{name}"
                    );
                }
                targets(&edges, "unqualified", "CALLS", other);
            }
        }
    }
}

#[test]
fn php_qualified_types_bypass_leaf_aliases() {
    for (good, other) in [("a.php", "z.php"), ("z.php", "a.php")] {
        for (caller, decl, spelling) in [
            ("namespace Client;", "namespace Client;", r"namespace\Item"),
            ("", "", r"namespace\Item"),
            ("namespace Client;", r"namespace Client\Sub;", r"Sub\Item"),
            ("namespace Client;", "namespace Target;", r"\Target\Item"),
            ("namespace Client;", "", r"\Item"),
            (
                r"namespace Client; use Target as Sub;",
                "namespace Target;",
                r"Sub\Item",
            ),
        ] {
            let consumer = format!(
                r"<?php {caller}
                use Other\Different as Item;
                class Child extends {spelling} {{ static function ping() {{}} }}
                function run({spelling} $x): {spelling} {{
                    {spelling}::ping();
                    return new {spelling}();
                }}
                class Bare extends Item {{}}
                function plain() {{ return new Item(); }}
                function both() {{ new Item(); new {spelling}(); }}
                function missing() {{ new Missing\Item(); }}"
            );
            let chosen = format!("<?php {decl} class Item {{ static function ping() {{}} }}");
            let mut files = [
                (good, "PHP", chosen.as_str()),
                (
                    other,
                    "PHP",
                    r"<?php namespace Other; class Different { static function ping() {} }",
                ),
                ("consumer.php", "PHP", consumer.as_str()),
            ];
            files.sort_by_key(|f| f.0);
            for full in [true, false] {
                let edges = fixture(full, &files);
                if full {
                    for child in ["EXTENDS", "INHERITS"] {
                        targets(&edges, "Child", child, good);
                        targets(&edges, "Bare", child, other);
                    }
                    targets(&edges, "Child.ping", "OVERRIDES", good);
                    for kind in ["CALLS", "PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
                        targets(&edges, "run", kind, good);
                    }
                }
                targets(&edges, "run", "CONSTRUCTS", good);
                targets(&edges, "plain", "CONSTRUCTS", other);
                for path in [good, other] {
                    assert!(edges.iter().any(|r| r.from_id.ends_with("both")
                        && r.kind == "CONSTRUCTS"
                        && r.to_id.contains(path)));
                }
                assert!(!edges
                    .iter()
                    .any(|r| r.from_id.ends_with("missing") && r.kind == "CONSTRUCTS"));
            }
        }
    }
}

#[test]
fn php_case_insensitive_types_share_imports_and_qualified_references() {
    for full in [false, true] {
        let edges = fixture(
            full,
            &[(
                "both.php",
                "PHP",
                r"<?php namespace Good { class Item {} } namespace Client { use good\Item; function run() { new Item(); } }",
            )],
        );
        targets(&edges, "run", "CONSTRUCTS", "both.php");
        for (directive, spelling) in [
            (r"use gOOD\iTEM;", "item"),
            (r"use gOOD\iTEM as Entry;", "eNtRy"),
            (r"use gOOD as Prefix;", r"pRefix\iTeM"),
            ("", r"\GOOD\item"),
            ("", r"NaMeSpAcE\ITEM"),
            ("", "item"),
        ] {
            let namespace = if directive.is_empty() && !spelling.starts_with('\\') {
                "gOoD"
            } else {
                "Client"
            };
            let code = format!(
                r"<?php namespace {namespace}; {directive}
class Child extends {spelling} {{}}
function run({spelling} $x): {spelling} {{
  {spelling}::ping();
  return new {spelling}();
}}"
            );
            both_orders(
                &[
                    (
                        "Chosen.php",
                        "PHP",
                        "<?php namespace Good; class Item { static function ping() {} }",
                    ),
                    (
                        "Other.php",
                        "PHP",
                        "<?php namespace Other; class item { static function ping() {} }",
                    ),
                    ("Caller.php", "PHP", &code),
                ],
                |files| {
                    let edges = fixture(full, files);
                    targets(&edges, "run", "CONSTRUCTS", "Chosen.php");
                    if directive.contains('\\') {
                        targets(&edges, "Caller.php", "IMPORTS", "Chosen.php");
                    }
                    if full {
                        for kind in ["USES_TYPE", "PARAM_TYPE", "RETURNS_TYPE", "CALLS"] {
                            targets(&edges, "run", kind, "Chosen.php");
                        }
                        for kind in ["EXTENDS", "INHERITS"] {
                            targets(&edges, "Child", kind, "Chosen.php");
                        }
                    }
                },
            );
        }
    }
}

#[test]
fn php_folded_names_do_not_choose_among_collisions() {
    for (namespace, directive, spelling) in [
        ("gOOD", r"use Good\Item;", "Item"),
        ("gOOD", r"use Good\{Item};", "Item"),
        (
            "Other",
            r"use Good\{Item as Entry, Different as entry};",
            "Entry",
        ),
        ("gOOD", "", r"\Good\Item"),
        (
            "Other",
            r"use Good\Item as Entry, Other\ITEM as entry;",
            "Entry",
        ),
        (
            "Other",
            r"use Good as Prefix, Other as prefix;",
            r"Prefix\Item",
        ),
    ] {
        let code = format!(
            r"<?php namespace Client; {directive}
class Child extends {spelling} {{}}
function run({spelling} $x): {spelling} {{ new {spelling}; return new {spelling}(); }}"
        );
        let duplicate = format!("<?php namespace {namespace}; class ITEM {{}}");
        both_orders(
            &[
                ("First.php", "PHP", "<?php namespace Good; class Item {}"),
                ("Second.php", "PHP", &duplicate),
                ("Caller.php", "PHP", &code),
            ],
            |files| {
                for full in [true, false] {
                    let edges = fixture(full, files);
                    assert!(
                        !edges.iter().any(|e| (e.from_id.ends_with("run")
                            || e.from_id.ends_with("Child"))
                            && matches!(
                                e.kind.as_str(),
                                "CONSTRUCTS"
                                    | "PARAM_TYPE"
                                    | "RETURNS_TYPE"
                                    | "USES_TYPE"
                                    | "EXTENDS"
                                    | "INHERITS"
                            )
                            && (e.to_id.contains("First.php") || e.to_id.contains("Second.php"))),
                        "{code}: {edges:?}"
                    );
                }
            },
        );
    }
}

#[test]
fn php_case_insensitive_aliases_apply_to_interfaces_and_traits() {
    both_orders(
        &[
            (
                "Chosen.php",
                "PHP",
                "<?php namespace Good; trait Helper {} interface Api {}",
            ),
            (
                "Other.php",
                "PHP",
                "<?php namespace Other; trait fEAture {} interface acCEss {}",
            ),
            (
                "Caller.php",
                "PHP",
                r"<?php namespace Client;
use good\HELPER as Feature, GOOD\aPi as Access;
class Child implements acCEss {
    use fEAture;
}",
            ),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "Child", "INHERITS", "Chosen.php");
            targets(&edges, "Child", "IMPLEMENTS", "Chosen.php");
        },
    );
}

#[test]
fn php_case_insensitive_type_alias_does_not_capture_a_function_call() {
    for full in [false, true] {
        let edges = fixture(
            full,
            &[
                ("Chosen.php", "PHP", "<?php namespace Good; class Item {}"),
                (
                    "Caller.php",
                    "PHP",
                    r"<?php namespace Client;
use good\ITEM as Entry;
function entry() {}
function run() { entry(); new entry(); }
function plain() { entry(); }",
                ),
            ],
        );
        targets(&edges, "run", "CONSTRUCTS", "Chosen.php");
        for name in ["run", "plain"] {
            targets(&edges, name, "CALLS", "Caller.php");
        }
        assert!(!edges
            .iter()
            .any(|e| e.from_id.ends_with("plain") && e.kind == "CONSTRUCTS"));
    }
}

#[test]
fn php_local_constructors_keep_exact_confidence_and_source_spelling() {
    for full in [false, true] {
        for (spelling, args) in [("Item", "()"), ("iTeM", "()"), ("iTeM", "")] {
            let code = format!("<?php class Item {{}}\nfunction run() {{ new {spelling}{args}; }}");
            let edges = fixture(full, &[("Caller.php", "PHP", &code)]);
            targets(&edges, "run", "CONSTRUCTS", "Caller.php");
            let edge = edges
                .iter()
                .find(|r| r.from_id.ends_with("run") && r.kind == "CONSTRUCTS")
                .unwrap();
            assert_eq!(edge.resolution, "exact");
            assert_eq!(edge.relation_scope, "file");
            assert_eq!(edge.confidence, 0.92);
            assert_eq!(
                edge.reason,
                "direct call expression resolved to same-file symbol"
            );
            if full {
                assert_eq!(edge.evidence[0].kind, "call_site");
                assert_eq!(edge.evidence[0].detail, spelling);
                assert_eq!(edge.evidence[0].file_path, "Caller.php");
                assert_eq!(edge.evidence[0].start_line, 2);
            }
        }
    }
}

#[test]
fn php_parenthesis_free_constructors_preserve_aliases_and_evidence() {
    let code = r#"<?php namespace Client;
use good\Item as Entry, GOOD as Tools;
function entry() {}
function run() {
    # résumé: preserve source byte offsets
    entry(); return NEW /* type */ entry;
}
function qualified() { return new \good\ITEM; }
function prefix() { return (new tOols\itEm); }
function relative() { return new namespace\item; }
function dynamic($entry) { new $entry; new ($entry); new Entry::$entry; }
function missing() { return new Missing\item; }
function anonymous() { return new class extends Entry {}; }
function ignored() {
    $unused = 'new Entry;'; // new Entry;
    /* new Entry; */
    # new Entry;
    $text = <<<TXT
new Entry;
TXT;
}
"#;
    both_orders(
        &[
            ("Chosen.php", "PHP", "<?php namespace Good; class Item {}"),
            (
                "Local.php",
                "PHP",
                "<?php namespace Client; class Item {} class entry {}",
            ),
            ("Caller.php", "PHP", code),
        ],
        |files| {
            for full in [false, true] {
                let edges = fixture(full, files);
                targets(&edges, "run", "CALLS", "Caller.php");
                for (name, spelling, dest) in [
                    ("run", "entry", "Chosen.php"),
                    ("qualified", r"\good\ITEM", "Chosen.php"),
                    ("prefix", r"tOols\itEm", "Chosen.php"),
                    ("relative", r"namespace\item", "Local.php"),
                ] {
                    targets(&edges, name, "CONSTRUCTS", dest);
                    if full {
                        assert!(edges.iter().any(|r| r.from_id.ends_with(name)
                            && r.kind == "CONSTRUCTS"
                            && r.evidence.iter().any(|e| e.kind == "call_site"
                                && e.detail == spelling
                                && e.file_path == "Caller.php")));
                    }
                }
                for name in ["dynamic", "anonymous", "ignored", "missing"] {
                    assert!(
                        !edges
                            .iter()
                            .any(|r| r.from_id.ends_with(name) && r.kind == "CONSTRUCTS"),
                        "{name}: {edges:?}"
                    );
                }
            }
        },
    );
}

#[test]
fn php_function_aliases_are_local_to_each_namespace_block() {
    for (caller, second) in [
        (
            r"<?php namespace A; use function Good\first as invoke; function a() { invoke(); } invoke();
namespace B; use function Other\second as invoke; function b() { invoke(); } invoke();",
            "B.b",
        ),
        (
            r"<?php namespace A { use Good\{function first as invoke}; function a() { invoke(); } invoke(); }
namespace B { use function Other\{second as invoke}; function b() { invoke(); } invoke(); }",
            "B.b",
        ),
        (
            r"<?php namespace A { use function Good\first as invoke; function a() { invoke(); } invoke(); }
namespace A { use function Other\second as invoke; function b() { invoke(); } invoke(); }",
            "A.b",
        ),
    ] {
        both_orders(
            &[
                (
                    "Good.php",
                    "PHP",
                    "<?php namespace Good; function first() {}",
                ),
                (
                    "Other.php",
                    "PHP",
                    "<?php namespace Other; function second() {}",
                ),
                ("Caller.php", "PHP", caller),
            ],
            |files| {
                for full in [false, true] {
                    let edges = fixture(full, files);
                    targets(
                        &edges,
                        ":function:A.a",
                        "CALLS",
                        "Good.php:function:Good.first",
                    );
                    targets(
                        &edges,
                        &format!(":function:{second}"),
                        "CALLS",
                        "Other.php:function:Other.second",
                    );
                    let top: Vec<_> = edges
                        .iter()
                        .filter(|r| r.from_id == "file:Caller.php" && r.kind == "CALLS")
                        .collect();
                    assert_eq!(top.len(), 2, "{caller}: {top:?}");
                    for (path, line) in [("Good.php", 1), ("Other.php", 2)] {
                        let edge = top.iter().find(|r| r.to_id.contains(path)).unwrap();
                        assert_eq!(edge.resolution, "import_resolved");
                        if full {
                            assert_eq!(edge.evidence[0].start_line, line);
                            assert_eq!(edge.evidence[0].detail, "invoke");
                        }
                    }
                }
            },
        );
    }
}

#[test]
fn php_function_imports_do_not_escape_into_unbound_or_external_scopes() {
    for full in [false, true] {
        let edges = fixture(
            full,
            &[
                (
                    "Good.php",
                    "PHP",
                    "<?php namespace Good; function first() {}",
                ),
                (
                    "Caller.php",
                    "PHP",
                    r"<?php
namespace A { use function Good\first as invoke; function a() { Invoke(); } }
namespace B { use function Missing\second as invoke; function b() { invoke(); } }
namespace C { function c() { invoke(); } }",
                ),
            ],
        );
        targets(
            &edges,
            ":function:A.a",
            "CALLS",
            "Good.php:function:Good.first",
        );
        assert!(
            !edges
                .iter()
                .any(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:C.c")),
            "{edges:?}"
        );
        if full {
            targets(
                &edges,
                ":function:B.b",
                "CALLS",
                r"external:symbol:Missing.second",
            );
        } else {
            assert!(
                !edges
                    .iter()
                    .any(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:B.b")),
                "{edges:?}"
            );
        }
    }
}

#[test]
fn php_external_function_identity_ignores_local_aliases() {
    for (import, call) in [
        (r"function Vendor\Missing\second", "second"),
        (r"function \Vendor\Missing\second as invoke", "invoke"),
        (r"function Vendor\Missing\{second AS alias}", "Alias"),
        (r"Vendor\{function Missing\second as renamed}", "renamed"),
    ] {
        let caller = format!(r"<?php namespace A; use {import}; function run() {{ {call}(); }}");
        let edges = fixture(true, &[("Caller.php", "PHP", &caller)]);
        let calls: Vec<_> = edges.iter().filter(|r| r.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{caller}: {calls:?}");
        assert_eq!(calls[0].to_id, r"external:symbol:Vendor\Missing.second");
        assert_eq!(calls[0].evidence[0].detail, call);
        let import = edges.iter().find(|r| r.kind == "IMPORTS").unwrap();
        assert_eq!(
            import.to_id,
            r"external:import:function Vendor\Missing\second"
        );
    }
    let global = fixture(
        true,
        &[(
            "Caller.php",
            "PHP",
            r"<?php namespace A; use function \strlen as size; function run() { size('x'); }",
        )],
    );
    targets(
        &global,
        ":function:A.run",
        "CALLS",
        "external:symbol:strlen",
    );
}

#[test]
fn php_constructor_arguments_flow_to_types_not_functions() {
    let local = fixture(
        true,
        &[(
            "Caller.php",
            "PHP",
            "<?php class Item {} function run($value) { new Item($value); }",
        )],
    );
    targets(&local, ":function:run", "DATA_FLOWS", ":class:Item");
    let edge = local.iter().find(|r| r.kind == "DATA_FLOWS").unwrap();
    assert_eq!(edge.resolution, "exact");
    assert_eq!(edge.evidence[0].detail, "value -> Item()");

    let caller = r"<?php namespace Client;
use Good\{Item as Entry, function make as Entry};
use Missing\Ghost as Absent;
function mixed($a, $b, $shared) {
    new Entry($a);
    Entry($b);
    new Entry($shared);
    Entry($shared);
}
function qualified($p) { new /* type */ \Good\Item($p); }
function missing($p) { new \Missing\Item($p); new Absent($p); }
function namesakes($p) { new \Good\Item($p); new \Other\Item($p); }
";
    both_orders(
        &[
            (
                "Good.php",
                "PHP",
                "<?php namespace Good; class Item {} function make($p) {}",
            ),
            (
                "Other.php",
                "PHP",
                "<?php namespace Other; class Item {} class Absent {} function Absent($p) {}",
            ),
            ("Caller.php", "PHP", caller),
        ],
        |files| {
            let edges = fixture(true, files);
            let mut flows: Vec<_> = edges
                .iter()
                .filter(|r| r.kind == "DATA_FLOWS" && r.from_id.contains("Caller.php"))
                .map(|r| {
                    (
                        r.from_id.rsplit(':').next().unwrap(),
                        r.to_id.rsplit('/').next().unwrap(),
                        r.evidence
                            .iter()
                            .map(|e| e.detail.as_str())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            flows.sort_unstable();
            assert_eq!(
                flows,
                [
                    (
                        "Client.mixed",
                        "Good.php:class:Good.Item",
                        vec!["a -> Entry()", "shared -> Entry()"]
                    ),
                    (
                        "Client.mixed",
                        "Good.php:function:Good.make",
                        vec!["b -> Entry()", "shared -> Entry()"]
                    ),
                    (
                        "Client.namesakes",
                        "Good.php:class:Good.Item",
                        vec!["p -> Item()"]
                    ),
                    (
                        "Client.namesakes",
                        "Other.php:class:Other.Item",
                        vec!["p -> Item()"]
                    ),
                    (
                        "Client.qualified",
                        "Good.php:class:Good.Item",
                        vec!["p -> Item()"]
                    ),
                ],
                "{edges:?}"
            );
        },
    );
}

#[test]
fn php_function_aliases_only_receive_bare_call_arguments() {
    let caller = r"<?php namespace Client;
use function Good\first as invoke;
function bare($p) { invoke($p); }
function receiver($obj, $p) { $obj->invoke($p); }
function commented($obj, $p) { $obj?-> /* comment */ invoke($p); }
function constructor($p) { new invoke($p); }
function staticCall($p) { Handler::invoke($p); }
function qualified($p) { Other\invoke($p); }
function dynamic($p) { $invoke($p); }
function mixed($a, $b, $obj) { $obj->invoke($a); invoke($b); }
";
    let edges = fixture(
        true,
        &[
            (
                "Good.php",
                "PHP",
                "<?php namespace Good; function first($p) {}",
            ),
            ("Caller.php", "PHP", caller),
        ],
    );
    for kind in ["DATA_FLOWS", "CALLS"] {
        let related: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == kind && r.to_id.ends_with("Good.php:function:Good.first"))
            .collect();
        assert_eq!(related.len(), 2, "{kind}: {related:?}");
        for caller in ["bare", "mixed"] {
            let edge = related
                .iter()
                .find(|r| r.from_id.ends_with(caller))
                .unwrap();
            if kind == "DATA_FLOWS" {
                assert_eq!(edge.evidence.len(), 1, "{edge:?}");
                assert_eq!(
                    edge.evidence[0].detail,
                    if caller == "bare" {
                        "p -> invoke()"
                    } else {
                        "b -> invoke()"
                    }
                );
            }
        }
    }
}

#[test]
fn php_grouped_imports_separate_functions_and_types_with_the_same_alias() {
    check(
        "PHP",
        r"<?php namespace Client;
use Good\{Item as Entry, function make as Entry};
function run() { Entry(); Entry::load(); return new Entry(); }",
        r"<?php namespace Good; function make() {} class Item { public static function load() {} }",
        r"<?php namespace Other; function make() {} class Item { public static function load() {} }",
        &[("CALLS", "make"), ("CALLS", "load"), ("CONSTRUCTS", "Item")],
    );
}

#[test]
fn php_grouped_imports_expand_types_and_preserve_non_type_dependencies() {
    let caller = r"<?php namespace Client {
use Good\{
    Item, Tools\ParentType as Base, Extra as Entry,
    function helper as LocalType, const Flag as LocalType,
};
use function Good\{load as Entry, other};
use const Good\{FLAG_A, FLAG_B as Entry};
class Child extends base {}
function run(Item $x): iTem { return new Item(); }
function alias() { return new entry; }
function local(LocalType $x) { return new LocalType(); }
}";
    let files = [
        (
            "Chosen.php",
            "PHP",
            r"<?php namespace Good { class Item {} class Extra {} class helper {} class Flag {} } namespace Good\Tools { class ParentType {} }",
        ),
        (
            "Local.php",
            "PHP",
            "<?php namespace Client; class Item {} class Entry {} class Base {} class LocalType {}",
        ),
        ("Caller.php", "PHP", caller),
    ];
    both_orders(&files, |files| {
        for full in [false, true] {
            let edges = fixture(full, files);
            targets(&edges, "run", "CONSTRUCTS", "Chosen.php");
            targets(&edges, "alias", "CONSTRUCTS", "Chosen.php");
            targets(&edges, "local", "CONSTRUCTS", "Local.php");
            if full {
                targets(&edges, "Child", "EXTENDS", "Chosen.php");
                targets(&edges, "run", "PARAM_TYPE", "Chosen.php");
                targets(&edges, "run", "RETURNS_TYPE", "Chosen.php");
                targets(&edges, "local", "PARAM_TYPE", "Local.php");
            }
            let imports: Vec<_> = edges.iter().filter(|r| r.kind == "IMPORTS").collect();
            assert_eq!(imports.len(), 9, "{imports:?}");
            for spec in [r"Good\Item", r"Good\Tools\ParentType", r"Good\Extra"] {
                assert!(
                    imports
                        .iter()
                        .any(|r| r.to_id.contains("Chosen.php") && r.evidence[0].detail == spec),
                    "{imports:?}"
                );
            }
            for spec in [
                r"function Good\helper as LocalType",
                r"const Good\Flag as LocalType",
                r"function Good\load as Entry",
                r"function Good\other",
                r"const Good\FLAG_A",
                r"const Good\FLAG_B as Entry",
            ] {
                assert!(
                    imports
                        .iter()
                        .any(|r| r.target_kind == "external" && r.evidence[0].detail == spec),
                    "{imports:?}"
                );
            }
        }
    });
}

#[test]
fn php_top_level_constructors_resolve_each_site_in_its_namespace() {
    for caller in [
        r"<?php namespace Client; use Good\Item; new Item();
# café: namespace Fake; use Missing\Item;
namespace Other; use Bad\Item; new Item();",
        r"<?php namespace Client { use Good\{Item}; function inner() {} new Item; }
namespace Other { use Bad\{Item}; new Item; }",
        r"<?php namespace Client { use Good\{Item}; new Item(); }
namespace Client { use Bad\{Item}; new Item(); }",
        r"<?php namespace Client { use Good\Item as Entry; new entry; }
namespace Other { use Bad\Item as Entry; new entry(); }",
    ] {
        both_orders(
            &[
                ("Good.php", "PHP", "<?php namespace Good; class Item {}"),
                ("Bad.php", "PHP", "<?php namespace Bad; class Item {}"),
                ("Global.php", "PHP", "<?php class Item {} class Entry {}"),
                ("Caller.php", "PHP", caller),
            ],
            |files| {
                for full in [false, true] {
                    let edges = fixture(full, files);
                    let constructors: Vec<_> =
                        edges.iter().filter(|r| r.kind == "CONSTRUCTS").collect();
                    assert_eq!(constructors.len(), 2, "{caller}: {constructors:?}");
                    let spelling = if caller.contains("as Entry") {
                        "entry"
                    } else {
                        "Item"
                    };
                    for (path, line) in [("Good.php", 1), ("Bad.php", caller.lines().count())] {
                        let edge = constructors
                            .iter()
                            .find(|r| r.to_id.contains(path))
                            .unwrap_or_else(|| panic!("{caller}: {constructors:?}"));
                        assert_eq!(edge.from_id, "file:Caller.php");
                        assert_eq!(edge.confidence, 0.8);
                        if full {
                            let site = &edge.evidence[0];
                            assert_eq!(site.kind, "top_level_call_site");
                            assert_eq!(site.file_path, "Caller.php");
                            assert_eq!(site.detail, spelling);
                            assert_eq!((site.start_line, site.end_line), (line, line));
                        }
                    }
                }
            },
        );
    }
}

#[test]
fn php_invalid_utf8_keeps_method_and_namespace_byte_offsets() {
    let caller = [
        "<?php // café ".as_bytes(),
        &[0xe9; 26],
        br"
namespace Client; use Good\Item;
class Service {
    function first() { new Item(); }
    function later() { new Item(); }
}
namespace Other; use Bad\Item;
new Item();",
    ]
    .concat();
    for full in [false, true] {
        let mut inv = Inventory {
            full,
            ..Default::default()
        };
        for (path, content) in [
            (
                "Good.php",
                b"<?php namespace Good; class Item {}".as_slice(),
            ),
            ("Bad.php", b"<?php namespace Bad; class Item {}".as_slice()),
            ("Caller.php", caller.as_slice()),
        ] {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "PHP".into(),
                content: content.to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut edges = vec![];
        super::super::resolve(&inv, &mut |r| edges.push(r));
        targets(&edges, "Service.first", "CONSTRUCTS", "Good.php");
        targets(&edges, "Service.later", "CONSTRUCTS", "Good.php");
        targets(&edges, "file:Caller.php", "CONSTRUCTS", "Bad.php");
        if full {
            let top = edges
                .iter()
                .find(|r| r.kind == "CONSTRUCTS" && r.from_id == "file:Caller.php")
                .unwrap();
            assert_eq!(top.evidence[0].start_line, 8);
        }
    }
}

#[test]
fn swift_enclosing_type_precedes_module_type_only_inside_the_owner() {
    let outer = r"struct Outer {
    struct Item { func ping() {} }
    func run(_ x: Item) -> Item { x.ping(); return Item() }
}
func outside(_ x: Item) -> Item { x.ping(); return Item() }";
    let nested = "Sources/App/Outer.swift";
    let module = "Sources/App/Item.swift";
    both_orders(
        &[
            (nested, "Swift", outer),
            (module, "Swift", "struct Item { func ping() {} }"),
        ],
        |files| {
            for full in [false, true] {
                let edges = fixture(full, files);
                for (name, path) in [("Outer.run", nested), ("outside", module)] {
                    targets(&edges, name, "CONSTRUCTS", path);
                    if full {
                        for kind in ["PARAM_TYPE", "RETURNS_TYPE", "CALLS"] {
                            targets(&edges, name, kind, path);
                        }
                    }
                }
            }
        },
    );
}

#[test]
fn kotlin_external_import_blocks_a_repository_namesake() {
    let edges = fixture(
        true,
        &[
            (
                "Product.kt",
                "Kotlin",
                "package a\nclass Product { fun run() {} }",
            ),
            (
                "Use.kt",
                "Kotlin",
                "package a\nimport external.Product\nfun use(p: Product) { p.run() }",
            ),
        ],
    );
    assert!(
        !edges.iter().any(|r| r.kind == "CALLS"
            && r.from_id.ends_with("use")
            && r.to_id.ends_with("Product.run")),
        "{edges:?}"
    );
}

#[test]
fn kotlin_local_class_shadows_an_import_only_in_its_block() {
    let edges = fixture(
        true,
        &[
            (
                "Imported.kt",
                "Kotlin",
                "package b\nclass Product { fun run() {} }",
            ),
            (
                "Use.kt",
                "Kotlin",
                r#"package a
import b.Product
fun local() {
    class Product { fun run() {} }
    val p = Product()
    p.run()
}
fun outside() {
    val p = Product()
    p.run()
}"#,
            ),
        ],
    );
    for (caller, file) in [("local", "Use.kt"), ("outside", "Imported.kt")] {
        let runs: Vec<_> = edges
            .iter()
            .filter(|r| {
                r.kind == "CALLS" && r.from_id.ends_with(caller) && r.to_id.ends_with("Product.run")
            })
            .collect();
        // The raw resolver can also report the bare name in the local
        // method declaration. Require exactly one receiver site and reject
        // any call to a namesake in the wrong file.
        assert!(runs.iter().all(|r| r.to_id.contains(file)), "{runs:?}");
        assert_eq!(
            runs.iter()
                .flat_map(|r| &r.evidence)
                .filter(|e| e.kind == "call_site" && e.detail == "p.run")
                .count(),
            1,
            "{runs:?}"
        );
    }
}

#[test]
fn unconstrained_chain_prefers_the_owner_with_the_member_in_both_orders() {
    both_orders(
        &[
            ("Plain.kt", "Kotlin", "class Item {}"),
            ("Ready.kt", "Kotlin", "class Item { fun ping() {} }"),
            ("Client.kt", "Kotlin", "fun run() { Item().ping() }"),
        ],
        |files| {
            let edges = fixture(true, files);
            targets(&edges, "run", "CALLS", "Ready.kt");
            assert!(
                edges.iter().any(|r| r.from_id.ends_with("run")
                    && r.kind == "CALLS"
                    && r.to_id.ends_with("Item.ping")
                    && r.reason == "method call resolved via chained constructor type"),
                "{edges:?}"
            );
        },
    );
}

#[test]
fn java_nested_signature_types_ignore_spacing_around_dots() {
    for spelling in ["Outer .Item", "Outer. Item", "Outer . Item"] {
        let source = format!("class Outer {{ static class Item {{}} }} class Client {{ void run({spelling} x) {{}} }}");
        let edges = fixture(true, &[("Local.java", "Java", &source)]);
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            assert!(
                edges.iter().any(|r| r.from_id.ends_with("Client.run")
                    && r.kind == kind
                    && r.to_id.ends_with(":class:Outer.Item")),
                "{source}: {edges:?}"
            );
        }
        let caller = format!("import good.Outer; class Client {{ void run({spelling} x) {{}} }}");
        both_orders(
            &[
                (
                    "Right.java",
                    "Java",
                    "package good; class Outer { static class Item {} }",
                ),
                (
                    "Wrong.java",
                    "Java",
                    "package bad; class Outer { static class Item {} }",
                ),
                ("Client.java", "Java", &caller),
            ],
            |files| {
                let edges = fixture(true, files);
                for kind in ["PARAM_TYPE", "USES_TYPE"] {
                    targets(&edges, "Client.run", kind, "Right.java");
                    assert!(
                        edges
                            .iter()
                            .any(|r| r.kind == kind && r.to_id.ends_with(":class:Outer.Item")),
                        "{caller}: {edges:?}"
                    );
                }
            },
        );
    }
}

#[test]
fn java_signature_resolves_each_qualified_occurrence() {
    let edges = fixture(true, &[
        ("a/A.java", "Java", "package a; public class A { public static class Item {} }"),
        ("b/B.java", "Java", "package b; class B { static class Item {} a.A.Item make(B.Item x) { return null; } B.Item take(a.A.Item x) { return null; } }"),
    ]);
    for (name, param, ret) in [
        ("make", "b/B.java", "a/A.java"),
        ("take", "a/A.java", "b/B.java"),
    ] {
        targets(&edges, name, "PARAM_TYPE", param);
        targets(&edges, name, "RETURNS_TYPE", ret);
        for path in [param, ret] {
            assert!(
                edges.iter().any(|r| r.from_id.ends_with(name)
                    && r.kind == "USES_TYPE"
                    && r.to_id.contains(path)
                    && r.to_id.ends_with("Item")),
                "{edges:?}"
            );
        }
    }
}

#[test]
fn python_signature_observes_rebinding_of_a_single_import() {
    let edges = fixture(true, &[
        ("a.py", "Python", "class Item: pass"),
        ("client.py", "Python", "from a import Item\ndef before(x: Item) -> Item: pass\nclass Item: pass\ndef after(x: Item) -> Item: pass\n"),
    ]);
    for kind in ["PARAM_TYPE", "RETURNS_TYPE", "USES_TYPE"] {
        targets(&edges, "before", kind, "a.py:class:Item");
        targets(&edges, "after", kind, "client.py:class:Item");
    }
}

#[test]
fn php_mixin_edges_require_an_unambiguous_trait_in_declaration_scope() {
    let mut files = [
        (
            "chosen.php",
            "PHP",
            r"<?php namespace Good; trait Actual {}",
        ),
        (
            "unrelated.php",
            "PHP",
            r"<?php namespace Other; trait Alias {} trait Missing {}",
        ),
        ("one.php", "PHP", r"<?php namespace First; trait Slot {}"),
        ("two.php", "PHP", r"<?php namespace Second; trait Slot {}"),
        (
            "app/local.php",
            "PHP",
            r"<?php namespace Dup; trait Ambiguous {}",
        ),
        (
            "remote.php",
            "PHP",
            r"<?php namespace DUP; trait AMBIGUOUS {}",
        ),
        (
            "app/user.php",
            "PHP",
            r"<?php namespace App;
use Good\Actual as Alias;
class User {
    use Alias;
    use \First\Slot, \Second\Slot;
    use \Second\Slot;
    use Missing;
    use \Dup\Ambiguous;
}",
        ),
    ];
    for _ in 0..2 {
        let edges = fixture(true, &files);
        let uses: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "INHERITS" && r.from_id.ends_with(":class:App.User"))
            .collect();
        assert_eq!(uses.len(), 5, "{uses:?}");
        for (target, kind, detail) in [
            (":chosen.php:trait:Good.Actual", "symbol", "Alias"),
            (":one.php:trait:First.Slot", "symbol", "Slot"),
            (":two.php:trait:Second.Slot", "symbol", "Slot"),
            ("external:type:Missing", "external", "Missing"),
            ("external:type:Ambiguous", "external", "Ambiguous"),
        ] {
            let edge = uses
                .iter()
                .find(|r| r.to_id.ends_with(target))
                .unwrap_or_else(|| panic!("missing {target}: {uses:?}"));
            assert_eq!(edge.target_kind, kind);
            assert_eq!(edge.evidence[0].kind, "mixin_declaration");
            assert_eq!(edge.evidence[0].detail, detail);
            assert_eq!(edge.evidence[0].file_path, "app/user.php");
        }
        files.reverse();
    }
}

#[test]
fn php_trait_lists_share_parsed_spelling_for_calls_properties_and_hierarchy() {
    // This grammar accepts older PHP's whitespace inside paths as well as
    // modern syntax with comments and line breaks between complete names.
    both_orders(
        &[
            (
                "features.php",
                "PHP",
                r"<?php namespace Features;
trait Actual { protected Worker $worker; function hit(){} }
class Worker { function work() {} }",
            ),
            (
                "wrong.php",
                "PHP",
                r"<?php namespace Wrong;
trait Actual { function hit() {} } trait Alias { function hit() {} }",
            ),
            (
                "user.php",
                "PHP",
                r"<?php namespace App;
use Features as F;
use Features /* old */ \ Actual as Alias;
trait Local { function local() {} }
class Legacy {
    use F /* separator */ \
        Actual, Local;
    function run() { $this->hit(); $this->worker->work(); $this->local(); }
}
class Current {
    use /* comment */ \Features\Actual,
        /* local */ Local;
    function run() { $this->hit(); $this->worker->work(); $this->local(); }
}
class Imported { use Alias; function run(){ $this->hit(); } }
enum Mode {
    use Local;
    case Active;
}",
            ),
        ],
        |files| {
            for full in [false, true] {
                let edges = fixture(full, files);
                let mut facts = Vec::new();
                for edge in edges
                    .iter()
                    .filter(|e| matches!(e.kind.as_str(), "INHERITS" | "CALLS"))
                {
                    assert!(!edge.to_id.contains("wrong.php"), "{edge:?}");
                    assert_eq!(edge.target_kind, "symbol", "{edge:?}");
                    facts.push((
                        edge.from_id.rsplit(':').next().unwrap(),
                        edge.kind.as_str(),
                        edge.to_id.rsplit(':').next().unwrap(),
                    ));
                }
                facts.sort_unstable();
                let expected = [
                    ("App.Current", "INHERITS", "App.Local"),
                    ("App.Current", "INHERITS", "Features.Actual"),
                    ("App.Current.run", "CALLS", "App.Local.local"),
                    ("App.Current.run", "CALLS", "Features.Actual.hit"),
                    ("App.Current.run", "CALLS", "Features.Worker.work"),
                    ("App.Imported", "INHERITS", "Features.Actual"),
                    ("App.Imported.run", "CALLS", "Features.Actual.hit"),
                    ("App.Legacy", "INHERITS", "App.Local"),
                    ("App.Legacy", "INHERITS", "Features.Actual"),
                    ("App.Legacy.run", "CALLS", "App.Local.local"),
                    ("App.Legacy.run", "CALLS", "Features.Actual.hit"),
                    ("App.Legacy.run", "CALLS", "Features.Worker.work"),
                    ("App.Mode", "INHERITS", "App.Local"),
                ];
                assert_eq!(facts, if full { &expected[..] } else { &[] });
            }
        },
    );
}

#[test]
fn malformed_php_trait_names_are_not_repaired_into_known_bindings() {
    for name in [
        r"Go od\Actual",
        r"Good\\Actual",
        r"Good\A ctual",
        r"Good\Actual,",
    ] {
        let mut inv = Inventory {
            full: true,
            files: vec![File {
                id: "file:bad.php".into(),
                path: "bad.php".into(),
                language: "PHP".into(),
                content: format!(
                    r"<?php namespace Good;
trait Actual {{ function hit() {{}} }}
namespace Main;
use Good as Good;
class User {{
    use {name};
    function run() {{ $this->hit(); }}
}}"
                )
                .into_bytes(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        assert!(!inv.failures.is_empty(), "{name}");
        super::super::resolve(&inv, &mut |edge| {
            assert!(
                !matches!(edge.kind.as_str(), "INHERITS" | "CALLS"),
                "{name}: {edge:?}"
            );
        });
    }
}

// A Zig type name is looked up from the innermost scope (container,
// function or test) enclosing the use outwards to the file level. A namesake
// declared in a scope that does not enclose the use is out of scope.
#[test]
fn zig_nested_types_resolve_from_the_innermost_scope() {
    let source = r#"const Inner = struct { // file
    fn init() Inner { return .{}; } // file.init
};
const A = struct { // struct A
    const Inner = struct { // A
        fn init() Inner { return .{}; } // A.init
    };
    fn make() Inner { return Inner.init(); } // A.make
    const Deep = struct {
        fn make() Inner { return Inner.init(); } // A.Deep.make
    };
};
const B = enum {
    one,
    const Inner = union { // B
        x: u8,
        fn init() Inner { return .{ .x = 0 }; } // B.init
    };
    fn make() Inner { return Inner.init(); } // B.make
};
const C = struct {
    fn make() Inner { return Inner.init(); } // C.make
};
const E = struct {
    const Inner = struct { // E
        fn init() Inner { return .{}; } // E.init
    };
    fn other() A.Inner { return A.Inner.init(); } // E.other
    fn mixed(x: Inner) A.Inner { _ = x; return A.Inner.init(); } // E.mixed
};
const F = struct {
    test "in F" {
        const Hidden = struct {
            fn init() void {} // F.Hidden.init
        };
        Hidden.init();
    }
    fn use() void { Hidden.init(); } // F.use
};
const G = struct {
    const Hidden = struct {
        fn init() void {} // G.Hidden.init
    };
};
fn local() void { // local
    const Box = struct { // local.Box
        fn init() Box { return .{}; } // local.Box.init
    };
    _ = Box.init();
}
fn other() void { // other
    const Box = struct { // other.Box
        fn init() Box { return .{}; } // other.Box.init
    };
    _ = Box.init();
}
test "first" { // first
    const S = struct {
        fn a() void {} // first.S.a
    };
    S.a();
}
test "second" { // second
    const S = struct {
        fn b() void {} // second.S.b
    };
    S.b();
}
fn blocks(x: bool) void { // blocks
    if (x) {
        const T = struct {
            fn p() void {} // blocks.T.p
        };
        T.p();
    } else {
        const T = struct {
            fn q() void {} // blocks.T.q
        };
        T.q();
    }
}
fn twins(x: bool) void { // twins
    if (x) {
        const T = struct {
            fn p() void {} // twins.first.p
        };
        T.p();
    } else {
        const T = struct {
            fn p() void {} // twins.second.p
        };
        T.p();
    }
}
const Solo = struct {
    fn init() Solo { return .{}; } // Solo.init
};
fn solo() void { // solo
    _ = Solo.init();
}
const D = struct {
    const Hidden = struct {
        fn init() void {} // D.Hidden.init
    };
};
fn outside() void { // outside
    _ = Hidden.init();
}
"#;
    // The line holding the marker comment `// <mark>`.
    let line = |mark: &str| {
        let tag = format!("// {mark}");
        let found: Vec<_> = source
            .lines()
            .enumerate()
            .filter(|(_, l)| l.ends_with(&tag))
            .map(|(i, _)| i + 1)
            .collect();
        assert_eq!(found.len(), 1, "{mark}");
        found[0]
    };
    let inv = inventory(true, &[("nested.zig", "Zig", source)]);
    let symbols: HashMap<_, _> = inv.files[0].symbols.iter().map(|s| (&s.id, s)).collect();
    let mut edges = vec![];
    super::super::resolve(&inv, &mut |r| edges.push(r));
    signature::resolve(&inv, &mut |r| edges.push(r));
    // The relations leaving the symbol on the marked line, as (relation,
    // resolution, target line).
    let of = |mark: &str| {
        let at = line(mark);
        let mut found: Vec<_> = edges
            .iter()
            .filter(|r| {
                symbols
                    .get(&r.from_id)
                    .is_some_and(|s| s.relation_start() == at)
            })
            .filter_map(|r| {
                let to = symbols.get(&r.to_id)?;
                Some((r.kind.as_str(), r.resolution.as_str(), to.relation_start()))
            })
            .collect();
        found.sort_unstable();
        found
    };
    let call = |resolution, init: &str| ("CALLS", resolution, line(init));
    let typed = |ty: &str| {
        [
            ("RETURNS_TYPE", "exact", line(ty)),
            ("USES_TYPE", "exact", line(ty)),
        ]
    };
    let sorted = |mut v: Vec<(&'static str, &'static str, usize)>| {
        v.sort_unstable();
        v
    };
    let make = |init: &str, ty: &str| {
        let mut v = vec![call("type_inferred", init)];
        v.extend(typed(ty));
        sorted(v)
    };
    // A's and B's own nested Inner, the nearest enclosing one for A.Deep,
    // and the file-level Inner where no container declares one. B is an
    // enum and its Inner a union.
    assert_eq!(of("A.make"), make("A.init", "A"));
    assert_eq!(of("B.make"), make("B.init", "B"));
    assert_eq!(of("A.Deep.make"), make("A.init", "A"));
    assert_eq!(of("C.make"), make("file.init", "file"));
    // Each nested init returns its own container's Inner.
    for (init, ty) in [("file.init", "file"), ("A.init", "A"), ("B.init", "B")] {
        assert_eq!(of(init), sorted(typed(ty).to_vec()));
    }
    // `A.Inner` names A's member, as a call receiver and as a signature
    // type: the Inner in scope inside E is not it.
    // The root `A` is a type use too.
    let mut other = vec![call("exact", "A.init")];
    other.extend(typed("A"));
    other.extend(typed("struct A"));
    assert_eq!(of("E.other"), sorted(other));
    // A bare `Inner` beside `A.Inner` in one signature still binds by scope.
    let mut mixed = vec![
        call("exact", "A.init"),
        ("PARAM_TYPE", "exact", line("E")),
        ("RETURNS_TYPE", "exact", line("A")),
        ("USES_TYPE", "exact", line("E")),
        ("USES_TYPE", "exact", line("A")),
    ];
    mixed.extend(typed("struct A"));
    let mixed = sorted(mixed);
    assert_eq!(of("E.mixed"), mixed);
    // A type declared in a container's test belongs to that test, and a
    // sibling method sees no declaration of the name in any enclosing scope:
    // the path is unknown, so the general rules decide, as without the
    // lookup.
    assert_eq!(of("F.use"), [call("type_inferred", "F.Hidden.init")]);
    // A type declared in a function or test body belongs to that body.
    assert_eq!(of("local"), [call("type_inferred", "local.Box.init")]);
    assert_eq!(of("other"), [call("type_inferred", "other.Box.init")]);
    assert_eq!(of("local.Box.init"), sorted(typed("local.Box").to_vec()));
    assert_eq!(of("other.Box.init"), sorted(typed("other.Box").to_vec()));
    assert_eq!(of("first"), [call("type_inferred", "first.S.a")]);
    assert_eq!(of("second"), [call("type_inferred", "second.S.b")]);
    // Sibling blocks of one function each declare their own T: each call
    // reaches its own block's method, also when both have the same name.
    let mut blocks: Vec<_> = of("blocks").into_iter().map(|(_, _, to)| to).collect();
    blocks.sort_unstable();
    blocks.dedup();
    assert_eq!(blocks, [line("blocks.T.p"), line("blocks.T.q")]);
    assert_eq!(
        of("twins"),
        [
            call("exact", "twins.first.p"),
            call("exact", "twins.second.p")
        ]
    );
    // The only same-file declaration keeps the general lookup, with its
    // same-file qualified method edge.
    let solo = of("solo");
    assert!(solo.contains(&call("exact", "Solo.init")), "{solo:?}");
    assert!(
        solo.iter().all(|&(_, _, to)| to == line("Solo.init")),
        "{solo:?}"
    );
    // D.Hidden is not visible at file level, where no scope declares the
    // name either: unknown, left to the general rules.
    assert_eq!(of("outside"), [call("type_inferred", "F.Hidden.init")]);
}

// A Zig call through a path binds only to what the path names: a member of a
// container declared in the file, or of a file `@import` brings in. A path
// rooted in an import of a package outside the repository names nothing
// here, so it never falls back to a same-file namesake of its last name. A
// bare call, and a call through a value, keep the general rules.
#[test]
fn zig_qualified_calls_bind_only_to_what_their_path_names() {
    let main = r#"const std = @import("std");
const mem = std.mem;
const util = @import("util.zig");
const sub = @import("lib/sub.zig");
const Self = @This();

fn eql(a: u8, b: u8) bool { // eql
    return a == b;
}
fn init() u8 { // init
    return 0;
}
fn helper() u8 { // helper
    return 1;
}
const Allocator = struct { x: u8 }; // Allocator
const ArenaAllocator = struct {
    fn init() ArenaAllocator { return .{}; } // ArenaAllocator.init
};
const A = struct {
    const Inner = struct { // A.Inner
        fn init() Inner { return .{}; } // A.Inner.init
    };
    const Me = @This();
    fn make() A.Inner { return A.Inner.init(); } // A.make
    fn again() A.Inner { return Me.make(); } // A.again
};
const Alias = A.Inner;
fn qualified() bool { // qualified
    var arena = std.heap.ArenaAllocator.init(std.heap.page_allocator);
    _ = arena;
    _ = @import("std").debug.print("é→", .{});
    _ = std.mem.eql(u8, "é", "b");
    return mem.eql(u8, "a", "b");
}
fn bare() bool { // bare
    return eql(1, 2);
}
fn imported() u8 { // imported
    _ = util.eql(1, 2);
    _ = util.Box.open();
    _ = util.missing();
    return sub.run();
}
fn local() u8 { // local
    _ = Self.helper();
    _ = Alias.init();
    return Self.init();
}
fn library(a: std.mem.Allocator) void { // library
    _ = a;
}
const mylib = @import("mylib");
fn package() u8 { // package
    return mylib.parse();
}
const thirdparty = @import("thirdparty");
fn undeclared() bool { // undeclared
    return thirdparty.eql(1, 2);
}
const root = @import("root");
const more = @import("more.zig");
fn reexported() u8 { // reexported
    _ = more.extra();
    return root.handler();
}
"#;
    let util = r#"pub const Box = @import("box.zig");
pub fn eql(a: u8, b: u8) bool { // util.eql
    return a != b;
}
test "eql" {
    _ = eql(1, 2);
}
"#;
    let parse = "pub fn parse() u8 { // mylib.parse\n    return 3;\n}\n";
    let boxed = "pub fn open() u8 { // box.open\n    return 0;\n}\n";
    let sub = "pub fn run() u8 { // sub.run\n    return 2;\n}\n";
    let more = "pub usingnamespace @import(\"extra.zig\");\n";
    let extra = "pub fn extra() u8 { // extra.extra\n    return 4;\n}\n";
    let handler = "pub fn handler() u8 { // handler\n    return 5;\n}\n";
    let build = "const std = @import(\"std\");\npub fn build(b: *std.Build) void {\n    _ = b.addModule(\"mylib\", .{ .root_source_file = b.path(\"mylib/root.zig\") });\n}\n";
    let files = [
        ("main.zig", main),
        ("util.zig", util),
        ("box.zig", boxed),
        ("lib/sub.zig", sub),
        ("mylib/root.zig", parse),
        ("more.zig", more),
        ("extra.zig", extra),
        ("app/root.zig", handler),
        ("build.zig", build),
    ];
    // The file and line holding the marker comment `// <mark>`.
    let mark = |mark: &str| {
        let tag = format!("// {mark}");
        let found: Vec<_> = files
            .iter()
            .flat_map(|(path, source)| {
                source
                    .lines()
                    .enumerate()
                    .filter(|(_, l)| l.ends_with(&tag))
                    .map(move |(i, _)| (*path, i + 1))
            })
            .collect();
        assert_eq!(found.len(), 1, "{mark}");
        found[0]
    };
    for full in [true, false] {
        let inv = inventory(full, &files.map(|(path, source)| (path, "Zig", source)));
        let symbols: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s))
            .collect();
        let mut edges = vec![];
        super::super::resolve(&inv, &mut |r| edges.push(r));
        if full {
            signature::resolve(&inv, &mut |r| edges.push(r));
        }
        // The relations leaving the symbol at the mark, as (relation,
        // resolution, target mark position).
        let of = |from: &str| {
            let at = mark(from);
            let mut found: Vec<_> = edges
                .iter()
                .filter(|r| {
                    symbols
                        .get(&r.from_id)
                        .is_some_and(|s| (s.file_path.as_str(), s.relation_start()) == at)
                })
                .filter_map(|r| {
                    let to = symbols.get(&r.to_id)?;
                    Some((
                        r.kind.as_str(),
                        r.resolution.as_str(),
                        (to.file_path.as_str(), to.relation_start()),
                    ))
                })
                .collect();
            found.sort_unstable();
            found
        };
        let call = |resolution, to: &str| ("CALLS", resolution, mark(to));
        // The three qualified calls give no edge to the local functions,
        // nor a local type of the same name.
        assert_eq!(of("qualified"), [], "full={full}");
        // A bare call still binds to the local function.
        assert_eq!(of("bare"), [call("exact", "eql")], "full={full}");
        // A path into an imported file binds there, also through an alias
        // the imported file declares, and beside a test of the same name;
        // a member it lacks gives no edge.
        let mut imported = vec![
            call("import_resolved", "util.eql"),
            call("import_resolved", "box.open"),
            call("import_resolved", "sub.run"),
        ];
        imported.sort_unstable();
        assert_eq!(of("imported"), imported, "full={full}");
        // `@This()` at file level is the file, and an alias of a path is
        // that path: Alias.init() is A.Inner's init, never the file's init.
        let mut local = vec![
            call("exact", "helper"),
            call("exact", "init"),
            call("exact", "A.Inner.init"),
        ];
        local.sort_unstable();
        assert_eq!(of("local"), local, "full={full}");
        if !full {
            continue;
        }
        // A module may be in the repository whether or not a build file of
        // the inventory declares it: the general rules decide (Unknown).
        assert_eq!(of("package"), [call("name_only", "mylib.parse")]);
        assert_eq!(of("undeclared"), [call("exact", "eql")]);
        // `@import("root")` is the build's root source file: the general
        // rules decide. A member a file brings in through `usingnamespace`
        // of another file of the workspace is that file's.
        let reexported = of("reexported");
        assert!(
            reexported.contains(&call("import_resolved", "extra.extra")),
            "{reexported:?}"
        );
        let mut reexported: Vec<_> = reexported.into_iter().map(|(_, _, to)| to).collect();
        reexported.sort_unstable();
        assert_eq!(
            reexported,
            [mark("handler"), mark("extra.extra")],
            "{reexported:?}"
        );
        // `@This()` in a container is that container.
        let again = of("A.again");
        assert!(again.contains(&call("exact", "A.make")), "{again:?}");
        // `A.Inner` names A's Inner, as a receiver and as a return type.
        let make = of("A.make");
        assert!(make.contains(&call("exact", "A.Inner.init")), "{make:?}");
        for kind in ["RETURNS_TYPE", "USES_TYPE"] {
            assert!(make.contains(&(kind, "exact", mark("A.Inner"))), "{make:?}");
        }
        // A type in a package outside the repository is not the local one.
        assert_eq!(of("library"), []);
    }
}

// The receiver path of a Zig call comes from the syntax tree. Text that is
// not ASCII just before a call, even where the tree has an error, neither
// stops the run nor changes the receiver.
#[test]
fn zig_receivers_beside_text_that_is_not_ascii() {
    let source = r#"const Inner = struct {
    fn init() void {} // Inner.init
};
fn run() void { // run
    _ = ×.Inner.init();
    _ = "→"; _ = Inner.init();
    const s =
        \\é→
    ; _ = Inner.init();
    _ = s;
}
"#;
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    inv.files.push(File {
        id: "file:run.zig".into(),
        path: "run.zig".into(),
        language: "Zig".into(),
        content: source.as_bytes().to_vec(),
        ..Default::default()
    });
    crate::populate_with_options(&mut inv, 1, false);
    let symbols: HashMap<_, _> = inv.files[0].symbols.iter().map(|s| (&s.id, s)).collect();
    let mut edges = vec![];
    super::super::resolve(&inv, &mut |r| edges.push(r));
    let line = |mark: &str| {
        source
            .lines()
            .position(|l| l.ends_with(&format!("// {mark}")))
            .unwrap()
            + 1
    };
    let calls: Vec<_> = edges
        .iter()
        .filter(|r| r.kind == "CALLS")
        .filter_map(|r| {
            Some((
                symbols.get(&r.from_id)?.relation_start(),
                symbols.get(&r.to_id)?.relation_start(),
            ))
        })
        .collect();
    // Every call from run reaches Inner.init and nothing else.
    assert!(!calls.is_empty(), "{calls:?}");
    assert!(
        calls
            .iter()
            .all(|&call| call == (line("run"), line("Inner.init"))),
        "{calls:?}"
    );
}

// A Zig file with a very long member chain, or very deeply nested
// containers, indexes without exhausting the stack. The paths are read with
// loops and bounded walks (the limit itself is tested in `syntax::zig_paths`),
// and the calls in the other files still resolve. The nesting is indexed
// once: walking it is slow in every profile.
#[test]
fn zig_deep_paths_and_nesting_index_without_a_crash() {
    // One chain to a file, so each parse stays well inside its time budget;
    // the calls that must still resolve are in a file of their own.
    let chain = format!("a{}", ".b".repeat(100_000));
    let call = format!("fn chained() void {{ _ = {chain}(); }}\n");
    let alias = format!("const deep = {chain};\n");
    let param = format!("fn take(x: {chain}) void {{ _ = x; }}\n");
    let ok = "const Inner = struct {\n    fn init() void {}\n};\nfn run() void { Inner.init(); }\nfn helper() void {}\nfn bare() void { helper(); }\n"
        .to_string();
    let nested = format!(
        "{}fn init() void {{}}\nfn go() void {{ S.init(); }}\n{}fn top() void {{}}\nfn call() void {{ top(); }}\n",
        "const S = struct {\n".repeat(10_000),
        "};\n".repeat(10_000)
    );
    for full in [true, false] {
        let mut inv = Inventory {
            full,
            ..Default::default()
        };
        let mut files = vec![
            ("call.zig", &call),
            ("alias.zig", &alias),
            ("param.zig", &param),
            ("ok.zig", &ok),
        ];
        if full {
            files.push(("nested.zig", &nested));
        }
        for (path, source) in files {
            inv.files.push(File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Zig".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            });
        }
        crate::populate_with_options(&mut inv, 1, false);
        let mut edges = vec![];
        super::super::resolve(&inv, &mut |r| edges.push(r));
        if full {
            signature::resolve(&inv, &mut |r| edges.push(r));
        }
        let symbols: HashMap<_, _> = inv
            .files
            .iter()
            .flat_map(|f| &f.symbols)
            .map(|s| (&s.id, s.qualified_name.as_str()))
            .collect();
        let calls: Vec<_> = edges
            .iter()
            .filter(|r| r.kind == "CALLS")
            .filter_map(|r| Some((*symbols.get(&r.from_id)?, *symbols.get(&r.to_id)?)))
            .collect();
        // The receiver call binds only in the full profile, as before.
        let expected: &[_] = if full {
            &[("bare", "helper"), ("call", "top"), ("run", "Inner.init")]
        } else {
            &[("bare", "helper")]
        };
        // The caller deduplicates relations, so compare distinct pairs.
        let mut found = calls.clone();
        found.sort_unstable();
        found.dedup();
        assert_eq!(found, expected, "full={full} {:?}", inv.failures);
    }
}

// The relations leaving each symbol of a set of Zig files, by the file and
// line of the symbol, as (relation, resolution, target file and line).
fn zig_edges(
    full: bool,
    files: &[(&str, &str)],
) -> impl Fn(&str, usize) -> Vec<(String, String, (String, usize))> {
    zig_edges_of(inventory(
        full,
        &files
            .iter()
            .map(|&(p, s)| (p, "Zig", s))
            .collect::<Vec<_>>(),
    ))
}

// Like `zig_edges`, for an inventory already parsed.
fn zig_edges_of(inv: Inventory) -> impl Fn(&str, usize) -> Vec<(String, String, (String, usize))> {
    let full = inv.full;
    let symbols: HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| (s.id.clone(), (s.file_path.to_string(), s.relation_start())))
        .collect();
    let mut edges = vec![];
    super::super::resolve(&inv, &mut |r| edges.push(r));
    if full {
        signature::resolve(&inv, &mut |r| edges.push(r));
    }
    move |file, line| {
        let mut found: Vec<_> = edges
            .iter()
            .filter(|r| {
                symbols
                    .get(&r.from_id)
                    .is_some_and(|(f, l)| f == file && *l == line)
            })
            .filter_map(|r| {
                Some((
                    r.kind.to_string(),
                    r.resolution.to_string(),
                    symbols.get(&r.to_id)?.clone(),
                ))
            })
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }
}

// A name is looked up from the innermost scope enclosing the use outwards,
// whatever its declaration: a container's own `Inner` hides a file-level
// `@import` alias of that name, of a repository file or of `std`, and the
// alias still decides where no nearer scope declares the name. A call
// through a generic type path (`Gen(u8).Inner`, a constant initialised by
// such a call, `Wrap.Gen(u8).Inner`) is unknown: the general rules give
// their edges, as without the lookup.
#[test]
fn zig_names_resolve_from_the_innermost_declaring_scope() {
    let helper = "pub fn init() void {}\n";
    let file = r#"const Inner = @import("helper.zig");
const B = struct {
    const Inner = struct {
        fn init() void {} // [B.Inner.init]
    };
    fn make() void { // [B.make]
        Inner.init();
    }
};
fn top() void { // [top]
    Inner.init();
}
"#;
    let std = file
        .replace("@import(\"helper.zig\")", "@import(\"std\")")
        .replace("fn top() void { // [top]\n    Inner.init();\n}\n", "");
    let gen = r#"fn Gen(comptime T: type) type { // [Gen]
    _ = T;
    return struct {
        const Inner = struct {
            fn init() void {} // [Gen.Inner.init]
        };
    };
}
fn b() void { // [b]
    Gen(u8).Inner.init();
}
const G = Gen(u8);
fn b2() void { // [b2]
    G.Inner.init();
}
"#;
    let wrap = r#"const Wrap = struct {
    fn Gen(comptime T: type) type { // [Wrap.Gen]
        _ = T;
        return struct {
            const Inner = struct {
                fn start() void {} // [Wrap.Inner.start]
            };
        };
    }
};
fn c() void { // [c]
    Wrap.Gen(u8).Inner.start();
}
"#;
    for full in [false, true] {
        let edges = zig_edges(
            full,
            &[
                ("helper.zig", helper),
                ("shadowfile.zig", file),
                ("shadowstd.zig", &std),
                ("gen.zig", gen),
                ("gen2.zig", wrap),
            ],
        );
        let calls = |path: &str, source: &str, mark: &str| -> Vec<_> {
            edges(path, line_of(source, &format!("// [{mark}]")))
                .into_iter()
                .filter(|(kind, _, _)| kind == "CALLS")
                .map(|(_, _, to)| to)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        };
        let to = |path: &str, source: &str, mark: &str| {
            (path.to_string(), line_of(source, &format!("// [{mark}]")))
        };
        // The receiver pass, which binds `B.Inner`, runs in full only. The
        // resolutions are checked by the corpus case zig-path-scopes.
        let only_full = |v: Vec<_>| if full { v } else { vec![] };
        assert_eq!(
            calls("shadowfile.zig", file, "B.make"),
            only_full(vec![to("shadowfile.zig", file, "B.Inner.init")]),
            "full={full}"
        );
        assert_eq!(
            calls("shadowfile.zig", file, "top"),
            [("helper.zig".to_string(), 1)],
            "full={full}"
        );
        assert_eq!(
            calls("shadowstd.zig", &std, "B.make"),
            only_full(vec![to("shadowstd.zig", &std, "B.Inner.init")]),
            "full={full}"
        );
        // In full, the general rules also give the bare-name edge to the
        // only free function `init`.
        let helper_init = ("helper.zig".to_string(), 1);
        let mut b = vec![to("gen.zig", gen, "Gen")];
        if full {
            b.push(to("gen.zig", gen, "Gen.Inner.init"));
            b.push(helper_init.clone());
        }
        assert_eq!(calls("gen.zig", gen, "b"), b, "full={full}");
        assert_eq!(
            calls("gen.zig", gen, "b2"),
            only_full(vec![to("gen.zig", gen, "Gen.Inner.init"), helper_init]),
            "full={full}"
        );
        let c = only_full(vec![
            to("gen2.zig", wrap, "Wrap.Gen"),
            to("gen2.zig", wrap, "Wrap.Inner.start"),
        ]);
        assert_eq!(calls("gen2.zig", wrap, "c"), c, "full={full}");
    }
}

// `@This()` names the innermost container enclosing it. In an anonymous
// container, such as the struct a generic function returns, it names no
// type symbol: unknown, never the enclosing named type, so `Self.helper()`
// there gets no edge to that type's `helper`. In a named container it is
// that container.
#[test]
fn zig_this_in_an_anonymous_container_names_no_enclosing_type() {
    let source = r#"const Outer = struct {
    fn helper() void {} // [Outer.helper]
    fn Gen(comptime T: type) type {
        _ = T;
        return struct {
            const Self = @This();
            fn run() void { // [run]
                Self.helper();
            }
        };
    }
};
const Named = struct {
    const Me = @This();
    fn tool() void {} // [Named.tool]
    fn use() void { // [Named.use]
        Me.tool();
    }
};
"#;
    for full in [false, true] {
        let edges = zig_edges(full, &[("this.zig", source)]);
        let calls = |mark: &str| -> Vec<_> {
            edges("this.zig", line_of(source, &format!("// [{mark}]")))
                .into_iter()
                .filter(|(kind, _, _)| kind == "CALLS")
                .map(|(_, _, to)| to)
                .collect()
        };
        assert_eq!(calls("run"), [], "full={full}");
        assert_eq!(
            calls("Named.use"),
            [("this.zig".to_string(), line_of(source, "// [Named.tool]"))],
            "full={full}"
        );
    }
}

// The line of `needle` in `source`, which must hold it once.
fn line_of(source: &str, needle: &str) -> usize {
    let found: Vec<_> = source
        .lines()
        .enumerate()
        .filter(|(_, l)| l.contains(needle))
        .map(|(i, _)| i + 1)
        .collect();
    assert_eq!(found.len(), 1, "{needle}");
    found[0]
}

// A prefix type operator before a path (`?A.Inner`, `*const A.Inner`,
// `E!A.Inner`, ...) applies to the whole path: the signature names A's
// Inner, as without the operator, never a file-level Inner, and the path
// still names it where the file declares no namesake.
#[test]
fn zig_prefix_type_operators_apply_to_the_whole_path() {
    let operators = [
        "?",
        "!",
        "E!",
        "*",
        "*const ",
        "[*]",
        "[*:0]",
        "[]",
        "[]const ",
        "[4]",
        "?*",
        "?[]const ",
        "anyerror!?*",
    ];
    for namesake in [true, false] {
        let mut source = "const A = struct {\n    const Inner = struct { x: u8 };\n};\n".to_owned();
        if namesake {
            source.push_str("const Inner = struct { x: u8 }; // file\n");
        }
        let mut spellings: Vec<(String, String)> = operators
            .iter()
            .map(|op| (format!("{op}A.Inner"), (*op).to_owned()))
            .collect();
        spellings.push(("?(A.Inner)".into(), "paren".into()));
        spellings.push(("A.Inner".into(), "none".into()));
        for (i, (ty, _)) in spellings.iter().enumerate() {
            source.push_str(&format!("fn r{i}() {ty} {{ unreachable; }}\n"));
            source.push_str(&format!("fn p{i}(x: {ty}) void {{ _ = x; }}\n"));
        }
        let of = zig_edges(true, &[("w.zig", &source)]);
        let at = |line| ("w.zig".to_owned(), line);
        let (a, inner) = (1, 2);
        for (i, (ty, op)) in spellings.iter().enumerate() {
            for (decl, kind) in [
                (format!("fn r{i}("), "RETURNS_TYPE"),
                (format!("fn p{i}("), "PARAM_TYPE"),
            ] {
                let mut want: Vec<_> = [
                    (kind, a),
                    (kind, inner),
                    ("USES_TYPE", a),
                    ("USES_TYPE", inner),
                ]
                .into_iter()
                .map(|(k, l)| (k.to_owned(), "exact".to_owned(), at(l)))
                .collect();
                want.sort_unstable();
                assert_eq!(
                    of("w.zig", line_of(&source, &decl)),
                    want,
                    "{ty} ({op}), namesake={namesake}"
                );
            }
        }
    }
}

// A member a container lacks may come from a `usingnamespace` in it. Where
// the operand names a file or a container of the workspace, directly, through
// an alias or through another `usingnamespace`, the member is looked up
// there, and a member none of them declares gives no edge (Known). An
// operand outside the repository, such as a part of `std`, brings in no
// member of the workspace: no edge (Outside).
#[test]
fn zig_usingnamespace_in_a_container_brings_in_members() {
    let plugin = "pub fn plugged() void {}\n";
    let using = r#"const std = @import("std");
const T = struct {
    pub usingnamespace @import("plugin.zig");
};
const Base = struct {
    pub fn based() void {}
};
const U = struct {
    pub usingnamespace Base;
};
const BaseAlias = Base;
const V = struct {
    pub usingnamespace BaseAlias;
};
const W = struct {
    pub usingnamespace U;
};
const X = struct {
    pub usingnamespace std.mem;
};
fn zap() void {}
fn nothere() void {}
fn viaImport() void {
    T.plugged();
}
fn viaContainer() void {
    U.based();
}
fn viaAlias() void {
    V.based();
}
fn viaTwoLevels() void {
    W.based();
}
fn viaPackage() void {
    X.zap();
}
fn viaMissing() void {
    U.nothere();
}
"#;
    let line = |needle: &str| line_of(using, needle);
    for full in [true, false] {
        let of = zig_edges(full, &[("plugin.zig", plugin), ("using.zig", using)]);
        let call = |res: &str, file: &str, at: usize| {
            vec![("CALLS".to_owned(), res.to_owned(), (file.to_owned(), at))]
        };
        let from = |name: &str| of("using.zig", line(&format!("fn {name}(")));
        assert_eq!(
            from("viaImport"),
            call("import_resolved", "plugin.zig", 1),
            "full={full}"
        );
        let based = call("exact", "using.zig", line("fn based("));
        for name in ["viaContainer", "viaAlias", "viaTwoLevels"] {
            assert_eq!(from(name), based, "{name} full={full}");
        }
        // Never the same-file `zap`.
        assert_eq!(from("viaPackage"), [], "full={full}");
        assert_eq!(from("viaMissing"), [], "full={full}");
    }
    // A container reached twice in one lookup, once finished and once again
    // from a nested container, answers the same both times: `A.k.m()` is
    // C's `m`.
    let revisit = r#"const D = struct {
    pub const C = struct {
        pub const k = struct {
            pub usingnamespace B.C;
        };
        pub fn m() void {} // C.m
    };
};
const B = struct {
    pub usingnamespace D;
};
const A = struct {
    pub usingnamespace B.C;
};
fn m() void {}
fn f() void {
    A.k.m();
}
"#;
    for full in [true, false] {
        let of = zig_edges(full, &[("revisit.zig", revisit)]);
        assert_eq!(
            of("revisit.zig", line_of(revisit, "fn f(")),
            [(
                "CALLS".to_owned(),
                "exact".to_owned(),
                ("revisit.zig".to_owned(), line_of(revisit, "// C.m"))
            )],
            "full={full}"
        );
    }
    // Many `usingnamespace` declarations at every step, here of the
    // container itself, end within a bounded number of steps with no edge.
    let cycle = format!(
        "const A = struct {{\n{}}};\nfn nope() void {{}}\nfn f() void {{\n    A.nope();\n}}\n",
        "    pub usingnamespace A;\n".repeat(10)
    );
    for full in [true, false] {
        let of = zig_edges(full, &[("cycle.zig", &cycle)]);
        assert_eq!(of("cycle.zig", line_of(&cycle, "fn f(")), [], "full={full}");
    }
}

// The three answers of a path lookup, each with its one consequence, in
// signature types and calls alike. Known: what the path names is bound.
// Outside: no edge, never a same-file namesake. Unknown: the general rules
// decide, with the edges they give without the lookup.
#[test]
fn zig_path_answers_known_outside_unknown() {
    let source = r#"const std = @import("std");
const other = @import("other");
const declared = @import("declared");
const g = @import("globals.zig");
const A = struct {
    const Inner = struct { x: u8 }; // A.Inner
};
const Inner = struct { x: u8 }; // file Inner
fn Gen(comptime X: type) type { // Gen
    return struct { v: X };
}
fn r1() Gen(u8).Inner {
    unreachable;
}
fn p1(x: Gen(u8).Inner) void {
    _ = x;
}
fn r4() (A).Inner {
    unreachable;
}
fn p4(x: ?(A).Inner) void {
    _ = x;
}
fn eql() void {} // eql
fn zap() void {}
fn register() void {} // register
fn tick() void {} // tick
const X = struct {
    pub usingnamespace std.mem;
};
fn viaStd() void {
    X.zap();
}
fn viaOther() void {
    other.eql();
}
fn viaDeclared() void {
    declared.eql();
}
const Cache = struct {
    pub fn clear(self: *Cache) void { // Cache.clear
        _ = self;
    }
};
fn local() void {
    const N = struct {
        var cache = Cache{};
    };
    N.cache.clear();
}
const Registry = struct {
    pub fn tick(self: *Registry) void {
        _ = self;
    }
};
const State = struct {
    var global: Registry = .{};
};
fn viaGlobals() void {
    g.registry.register();
}
fn viaState() void {
    State.global.tick();
}
"#;
    let globals = "pub const Reg = struct {\n    pub fn register(self: *Reg) void {\n        _ = self;\n    }\n};\npub var registry: Reg = .{};\n";
    let build = "pub fn build(b: *B) void {\n    _ = b.addModule(\"declared\", .{ .root_source_file = b.path(\"declared.zig\") });\n}\n";
    let declared = "pub fn eql() void {}\n";
    let wrap = format!(
        "const A = struct {{\n    const Inner = struct {{ x: u8 }}; // A.Inner\n}};\nconst Inner = struct {{ x: u8 }};\nfn rw() {}A.Inner {{\n    unreachable;\n}}\n",
        "?\n".repeat(10_000)
    );
    let line = |needle: &str| line_of(source, needle);
    let types = |kind: &str, to: &[usize]| {
        let mut want: Vec<_> = to
            .iter()
            .flat_map(|&l| {
                [kind, "USES_TYPE"]
                    .map(|k| (k.to_owned(), "exact".to_owned(), ("a.zig".to_owned(), l)))
            })
            .collect();
        want.sort_unstable();
        want
    };
    let of = zig_edges(
        true,
        &[
            ("a.zig", source),
            ("globals.zig", globals),
            ("build.zig", build),
            ("declared.zig", declared),
        ],
    );
    let from = |name: &str| of("a.zig", line(&format!("fn {name}(")));
    let (a, inner) = (line("const A ="), line("// A.Inner"));
    // Known: parentheses are peeled like the prefix type operators, so
    // `(A).Inner` names A's Inner, never the file-level Inner.
    assert_eq!(from("r4"), types("RETURNS_TYPE", &[a, inner]));
    assert_eq!(from("p4"), types("PARAM_TYPE", &[a, inner]));
    // Unknown: a member of a call such as `Gen(u8).Inner` keeps the edges of
    // the general rules, here A's Inner, beside the call of `Gen`.
    let call = |to: &str| {
        (
            "CALLS".to_owned(),
            "exact".to_owned(),
            ("a.zig".to_owned(), line(to)),
        )
    };
    for (name, kind) in [("r1", "RETURNS_TYPE"), ("p1", "PARAM_TYPE")] {
        let mut want = types(kind, &[inner]);
        want.push(call("// Gen"));
        want.sort_unstable();
        assert_eq!(from(name), want, "{name}");
    }
    // Unknown: past the limit of 5,000 wrappers, the general rules decide.
    // The parser reports the nesting, and still reads the signature.
    let inv = parsed(true, &[("wrap.zig", "Zig", &wrap)]);
    let codes: Vec<_> = inv.failures.iter().map(|f| f.code.as_str()).collect();
    assert_eq!(codes, ["E_PARSE_DEPTH_EXCEEDED"]);
    let wrapped = zig_edges_of(inv);
    let mut want: Vec<_> = [1, 2]
        .into_iter()
        .flat_map(|l| {
            ["RETURNS_TYPE", "USES_TYPE"]
                .map(|k| (k.to_owned(), "exact".to_owned(), ("wrap.zig".to_owned(), l)))
        })
        .collect();
    want.sort_unstable();
    assert_eq!(wrapped("wrap.zig", line_of(&wrap, "fn rw(")), want);
    // Outside: `std` through a `usingnamespace` never names a same-file
    // function.
    assert_eq!(from("viaStd"), []);
    // Unknown: a package or module, declared by a build file or not, a
    // variable of a container and a variable of an imported file keep the
    // edges of the general rules.
    assert_eq!(from("viaOther"), [call("// eql")]);
    assert_eq!(from("viaDeclared"), [call("// eql")]);
    assert_eq!(
        from("local"),
        [(
            "CALLS".to_owned(),
            "type_inferred".to_owned(),
            ("a.zig".to_owned(), line("// Cache.clear"))
        )]
    );
    assert_eq!(from("viaGlobals"), [call("// register")]);
    assert_eq!(from("viaState"), [call("// tick")]);
    // The fast profile gives the same calls, without the receiver pass.
    let of = zig_edges(
        false,
        &[
            ("a.zig", source),
            ("globals.zig", globals),
            ("build.zig", build),
            ("declared.zig", declared),
        ],
    );
    let from = |name: &str| of("a.zig", line(&format!("fn {name}(")));
    assert_eq!(from("viaStd"), []);
    assert_eq!(from("viaOther"), [call("// eql")]);
    assert_eq!(from("viaDeclared"), [call("// eql")]);
    assert_eq!(from("local"), []);
}

// A container declared in a function body is found from the innermost block
// outwards, visible from its declaration to the end of its block, as Zig
// scopes a local constant: `L.lf()` names the local L's lf, sibling blocks
// each their own K, and a container declared after the call is not visible
// there. A declaration `fn lf()` in such a container is not a call of the
// file-level `lf`, nor is a member a container lacks.
#[test]
fn zig_containers_declared_in_a_function_body_scope_by_block() {
    let source = r#"const L = struct {
    fn lf() void {} // file L
};
fn lf() void {} // file
fn outer() void {
    const L = struct {
        fn lf() void {} // outer L
    };
    L.lf();
}
fn lacks() void {
    const M = struct {
        fn other() void {}
    };
    M.lf();
}
fn siblings(x: bool) void {
    if (x) {
        const K = struct {
            fn lf() void {} // first K
        };
        K.lf();
    } else {
        const K = struct {
            fn lf() void {} // second K
        };
        K.lf();
    }
}
fn before() void {
    N.lf();
    const N = struct {
        fn lf() void {}
    };
    _ = N;
}
fn beforeOuter() void {
    L.lf();
    const L = struct {
        fn lf() void {}
    };
    _ = L;
}
fn declaresOnly() void {
    const P = struct {
        fn lf() void {}
    };
    _ = P;
}
"#;
    let line = |needle: &str| line_of(source, needle);
    for full in [true, false] {
        let of = zig_edges(full, &[("local.zig", source)]);
        let from = |name: &str| of("local.zig", line(&format!("fn {name}(")));
        let call = |res: &str, mark: &str| {
            (
                "CALLS".to_owned(),
                res.to_owned(),
                ("local.zig".to_owned(), line(mark)),
            )
        };
        // The receiver pass of the full profile binds the local L.
        let outer = if full {
            vec![call("type_inferred", "// outer L")]
        } else {
            vec![]
        };
        assert_eq!(from("outer"), outer, "full={full}");
        assert_eq!(from("lacks"), [], "full={full}");
        assert_eq!(
            from("siblings"),
            [call("exact", "// first K"), call("exact", "// second K")],
            "full={full}"
        );
        assert_eq!(from("before"), [], "full={full}");
        // The local L is declared after the call: the file-level L is the
        // one in scope there.
        assert_eq!(
            from("beforeOuter"),
            [call("exact", "// file L")],
            "full={full}"
        );
        assert_eq!(from("declaresOnly"), [], "full={full}");
    }
}

// Outside is the answer only where the repository cannot hold what a path
// names; every other path the lookup cannot resolve is Unknown, and keeps
// the edges of the general rules, as without the lookup: here the call of
// the same-file `eql`. One case per place that answers Outside, each beside
// the evidence that keeps it Outside.
#[test]
fn zig_outside_only_where_the_repository_cannot_hold_the_path() {
    let build = "pub fn build(b: *B) void {\n    _ = b;\n}\n";
    // The edges of `f` in `sub/a.zig`, which calls `m.<path>()` for
    // `const m = <root>`, beside `files`, with `edit` applied to the
    // inventory.
    let edges = |call: &str, files: &[(&str, &str)], full: bool, edit: &dyn Fn(&mut Inventory)| {
        let (root, path) = call.split_once(").").unwrap();
        let path = path.trim_end_matches("();");
        let caller = format!(
            "const m = {root});\nfn eql() void {{}} // eql\nfn f() void {{\n    m.{path}();\n}}\n"
        );
        let mut all = vec![("sub/a.zig", "Zig", caller.as_str())];
        all.extend(files.iter().map(|&(p, s)| (p, "Zig", s)));
        let mut inv = parsed(full, &all);
        edit(&mut inv);
        let of = zig_edges_of(inv);
        of("sub/a.zig", line_of(&caller, "fn f("))
    };
    let local = || {
        vec![(
            "CALLS".to_owned(),
            "exact".to_owned(),
            ("sub/a.zig".to_owned(), 2),
        )]
    };
    let none = |_: &mut Inventory| {};
    for full in [true, false] {
        // A file path above the repository's root: Outside. One in the
        // repository that names no Zig file of the workspace (a generated
        // file, a `.zon` file, a spelling that differs in case only on a
        // file system that ignores case) is Unknown.
        let up = edges(
            "@import(\"../../x.zig\").eql();",
            &[("build.zig", build)],
            full,
            &none,
        );
        assert_eq!(up, [], "full={full}");
        for import in ["../gen.zig", "missing.zig", "data.zon", "Util.zig"] {
            let call = format!("@import(\"{import}\").eql();");
            let got = edges(
                &call,
                &[
                    ("build.zig", build),
                    ("sub/util.zig", "pub fn go() void {}\n"),
                ],
                full,
                &none,
            );
            assert_eq!(got, local(), "{import} full={full}");
        }
        // A committed link beside its target names the target; a link in
        // another directory imports relative to the link: Unknown.
        let real = "pub fn eql() void {} // real\n";
        let link = |link: &'static str, target: &'static str| {
            move |inv: &mut Inventory| {
                inv.aliases.insert(link.into(), target.into());
            }
        };
        let through = edges(
            "@import(\"link.zig\").eql();",
            &[("build.zig", build), ("sub/real.zig", real)],
            full,
            &link("sub/link.zig", "sub/real.zig"),
        );
        assert_eq!(
            through,
            [(
                "CALLS".to_owned(),
                "import_resolved".to_owned(),
                ("sub/real.zig".to_owned(), 1)
            )],
            "full={full}"
        );
        let away = edges(
            "@import(\"link.zig\").eql();",
            &[("build.zig", build), ("lib/real.zig", real)],
            full,
            &link("sub/link.zig", "lib/real.zig"),
        );
        assert_eq!(away, local(), "full={full}");
        // A file such a link names may be compiled from the link's
        // directory: its relative paths, also one above the root from its
        // own place, are unknown.
        let named_away = edges(
            "@import(\"../../lib.zig\").eql();",
            &[("build.zig", build), ("lib/x/link.zig", "")],
            full,
            &|inv: &mut Inventory| {
                inv.aliases
                    .insert("lib/x/y/z/a.zig".into(), "sub/a.zig".into());
            },
        );
        assert_eq!(named_away, local(), "full={full}");
        // A file the inventory skipped has no syntax facts: Unknown.
        let skip = |inv: &mut Inventory| {
            for f in inv.files.iter_mut().filter(|f| f.path == "sub/big.zig") {
                f.skip = true;
                f.content.clear();
                f.symbols.clear();
            }
        };
        let big = [
            ("build.zig", build),
            ("sub/big.zig", "pub fn go() void {}\n"),
        ];
        assert_eq!(
            edges("@import(\"big.zig\").eql();", &big, full, &skip),
            local(),
            "full={full}"
        );
        // So does a `usingnamespace` of such a file.
        let using = "const U = struct {\n    pub usingnamespace @import(\"missing.zig\");\n};\n";
        let got = edges(
            "@import(\"u.zig\").U.eql();",
            &[("build.zig", build), ("sub/u.zig", using)],
            full,
            &none,
        );
        assert_eq!(got, local(), "full={full}");
        // `std`: Outside, unless the workspace holds a file of a standard
        // library of its own, in a directory named `std`, which a call into
        // it could bind. `builtin` is always the compiler's.
        let std_lib =
            |file: &'static str| [("build.zig", build), (file, "pub const mem = struct {};\n")];
        assert_eq!(
            edges(
                "@import(\"std\").mem.eql();",
                &[("build.zig", build), ("stdx.zig", "")],
                full,
                &none
            ),
            [],
            "full={full}"
        );
        for file in ["lib/std/std.zig", "lib/std/mem.zig", "std/os/linux.zig"] {
            let got = edges("@import(\"std\").mem.eql();", &std_lib(file), full, &none);
            assert_eq!(got, local(), "{file} full={full}");
        }
        assert_eq!(
            edges(
                "@import(\"builtin\").eql();",
                &std_lib("lib/std/std.zig"),
                full,
                &none
            ),
            [],
            "full={full}"
        );
        // A package or module: Unknown, whether or not a build file of the
        // inventory declares it, since the step that maps it to a file of
        // the repository may be in a file the inventory left out.
        let declares = "pub fn build(b: *B) void {\n    _ = b.addModule(\"core\", .{});\n}\n";
        for files in [
            &[][..],
            &[("build.zig", build)][..],
            &[("build.zig", declares)][..],
        ] {
            let got = edges("@import(\"core\").eql();", files, full, &none);
            assert_eq!(got, local(), "full={full}");
        }
    }
}

#[test]
fn php_import_clauses_follow_the_parsed_section() {
    let chosen = r"<?php namespace Shop\Billing; class Invoice { function net() {} }";
    let other = r"<?php namespace Other; class Invoice { function net() {} }";
    check(
        "PHP",
        r"<?php namespace Payment { use Shop\Billing\{Invoice /* alias */ as Bill};
        function pay(Bill $bill): Bill { $bill->net(); return new Bill(); } }",
        chosen,
        other,
        &[
            ("CALLS", "net"),
            ("USES_TYPE", "Invoice"),
            ("PARAM_TYPE", "Invoice"),
            ("RETURNS_TYPE", "Invoice"),
            ("CONSTRUCTS", "Invoice"),
        ],
    );
    for prefix in [
        r"namespace Refund;",
        "",
        r"namespace Refund; use Missing\Invoice;",
    ] {
        check(
            "PHP",
            &format!(
                r"<?php {prefix} /* use Shop\Billing\Invoice; */ function run(Invoice $x): Invoice {{ $x->net(); return new Invoice(); }}"
            ),
            chosen,
            "<?php class Other {}",
            &[],
        );
    }
}

#[test]
fn php_only_imports_preceding_the_use_are_visible() {
    let source = r"<?php namespace Checkout;
    Invoice::stamp();
    function before(Invoice $b): Invoice { $b->pay(); return new Invoice(); }
    use Shop\Invoice;
    Invoice::stamp();
    function after(Invoice $b): Invoice { $b->pay(); return new Invoice(); }";
    let rows = fixture(
        true,
        &[
            ("app.php", "PHP", source),
            (
                "shop.php",
                "PHP",
                r"<?php namespace Shop; class Invoice { function pay(){} static function stamp(){} }",
            ),
            (
                "local.php",
                "PHP",
                r"<?php namespace Checkout; class Invoice { function pay(){} static function stamp(){} }",
            ),
        ],
    );
    let mut stamps: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:app.php")
        .map(|r| r.to_id.rsplit(':').next().unwrap())
        .collect();
    stamps.sort_unstable();
    assert_eq!(stamps, ["Checkout.Invoice.stamp", "Shop.Invoice.stamp"]);
    for (caller, owner) in [
        ("Checkout.before", "Checkout.Invoice"),
        ("Checkout.after", "Shop.Invoice"),
    ] {
        for kind in [
            "PARAM_TYPE",
            "RETURNS_TYPE",
            "USES_TYPE",
            "CONSTRUCTS",
            "CALLS",
        ] {
            let actual: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == kind && r.from_id.ends_with(caller))
                .map(|r| r.to_id.rsplit(':').next().unwrap())
                .collect();
            let target = if kind == "CALLS" {
                format!("{owner}.pay")
            } else {
                owner.to_owned()
            };
            assert_eq!(actual, [target], "{caller} {kind}");
        }
    }
}

#[test]
fn cpp_includes_and_using_declarations_share_the_import_target() {
    for (spec, target) in [
        ("<near.hpp>", "src/near.hpp"),
        ("\"public.hpp\"", "include/public.hpp"),
        ("<kit/tools.hpp>", "vendor/kit/tools.hpp"),
        ("\"support.hpp\"", "test/support.hpp"),
        ("\"link.hpp\"", "actual.hpp"),
    ] {
        let mut inv = inventory(
            true,
            &[
                (target, "C++", "namespace kit { struct Gauge { int read() {return 1;} }; } using kit::Gauge;"),
                ("near.hpp", "C++", "namespace other { struct Gauge { int read() {return 0;} }; } using other::Gauge;"),
                ("unrelated.cpp", "C++", "struct Gauge { int read() {return 5;} };"),
                ("src/app.cpp", "C++", &format!("#include {spec}\nint run(Gauge& g) {{ return g.read(); }}")),
            ],
        );
        inv.aliases.insert("src/link.hpp".into(), target.into());
        let mut rows = vec![];
        super::super::resolve(&inv, &mut |r| rows.push(r));
        signature::resolve(&inv, &mut |r| rows.push(r));
        targets(
            &rows,
            "file:src/app.cpp",
            "IMPORTS",
            &format!("file:{target}"),
        );
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, ":function:run", kind, ":struct:kit.Gauge");
        }
        targets(&rows, ":function:run", "CALLS", ":method:kit.Gauge.read");
    }
}

#[test]
fn cpp_open_namespaces_participate_at_the_common_enclosing_scope() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
struct Dial { int read() {return 0;} };
namespace cabin {
    namespace panel { struct Dial { int read() {return 1;} }; }
    using namespace panel;
    int speed(Dial& d) { return d.read(); }
    namespace seat {
        struct Dial { int read() {return 2;} };
        int local(Dial& d) { return d.read(); }
    }
    namespace rear { struct Dial { int read() {return 3;} }; }
    using namespace rear;
    int ambiguous(Dial& d) { return d.read(); }
}
namespace deck {
    struct Dial { int read() {return 4;} };
    namespace bridge {
        using namespace ::cabin::panel;
        int outer(Dial& d) { return d.read(); }
    }
}
"#,
        )],
    );
    for (caller, owner) in [
        ("cabin.speed", "cabin.panel.Dial"),
        ("cabin.seat.local", "cabin.seat.Dial"),
        ("deck.bridge.outer", "deck.Dial"),
    ] {
        let from = format!(":function:{caller}");
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, &from, kind, &format!(":struct:{owner}"));
        }
        targets(&rows, &from, "CALLS", &format!(":method:{owner}.read"));
    }
    assert!(!rows
        .iter()
        .any(|r| r.from_id.ends_with(":function:cabin.ambiguous")
            && matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE" | "CALLS")));
}

#[test]
fn cpp_qualified_template_functions_keep_their_namespace() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
namespace n { template<class T> int value() { return 1; } }
namespace other { template<class T> int value() { return 2; } struct Tag {}; }
int run() { return n::value<int>(); }
int global() { return ::n::value<other::Tag>(); }
int second() { return other::value<int>(); }
"#,
        )],
    );
    targets(&rows, ":function:run", "CALLS", ":function:n.value");
    targets(&rows, ":function:global", "CALLS", ":function:n.value");
    targets(&rows, ":function:second", "CALLS", ":function:other.value");
}

#[test]
fn cpp_using_declarations_follow_namespace_imports() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
namespace a { struct S { int get() {return 1;} }; }
namespace other { struct S { int get() {return 2;} }; }
namespace b { using a::S; }
using b::S;
void consume(S& s) {}
namespace c { using ::b::S; using a::S; }
int read(c::S& s) { return s.get(); }
namespace client { using c::S; S make(S& s) { return S(); } }
"#,
        )],
    );
    for caller in [
        ":function:consume",
        ":function:read",
        ":function:client.make",
    ] {
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, caller, kind, ":struct:a.S");
        }
    }
    targets(&rows, ":function:read", "CALLS", ":method:a.S.get");
    for kind in ["RETURNS_TYPE", "CONSTRUCTS"] {
        targets(&rows, ":function:client.make", kind, ":struct:a.S");
    }
}

#[test]
fn cpp_chained_using_declarations_observe_scope_order_and_ambiguity() {
    let rows = fixture(
        true,
        &[
            (
                "base.hpp",
                "C++",
                "namespace a { struct S {}; } namespace b { using a::S; }",
            ),
            (
                "api.hpp",
                "C++",
                "#include \"base.hpp\"\nnamespace api { using b::S; }",
            ),
            (
                "app.cpp",
                "C++",
                r#"
namespace other { struct S {}; }
namespace local { void f() { using other::S; } }
namespace hidden { using local::S; void block(S&) {} }
namespace early { using api::S; }
#include "api.hpp"
namespace early { void before(S&) {} }
namespace ok { using api::S; void after(S&) {} }
namespace api { using other::S; }
namespace bad { using api::S; void ambiguous(S&) {} }
"#,
            ),
        ],
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&rows, ":function:ok.after", kind, ":struct:a.S");
    }
    for caller in ["hidden.block", "early.before", "bad.ambiguous"] {
        assert!(!rows.iter().any(|r| r.from_id.ends_with(caller)
            && matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE")));
    }
}

#[test]
fn cpp_namespace_aliases_bind_at_the_declaration_and_preserve_qualified_targets() {
    let rows = fixture(
        true,
        &[
            (
                "parts.hpp",
                "C++",
                r#"
namespace works::parts {
    struct Pin { int size() { return 1; } static void check() {} };
    void stamp() {}
}
namespace depot = ::works /* separator */ ::parts;
namespace supply { namespace stock = depot; using stock::Pin; using stock::stamp; }
"#,
            ),
            (
                "app.cpp",
                "C++",
                r#"
namespace other { struct Pin {}; void stamp() {} }
void before() { depot::stamp(); }
#include "parts.hpp"
namespace api = supply;
void direct(depot::Pin& p) { depot::stamp(); }
void chained(api::stock::Pin& p) { api::stock::stamp(); }
int read(api::Pin& p) { return p.size(); }
void imported() { using api::Pin; Pin::check(); }
void local() { namespace depot = other; depot::stamp(); }
void absolute() { namespace depot = other; ::depot::stamp(); }
void saved() { namespace save = depot; namespace depot = other; save::stamp(); }
void outside() { depot::stamp(); }
void missing() { namespace api = other; api::stock::stamp(); }
"#,
            ),
        ],
    );
    for caller in ["direct", "chained", "read"] {
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(
                &rows,
                &format!(":function:{caller}"),
                kind,
                ":struct:works.parts.Pin",
            );
        }
    }
    for caller in ["direct", "chained", "absolute", "saved", "outside"] {
        targets(
            &rows,
            &format!(":function:{caller}"),
            "CALLS",
            ":function:works.parts.stamp",
        );
    }
    targets(&rows, ":function:local", "CALLS", ":function:other.stamp");
    targets(
        &rows,
        ":function:read",
        "CALLS",
        ":method:works.parts.Pin.size",
    );
    targets(
        &rows,
        ":function:imported",
        "CALLS",
        ":method:works.parts.Pin.check",
    );
    for caller in [":function:before", ":function:missing"] {
        assert!(!rows
            .iter()
            .any(|r| r.from_id.ends_with(caller) && r.kind == "CALLS"));
    }
}

#[test]
fn cpp_aliases_bind_before_later_namespaces_and_keep_visible_prototypes() {
    let rows = fixture(
        true,
        &[(
            "order.cpp",
            "C++",
            r#"
namespace store { void send(); struct Box; }
namespace client {
    namespace saved = store;
    namespace store { void send() {} struct Box {}; }
    void run(saved::Box& item) { saved::send(); }
}
namespace store { void send() {} struct Box {}; }
"#,
        )],
    );
    targets(
        &rows,
        ":function:client.run",
        "CALLS",
        ":function:store.send",
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&rows, ":function:client.run", kind, ":struct:store.Box");
    }
}

#[test]
fn cpp_header_aliases_bind_before_later_namespaces_in_the_same_header() {
    let rows = fixture(
        true,
        &[
            (
                "names.hpp",
                "C++",
                r#"
namespace a { void f() {} struct Item {}; }
namespace b {
    namespace saved = a;
    namespace a { void f() {} struct Item {}; }
    namespace recent = a;
}
"#,
            ),
            (
                "client.cpp",
                "C++",
                r#"#include "names.hpp"
void first(b::saved::Item&) { b::saved::f(); }
void second(b::recent::Item&) { b::recent::f(); }
"#,
            ),
        ],
    );
    for (caller, owner) in [("first", "a"), ("second", "b.a")] {
        let from = format!(":function:{caller}");
        targets(&rows, &from, "CALLS", &format!(":function:{owner}.f"));
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, &from, kind, &format!(":struct:{owner}.Item"));
        }
    }
}

#[test]
fn cpp_included_forwards_make_later_definitions_visible_only_after_the_include() {
    let rows = fixture(
        true,
        &[
            ("api.h", "C++", "namespace n { void helper(); class Impl; }"),
            (
                "impl.cpp",
                "C++",
                r#"
namespace n { void before(Impl&) { helper(); } }
#include "api.h"
namespace n {
    void run(Impl&) { helper(); }
    void helper() {}
    class Impl {};
}
"#,
            ),
        ],
    );
    targets(
        &rows,
        ":function:n.run",
        "CALLS",
        ":impl.cpp:function:n.helper",
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&rows, ":function:n.run", kind, ":impl.cpp:class:n.Impl");
    }
    assert!(!rows
        .iter()
        .any(|r| r.from_id.ends_with(":function:n.before")
            && matches!(r.kind.as_str(), "CALLS" | "PARAM_TYPE" | "USES_TYPE")));
}

#[test]
fn cpp_nested_headers_resume_lookup_in_the_including_file() {
    let rows = fixture(
        true,
        &[
            (
                "names.hpp",
                "C++",
                r#"#pragma once
namespace hub { namespace early = api; }
#include "inner.hpp"
namespace hub { namespace late = api; }
"#,
            ),
            (
                "inner.hpp",
                "C++",
                r#"#pragma once
#include "names.hpp"
namespace hub::api { void send() {} }
namespace n { struct Part; void work(); }
"#,
            ),
            (
                "app.cpp",
                "C++",
                r#"namespace api { void send() {} }
#include "names.hpp"
void first() { hub::early::send(); }
void second() { hub::late::send(); }
namespace n { void run(Part&) { work(); } void work() {} struct Part {}; }
"#,
            ),
        ],
    );
    targets(
        &rows,
        ":function:first",
        "CALLS",
        ":app.cpp:function:api.send",
    );
    targets(
        &rows,
        ":function:second",
        "CALLS",
        ":inner.hpp:function:hub.api.send",
    );
    targets(
        &rows,
        ":function:n.run",
        "CALLS",
        ":app.cpp:function:n.work",
    );
    for kind in ["PARAM_TYPE", "USES_TYPE"] {
        targets(&rows, ":function:n.run", kind, ":app.cpp:struct:n.Part");
    }
}

#[test]
fn cpp_transitive_directives_follow_visible_paths_once_and_preserve_overloads() {
    let rows = fixture(
        true,
        &[(
            "routes.cpp",
            "C++",
            r#"
namespace source { struct Item {}; void send(int) {} void send(double) {} }
namespace other { struct Item {}; void send(int) {} }
namespace via = source;
namespace left { using namespace via; }
namespace right { using via::Item; using via::send; }
namespace hub {}
namespace relay { using namespace hub; using namespace left; using namespace right; }
void before() { using namespace hub; send(1); }
namespace hub { using namespace relay; }
void after() { using namespace hub; send(1); }
void qualified(hub::Item&) { hub::send(1); }
namespace panel { using hub::Item; using hub::send; }
void saved(panel::Item&) { panel::send(1); }
namespace hub { using namespace other; }
void ambiguous() { using namespace hub; send(1); }
void mixed(hub::Item&) { hub::send(1); }
void imported() { using namespace hub; using other::send; send(1); }
"#,
        )],
    );
    for caller in [":function:after", ":function:qualified", ":function:saved"] {
        let calls: Vec<_> = rows
            .iter()
            .filter(|r| r.from_id.ends_with(caller) && r.kind == "CALLS")
            .collect();
        assert_eq!(calls.len(), 1, "{caller} {calls:?}");
        assert_eq!(calls[0].resolution, "type_inferred");
        assert!(calls[0]
            .to_id
            .ends_with(":function:source.send#sig:57bbad25521c743d"));
    }
    for caller in [":function:qualified", ":function:saved"] {
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, caller, kind, ":struct:source.Item");
        }
    }
    targets(&rows, ":function:imported", "CALLS", ":function:other.send");
    for caller in [":function:before", ":function:ambiguous", ":function:mixed"] {
        assert!(
            !rows.iter().any(|r| r.from_id.ends_with(caller)
                && matches!(r.kind.as_str(), "CALLS" | "USES_TYPE" | "PARAM_TYPE")),
            "{caller}"
        );
    }
}

#[test]
fn cpp_transitive_directives_respect_each_common_scope_and_qualified_hiding() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
namespace external { void open() {} void close() {} }
namespace area {
    void open() {}
    namespace route { using namespace external; }
    namespace gate {
        using namespace route;
        void enter() { open(); }
        void exit() { close(); }
    }
    namespace route { void close() {} }
}
void direct() { area::route::close(); }
namespace first { namespace view = external; }
namespace second { namespace view = area; }
void ambiguous() { using namespace first; using namespace second; view::open(); }
"#,
        )],
    );
    targets(
        &rows,
        ":function:area.gate.enter",
        "CALLS",
        ":function:area.open",
    );
    targets(
        &rows,
        ":function:area.gate.exit",
        "CALLS",
        ":function:external.close",
    );
    targets(
        &rows,
        ":function:direct",
        "CALLS",
        ":function:area.route.close",
    );
    assert!(!rows
        .iter()
        .any(|r| r.from_id.ends_with(":function:ambiguous") && r.kind == "CALLS"));
}

#[test]
fn cpp_qualified_template_types_keep_their_namespace_and_skip_arguments() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
namespace other { template<class T> struct Box { int size() {return 1;} }; }
namespace n { template<class T> struct Box { int size() {return 2;} }; }
void consume(n::Box<int> b) {}
::n::Box<int> keep(::n::Box<int>& b) { b.size(); return b; }
"#,
        )],
    );
    for caller in [":function:consume", ":function:keep"] {
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            targets(&rows, caller, kind, ":struct:n.Box");
        }
    }
    targets(&rows, ":function:keep", "RETURNS_TYPE", ":struct:n.Box");
    targets(&rows, ":function:keep", "CALLS", ":method:n.Box.size");
}

#[test]
fn cpp_included_usings_bind_signatures_construction_and_calls_in_source_order() {
    let rows = fixture(
        true,
        &[
            (
                "src/types.hpp",
                "C++",
                r#"#pragma once
#include "public.hpp"
namespace coast { struct Parcel { int weight() {return 3;} }; }
namespace other { struct Parcel { int weight() {return 4;} }; struct Box {}; }
using coast::Parcel;
void local() { using other::Box; }
"#,
            ),
            (
                "src/public.hpp",
                "C++",
                "#pragma once\n#include \"types.hpp\"\n",
            ),
            ("types.hpp", "C++", "using other::Parcel;"),
            (
                "src/use.cpp",
                "C++",
                r#"void before(Parcel& p) {}
// #include "../types.hpp"
#if 0
#include "../types.hpp"
#endif
#include "public.hpp"
Parcel send(Parcel& p) { p.weight(); return Parcel(); }
void hidden(Box& b) {}
void overrideHere() { using other::Parcel; Parcel p; p.weight(); }
"#,
            ),
            ("unrelated.cpp", "C++", "void unrelated(Parcel& p) {}"),
        ],
    );
    for kind in [
        "PARAM_TYPE",
        "USES_TYPE",
        "RETURNS_TYPE",
        "CONSTRUCTS",
        "CALLS",
    ] {
        let name = if kind == "CALLS" {
            "coast.Parcel.weight"
        } else {
            "coast.Parcel"
        };
        targets(&rows, ":function:send", kind, name);
    }
    targets(
        &rows,
        ":function:overrideHere",
        "CALLS",
        "other.Parcel.weight",
    );
    for caller in ["before", "hidden", "unrelated"] {
        assert!(
            !rows
                .iter()
                .any(|r| r.from_id.ends_with(&format!(":function:{caller}"))
                    && matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE" | "CALLS")),
            "{caller}: {rows:?}"
        );
    }
}

#[test]
fn cpp_header_namespace_imports_are_visible_only_in_their_owner() {
    let rows = fixture(
        true,
        &[
            ("source.hpp", "C++", "namespace east {struct Crate {}; int cost() {return 4;}} namespace shop {using east::Crate; using namespace east;}"),
            ("other.hpp", "C++", "namespace west {struct Crate {}; int cost() {return 2;}} namespace shop {using west::Crate; using namespace west;}"),
            ("app.cpp", "C++", "#include \"source.hpp\"\nnamespace shop {int use(Crate& c) {return cost();}}\nvoid outside(Crate& c) {}\n#include \"other.hpp\"\nnamespace shop {int ambiguous(Crate& c) {return cost();}}"),
        ],
    );
    targets(&rows, ":function:shop.use", "PARAM_TYPE", "east.Crate");
    targets(&rows, ":function:shop.use", "CALLS", "east.cost");
    for caller in [":function:outside", ":function:shop.ambiguous"] {
        assert!(
            !rows.iter().any(|r| r.from_id.ends_with(caller)
                && matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE" | "CALLS")),
            "{rows:?}"
        );
    }
}

#[test]
fn cpp_out_of_line_scope_uses_the_declarator_without_changing_the_short_id() {
    let rows = fixture(
        true,
        &[
            ("desk.hpp", "C++", "namespace depot { struct Slip {}; int reserve() {return 1;} struct Desk { int open(Slip&); }; }"),
            ("else.hpp", "C++", "namespace other { struct Slip {}; int reserve() {return 2;} }"),
            ("app.cpp", "C++", "#include \"desk.hpp\"\nint depot::Desk::open(Slip& s) {return reserve();}"),
        ],
    );
    targets(&rows, "app.cpp:function:open", "PARAM_TYPE", "depot.Slip");
    // The written qualifier also references Desk. Neither type may
    // resolve to a namesake from the other namespace.
    let uses: HashSet<_> = rows
        .iter()
        .filter(|r| r.from_id.ends_with("app.cpp:function:open") && r.kind == "USES_TYPE")
        .map(|r| r.to_id.as_str())
        .collect();
    assert_eq!(
        uses,
        HashSet::from([
            ":C++:desk.hpp:struct:depot.Desk",
            ":C++:desk.hpp:struct:depot.Slip",
        ])
    );
    targets(&rows, "app.cpp:function:open", "CALLS", "depot.reserve");
}

#[test]
fn cpp_inline_function_owners_allow_elision_but_do_not_open_siblings() {
    let rows = fixture(
        true,
        &[(
            "app.cpp",
            "C++",
            r#"
namespace api { inline namespace v1 { int value() {return 1;} } }
namespace api { namespace hidden { int value() {return 2;} } }
int short_call() {return api::value();}
int explicit_call() {return api::v1::value();}
int other_call() {return api::hidden::value();}
"#,
        )],
    );
    for name in [":function:short_call", ":function:explicit_call"] {
        targets(&rows, name, "CALLS", "api.v1.value");
    }
    targets(&rows, ":function:other_call", "CALLS", "api.hidden.value");
}

#[test]
fn cpp_forward_class_keys_bind_only_one_matching_definition() {
    for key in ["struct", "class"] {
        let source = format!("namespace n {{ {key} S; struct S {{ int read() {{return 3;}} }}; int use(S& s) {{ return s.read(); }} }}");
        let rows = fixture(true, &[("one.cpp", "C++", &source)]);
        for kind in ["USES_TYPE", "PARAM_TYPE"] {
            targets(&rows, ":function:n.use", kind, ":struct:n.S");
        }
        targets(&rows, ":function:n.use", "CALLS", ":method:n.S.read");
        let rows = fixture(
            true,
            &[
                ("one.cpp", "C++", &source),
                ("two.cpp", "C++", "namespace n {struct S {};}"),
            ],
        );
        assert!(
            !rows.iter().any(|r| r.from_id.ends_with(":function:n.use")
                && matches!(r.kind.as_str(), "USES_TYPE" | "PARAM_TYPE" | "CALLS")),
            "{rows:?}"
        );
    }
}

#[test]
fn cpp_site_recovery_failure_preserves_plain_calls_and_the_diagnostic() {
    let mut inv = inventory(
        true,
        &[(
            "one.cpp",
            "C++",
            "int first() {return 1;}\nint second() {return first();}\n",
        )],
    );
    inv.files[0].namespace_sites = Err(Box::new(Diagnostic {
        file_path: "one.cpp".into(),
        code: "E_PARSE_TIMEOUT".into(),
        ..Default::default()
    }))
    .into();
    let mut rows = Vec::new();
    let failures = super::super::resolve_masked_with_sites(
        &inv,
        &mut |r| rows.push(r),
        &HashMap::new(),
        &HashSet::new(),
        None,
        Default::default(),
    );
    targets(&rows, ":function:second", "CALLS", ":function:first");
    assert!(failures
        .iter()
        .any(|d| d.code == "E_PARSE_TIMEOUT" && d.file_path == "one.cpp"));
}

#[test]
fn cpp_top_level_initializer_uses_its_lexical_namespace() {
    for global in ["", "int fee() {return 0;}"] {
        let source =
            format!("{global}\nnamespace shop {{ int fee() {{return 1;}} int cost=fee(); }}");
        let rows = fixture(true, &[("run.cpp", "C++", &source)]);
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.starts_with("file:"))
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect();
        assert_eq!(targets, ["shop.fee"], "{global}");
    }
}

#[test]
fn cpp_a_forward_declaration_does_not_hide_the_class_definition() {
    let rows = fixture(
        true,
        &[
            ("first.hpp", "C++", "namespace shop { class Invoice; }"),
            (
                "bill.hpp",
                "C++",
                "namespace shop { class Invoice { public: void pay() {} }; }",
            ),
            ("other.hpp", "C++", "namespace other { class Invoice {}; }"),
            (
                "app.cpp",
                "C++",
                "using shop::Invoice; void run(Invoice& b) { b.pay(); }",
            ),
        ],
    );
    for kind in ["PARAM_TYPE", "USES_TYPE", "CALLS"] {
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == kind && r.from_id.ends_with(":function:run"))
            .map(|r| r.to_id.as_str())
            .collect();
        let end = if kind == "CALLS" {
            "bill.hpp:method:shop.Invoice.pay"
        } else {
            "bill.hpp:class:shop.Invoice"
        };
        assert_eq!(targets.len(), 1, "{kind} {targets:?}");
        assert!(targets[0].ends_with(end), "{kind} {targets:?}");
    }
}

// Compare the entire call set, including the absence of edges from
// ambiguous and shadowed sites. Keep cross-file targets explicit.
fn cpp_call_edges<'a>(rows: &'a [Relation], file: &str) -> Vec<(&'a str, &'a str, &'a str)> {
    let prefix = format!(":C++:{file}:");
    let mut calls: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS")
        .map(|r| {
            (
                r.from_id.trim_start_matches(&prefix),
                r.to_id.trim_start_matches(&prefix),
                r.resolution.as_str(),
            )
        })
        .collect();
    calls.sort_unstable();
    calls
}

#[test]
fn cpp_argument_lookup_uses_the_visible_type_at_each_call() {
    let source = r#"
namespace n { struct C {}; void consume(C&) {} }
void run(n::C& c) { consume(c); }
namespace other { struct C {}; void consume(C&) {} }
void local() { n::C c; consume(c); }
void imported() { using n::C; C c; { using other::C; consume(c); } }
void both(n::C& c) { { other::C c; consume(c); } consume(c); }
struct Handler { void consume(n::C&) {} void invoke(n::C& c) { consume(c); } };
void qualified(n::C& c) { n::consume(c); }
"#;
    let rows = fixture(true, &[("adl.cpp", "C++", source)]);
    assert_eq!(
        cpp_call_edges(&rows, "adl.cpp"),
        [
            ("function:both", "function:n.consume", "type_inferred"),
            ("function:both", "function:other.consume", "type_inferred"),
            ("function:imported", "function:n.consume", "type_inferred"),
            ("function:local", "function:n.consume", "type_inferred"),
            (
                "function:qualified",
                "function:n.consume",
                "import_resolved"
            ),
            ("function:run", "function:n.consume", "type_inferred"),
            (
                "method:Handler.invoke",
                "method:Handler.consume",
                "type_inferred"
            ),
        ]
    );
}

#[test]
fn cpp_argument_lookup_requires_complete_inheritance() {
    let source = r#"
namespace n { struct C {}; void update(C&) {} }
#include "support.hpp"
struct W : ext::Base { void f(n::C& c) { update(c); } void later(n::C& c); };
void W::later(n::C& c) { update(c); }
struct Child : W { void run(n::C& c) { update(c); } };
struct Empty {};
struct Mixed : Empty, ext::Base { void run(n::C& c) { update(c); } };
struct NoBase { void good(n::C& c) { update(c); } };
struct Complete : public Empty { void good(n::C& c) { update(c); } };
struct Parent { void update(n::C&) {} };
struct Inherited : Parent { void run(n::C& c) { update(c); } };
void free_call(n::C& c) { update(c); }
"#;
    let rows = fixture(true, &[("lookup.cpp", "C++", source)]);
    assert_eq!(
        cpp_call_edges(&rows, "lookup.cpp"),
        [
            ("function:free_call", "function:n.update", "type_inferred"),
            ("method:Complete.good", "function:n.update", "type_inferred"),
            (
                "method:Inherited.run",
                "method:Parent.update",
                "type_inferred"
            ),
            ("method:NoBase.good", "function:n.update", "type_inferred"),
        ]
    );
}

#[test]
fn cpp_argument_lookup_respects_the_included_header_base() {
    let rows = fixture(
        true,
        &[
            (
                "support.hpp",
                "C++",
                "namespace ext { struct Base { void update(n::C&) {} }; }",
            ),
            (
                "lookup.cpp",
                "C++",
                r#"
namespace n { struct C {}; void update(C&) {} }
#include "support.hpp"
struct W : ext::Base {
    void inherited(n::C& c) { update(c); }
    void explicit_call(n::C& c) { n::update(c); }
};
void free_call(n::C& c) { update(c); }
"#,
            ),
        ],
    );
    assert_eq!(
        cpp_call_edges(&rows, "lookup.cpp"),
        [
            ("function:free_call", "function:n.update", "type_inferred"),
            (
                "method:W.explicit_call",
                "function:n.update",
                "import_resolved"
            ),
            (
                "method:W.inherited",
                ":C++:support.hpp:method:ext.Base.update",
                "type_inferred"
            ),
        ]
    );
}

#[test]
fn cpp_argument_lookup_rejects_dependent_bases_even_with_indexed_namesakes() {
    let source = r#"
namespace n { struct C {}; void update(C&) {} }
struct T {};
template<class T> struct Direct : T { void f(n::C& c) { update(c); } };
template<class T> struct Base {};
template<class T> struct Derived : Base<T> { void f(n::C& c) { update(c); } };
struct Plain : T { void f(n::C& c) { update(c); } };
template<class U = T> struct Known : T { void f(n::C& c) { update(c); } };
"#;
    let rows = fixture(true, &[("dependent.cpp", "C++", source)]);
    assert_eq!(
        cpp_call_edges(&rows, "dependent.cpp"),
        [
            ("method:Known.f", "function:n.update", "type_inferred"),
            ("method:Plain.f", "function:n.update", "type_inferred"),
        ]
    );
}

#[test]
fn cpp_argument_lookup_requires_one_visible_associated_target() {
    let rows = fixture(
        true,
        &[
            (
                "adl.cpp",
                "C++",
                r#"
namespace n { struct C {}; void consume(C&) {} }
namespace other { struct D {}; void unrelated(n::C&) {} }
void shadow(n::C& c) { { int c = 0; consume(c); } }
void unknown(n::C& c) { consume(missing); }
void wrong(n::C& c) { unrelated(c); }
void late(n::C& c) { later(c); }
namespace n { void later(C&) {} void pair(C&, other::D&) {} }
namespace other { void pair(n::C&, D&) {} }
void ambiguous(n::C& c, other::D& d) { pair(c, d); }
void hidden(n::C& c) { int consume = 0; consume(c); }
void prototype(n::C& c) { void consume(n::C&); consume(c); }
void partial(n::C& c) { pair(c, missing); }
void conflict(n::C& c) { using other::consume; consume(c); }
void invisible(n::C& c) { elsewhere(c); }
void control(n::C& c) { consume(c); }
"#,
            ),
            (
                "separate.cpp",
                "C++",
                "namespace n { struct C; void elsewhere(C&) {} }",
            ),
        ],
    );
    assert_eq!(
        cpp_call_edges(&rows, "adl.cpp"),
        [("function:control", "function:n.consume", "type_inferred"),]
    );
}

#[test]
fn cpp_argument_lookup_uses_included_declarations_and_ignores_unrelated_namesakes() {
    let rows = fixture(
        true,
        &[
            (
                "items.hpp",
                "C++",
                "namespace shop { struct Item {}; void send(Item&) {} }",
            ),
            (
                "order.cpp",
                "C++",
                r#"
#include "items.hpp"
namespace spare { void send(shop::Item&) {} }
void post(shop::Item& item) { send(item); }
void explicit_call(shop::Item& item) { spare::send(item); }
"#,
            ),
        ],
    );
    assert_eq!(
        cpp_call_edges(&rows, "order.cpp"),
        [
            (
                "function:explicit_call",
                "function:spare.send",
                "import_resolved"
            ),
            (
                "function:post",
                ":C++:items.hpp:function:shop.send",
                "type_inferred"
            ),
        ]
    );
}

#[test]
fn cpp_argument_lookup_does_not_guess_parameter_types_or_overloads() {
    let rows = fixture(
        true,
        &[(
            "proof.cpp",
            "C++",
            r#"
namespace n {
struct C {}; struct D {};
void same(C&) {} void different(D&) {} void raw(int) {}
void overload(C&) {} void overload(D&) {} void two(C&, C&) {}
void mixed(C&, int) {} void expects_ptr(C*) {}
void early(C&) {}
}
void earliest(n::C& c) { early(c); }
namespace n { void early(D&) {} }
void test(n::C& c) { same(c); different(c); raw(c); overload(c); two(c); mixed(c); expects_ptr(c); }
void isptr(n::C* c) { same(c); }
void nested(n::C& c) { auto f = [](int c) { same(c); }; }
void pointer(n::C& c, void (*same)(n::C&)) { same(c); }
void loop(n::C& c) { for (int c = 0; c < 1; ++c) { same(c); } }
void condition(n::C& c) { if (int c = 1) same(c); }
void range(n::C& c) { for (auto c : values) { same(c); } }
void inner(int c) { { n::C c; same(c); } }
void after(n::C& c) { { int same; } same(c); }
void mix(n::C& c) { two(c, c); }
"#,
        )],
    );
    assert_eq!(
        cpp_call_edges(&rows, "proof.cpp"),
        [
            ("function:after", "function:n.same", "type_inferred"),
            (
                "function:earliest",
                "function:n.early#sig:dfee395e41f73be8",
                "type_inferred"
            ),
            ("function:inner", "function:n.same", "type_inferred"),
            ("function:mix", "function:n.two", "type_inferred"),
            ("function:test", "function:n.same", "type_inferred"),
        ]
    );
}

#[test]
fn cpp_failed_aggregate_paths_preserve_the_usable_owner_and_diagnostics() {
    for (source, errors) in [
        ("struct Outer { struct Inner; }; struct Outer::@Inner { void hit() {} struct Child {}; };", 1),
        ("struct Outer { template<class> struct Inner; }; template<> struct Outer::template Inner<int> { void hit() {} struct Child {}; };", 0),
    ] {
        let inv = parsed(true, &[("plain.cpp", "C++", source)]);
        let mut ids: Vec<_> = inv.files[0].symbols.iter().map(|s| s.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, [
            ":C++:plain.cpp:method:Inner.hit",
            ":C++:plain.cpp:struct:Inner",
            ":C++:plain.cpp:struct:Inner.Child",
            ":C++:plain.cpp:struct:Outer",
        ]);
        assert_eq!(inv.failures.len(), errors);
        assert!(inv.failures.iter().all(|f| f.code == "E_PARSE_ERROR"));
    }
}

#[test]
fn cpp_qualified_class_definition_owns_its_members_outside_the_namespace() {
    let source = r#"
namespace n { class C; }
namespace other { class C { public: void hit() {} }; }
class n::C { public: void hit() {} };
void use(n::C& c) { c.hit(); }
"#;
    let mut inv = inventory(true, &[("owner.cpp", "C++", source)]);
    let mut rows = Vec::new();
    crate::symbols::structural(&mut inv, &mut |r| rows.push(r));
    super::super::resolve(&inv, &mut |r| rows.push(r));
    signature::resolve(&inv, &mut |r| rows.push(r));
    for (kind, expected) in [
        ("PARAM_TYPE", ":class:n.C"),
        ("USES_TYPE", ":class:n.C"),
        ("CALLS", ":method:n.C.hit"),
    ] {
        let ids: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == kind && r.from_id.ends_with(":function:use"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(ids, [format!(":C++:owner.cpp{expected}")], "{kind}");
    }
    targets(&rows, ":class:n.C", "CONTAINS", ":method:n.C.hit");
}

#[test]
fn cpp_out_of_line_nested_type_uses_the_locally_declared_owner() {
    let source = r#"
class Outer { public: class Inner; };
class Outer::Inner { public: struct Detail {}; void hit() {} };
class Inner { public: void hit() {} };
void use(Outer::Inner& obj) { obj.hit(); }
void other(Inner& obj) { obj.hit(); }
"#;
    let rows = fixture(true, &[("owner.cpp", "C++", source)]);
    targets(&rows, ":function:use", "PARAM_TYPE", ":class:Outer.Inner");
    targets(&rows, ":function:use", "CALLS", ":method:Outer.Inner.hit");
    targets(&rows, ":function:other", "CALLS", ":method:Inner.hit");
}

#[test]
fn cpp_definition_of_an_included_member_uses_its_class_path() {
    let rows = fixture(
        true,
        &[
            ("Widget.hpp", "C++", "class Widget { public: class Impl; };"),
            (
                "widget.cpp",
                "C++",
                r#"
#include "Widget.hpp"
class Widget::Impl { public: void m() {} };
void use(Widget::Impl& obj) { obj.m(); }
"#,
            ),
        ],
    );
    targets(
        &rows,
        ":function:use",
        "PARAM_TYPE",
        ":widget.cpp:class:Widget.Impl",
    );
    targets(
        &rows,
        ":function:use",
        "CALLS",
        ":widget.cpp:method:Widget.Impl.m",
    );
}

#[test]
fn cpp_nested_header_references_select_the_definition() {
    for (outer, name) in [
        (
            "class Outer { public: class Inner; };",
            "Outer.Inner.Detail",
        ),
        ("namespace Outer { class Inner; }", "Inner.Detail"),
    ] {
        let mut files = [
            ("outer.hpp", "C++", outer),
            (
                "inner.hpp",
                "C++",
                "#include \"outer.hpp\"\nclass Outer::Inner { public: class Detail; };",
            ),
            (
                "detail.cpp",
                "C++",
                r#"#include "inner.hpp"
class Outer::Inner::Detail { public: void run() {} };
void use(Outer::Inner::Detail& obj) { obj.run(); }"#,
            ),
        ];
        // Reverse the input without relocating the quoted include paths.
        for _ in 0..2 {
            let rows = fixture(true, &files);
            targets(
                &rows,
                ":function:use",
                "PARAM_TYPE",
                &format!(":detail.cpp:class:{name}"),
            );
            targets(
                &rows,
                ":function:use",
                "CALLS",
                &format!(":detail.cpp:method:{name}.run"),
            );
            files.reverse();
        }
    }
}

#[test]
fn cpp_definition_after_an_included_forward_keeps_its_short_id() {
    let rows = fixture(
        true,
        &[
            ("box.hpp", "C++", "namespace n { class C; }"),
            (
                "box.cpp",
                "C++",
                r#"
#include "box.hpp"
class n::C { public: void hit() {} };
void use(n::C& c) { c.hit(); }
"#,
            ),
            (
                "other.cpp",
                "C++",
                "namespace other { class C { public: void hit() {} }; }",
            ),
        ],
    );
    targets(&rows, ":function:use", "PARAM_TYPE", ":box.cpp:class:C");
    targets(&rows, ":function:use", "CALLS", ":box.cpp:method:C.hit");
}

#[test]
fn cpp_qualified_definition_does_not_shadow_the_global_class() {
    let source = r#"
#include "box.hpp"
class n::C { public: void hit(); };
void n::C::hit() {}
class C { public: void local() {} };
void use(n::C& c) { c.hit(); }
void plain(C& c) { c.local(); }
"#;
    let rows = fixture(
        true,
        &[
            ("box.hpp", "C++", "namespace n { class C; }"),
            ("box.cpp", "C++", source),
        ],
    );
    targets(&rows, ":function:use", "CALLS", ":box.cpp:function:hit");
    targets(&rows, ":function:plain", "CALLS", ":box.cpp:method:C.local");
}

#[test]
fn cpp_relative_aggregate_owner_includes_the_enclosing_namespace_once() {
    let source = r#"
namespace outer {
namespace inner { struct Box; }
struct inner::Box { void open(); };
void inner::Box::open() {}
void use(inner::Box& b) { b.open(); }
}
"#;
    let rows = fixture(true, &[("box.cpp", "C++", source)]);
    targets(
        &rows,
        ":function:outer.use",
        "PARAM_TYPE",
        ":struct:outer.inner.Box",
    );
    targets(
        &rows,
        ":function:outer.use",
        "CALLS",
        ":function:outer.inner.Box.open",
    );
}

#[test]
fn cpp_plain_member_call_retains_same_file_evidence() {
    let rows = fixture(
        true,
        &[(
            "plain.cpp",
            "C++",
            "struct S { void f() {} void run() { f(); } };",
        )],
    );
    let calls: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":method:S.run"))
        .collect();
    assert_eq!(calls.len(), 1);
    let call = calls[0];
    assert!(call.to_id.ends_with(":method:S.f"));
    assert_eq!(call.resolution, "exact");
    assert_eq!(call.relation_scope, "file");
    assert_eq!(call.confidence, 0.92);
}

#[test]
fn cpp_member_lookup_uses_the_namespace_in_an_included_header() {
    let header = r#"
namespace other { struct Meter { void read() {} }; }
namespace station { struct Meter { void read() {} void run(); }; }
"#;
    let source = r#"
#include "meter.hpp"
void station::Meter::run() { read(); }
"#;
    let rows = fixture(
        true,
        &[("meter.hpp", "C++", header), ("meter.cpp", "C++", source)],
    );
    targets(
        &rows,
        ":function:run",
        "CALLS",
        ":method:station.Meter.read",
    );
}

#[test]
fn cpp_qualified_overload_set_excludes_other_owners() {
    let source = r#"
namespace shop { int fee(int x) {return x;} int fee(double x) {return 2;} }
namespace other { int fee(int x) {return x;} }
namespace shop { struct Desk { static int tax(int); static int tax(double); }; }
namespace other { struct Desk { static int tax(int); }; }
int run() { return shop::fee(2); }
int charge() { return shop::Desk::tax(3); }
"#;
    let rows = fixture(true, &[("app.cpp", "C++", source)]);
    for (caller, target) in [
        (":function:run", ":function:shop.fee#sig:"),
        (":function:charge", ":method:shop.Desk.tax#sig:"),
    ] {
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(caller))
            .collect();
        // The integer argument selects the free function. The static
        // method keeps both overloads within the qualified owner.
        let (count, resolution) = if caller.ends_with(":run") {
            (1, "type_inferred")
        } else {
            (2, "name_only")
        };
        assert_eq!(targets.len(), count, "{caller} {targets:?}");
        for r in targets {
            assert!(r.to_id.contains(target), "{r:?}");
            assert_eq!(r.resolution, resolution);
        }
    }
}

#[test]
fn cpp_class_members_hide_namespace_functions_at_each_call_site() {
    let source = r#"
namespace other { int read() { return 0; } }
namespace yard {
int read() { return 1; }
struct Meter {
    int read() { return 2; }
    int local() { return read(); }
    int qualified() { return yard::read(); }
    int imported() { using other::read; return read(); }
};
int outside() { return read(); }
}
"#;
    let rows = fixture(true, &[("meter.cpp", "C++", source)]);
    targets(
        &rows,
        ":method:yard.Meter.local",
        "CALLS",
        ":method:yard.Meter.read",
    );
    targets(
        &rows,
        ":method:yard.Meter.qualified",
        "CALLS",
        ":function:yard.read",
    );
    targets(
        &rows,
        ":method:yard.Meter.imported",
        "CALLS",
        ":function:other.read",
    );
    targets(
        &rows,
        ":function:yard.outside",
        "CALLS",
        ":function:yard.read",
    );
    let returned: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "DATA_FLOWS" && r.to_id.ends_with(":method:yard.Meter.local"))
        .map(|r| r.from_id.as_str())
        .collect();
    assert_eq!(returned, [":C++:meter.cpp:method:yard.Meter.read"]);
}

#[test]
fn cpp_inherited_members_hide_namespace_functions_without_guessing_between_bases() {
    let source = r#"
namespace yard {
void signal() {}
struct Base { void signal() {} };
struct Relay : Base {};
struct Child : Relay { void send() { signal(); } void repeat(); };
void Child::repeat() { signal(); }
struct Local : Base { void signal() {} void send() { signal(); } };
struct Other { void signal() {} };
struct Mixed : Base, Other { void send() { signal(); } };
}
"#;
    let rows = fixture(true, &[("signal.cpp", "C++", source)]);
    for caller in [":method:yard.Child.send", ":function:yard.Child.repeat"] {
        targets(&rows, caller, "CALLS", ":method:yard.Base.signal");
    }
    targets(
        &rows,
        ":method:yard.Local.send",
        "CALLS",
        ":method:yard.Local.signal",
    );
    assert!(
        !rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.from_id.ends_with(":method:yard.Mixed.send")),
        "{rows:?}"
    );
}

#[test]
fn cpp_deduced_shadow_keeps_its_qualified_type_until_the_block_ends() {
    let source = r#"
namespace first { struct Bill { void pay() {} }; }
namespace second { struct Bill { void pay() {} }; }
void inner(first::Bill& b) { { auto b = second::Bill(); b.pay(); } }
void local() { first::Bill b; { auto b = second::Bill{}; b.pay(); } }
void both(first::Bill& b) { { auto b = second::Bill(); b.pay(); } b.pay(); }
void nested(first::Bill& b) {
    { auto b = second::Bill(); { first::Bill b; b.pay(); } }
}
"#;
    let rows = fixture(true, &[("bill.cpp", "C++", source)]);
    targets(&rows, ":function:inner", "CALLS", ":method:second.Bill.pay");
    targets(&rows, ":function:local", "CALLS", ":method:second.Bill.pay");
    targets(&rows, ":function:nested", "CALLS", ":method:first.Bill.pay");
    let mut calls: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:both"))
        .map(|r| r.to_id.as_str())
        .collect();
    calls.sort_unstable();
    assert_eq!(
        calls,
        [
            ":C++:bill.cpp:method:first.Bill.pay",
            ":C++:bill.cpp:method:second.Bill.pay"
        ]
    );
}

#[test]
fn cpp_factory_shadow_uses_the_return_scope_and_expires_with_the_block() {
    let source = r#"
namespace n {
struct Client { void send() {} };
Client make() { return {}; }
void same(Client& c) { { auto c = make(); c.send(); } }
}
namespace outer {
struct Client { void send() {} void after() {} };
Client make() { return {}; }
void run(Client& c) { { auto c = n::make(); c.send(); } c.after(); }
void restored(Client& c) { { auto c = n::make(); } c.send(); }
void locals() { auto c = make(); { auto c = n::make(); c.send(); } c.after(); }
}
"#;
    let rows = fixture(true, &[("client.cpp", "C++", source)]);
    let methods = |caller: &str| {
        let mut names: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(caller))
            .filter_map(|r| r.to_id.split_once(":method:").map(|(_, name)| name))
            .collect();
        names.sort_unstable();
        names
    };
    assert_eq!(methods(":function:n.same"), ["n.Client.send"]);
    assert_eq!(
        methods(":function:outer.run"),
        ["n.Client.send", "outer.Client.after"]
    );
    assert_eq!(methods(":function:outer.restored"), ["outer.Client.send"]);
    assert_eq!(
        methods(":function:outer.locals"),
        ["n.Client.send", "outer.Client.after"]
    );
}

#[test]
fn cpp_factory_shadow_requires_a_unique_factory_and_return_type() {
    let source = r#"
namespace n {
struct Client { void send() {} };
Client make() { return {}; }
Client make(int i = 0) { return {}; }
auto opaque() { return Client{}; }
Client create() { return {}; }
void ambiguous(Client& c) { { auto c = make(); c.send(); } }
void unknown(Client& c) { { auto c = opaque(); c.send(); } }
void blocked(Client& c) { { auto c = missing::make(); c.send(); } }
void hidden(Client& c, Client& create) { { auto c = create(); c.send(); } }
}
"#;
    let rows = fixture(true, &[("client.cpp", "C++", source)]);
    assert!(
        !rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id.ends_with(".send")),
        "{rows:?}"
    );
}

#[test]
fn cpp_unknown_shadow_cannot_borrow_an_outer_receiver() {
    let source = r#"
namespace shop { struct Bill { void pay() {} }; }
struct Other { void pay() {} };
Other factory();
void run(shop::Bill& b) { { auto b = factory(); b.pay(); } }
void copy(shop::Bill& b, Other& other) { { auto b = other; b.pay(); } }
"#;
    let rows = fixture(true, &[("bill.cpp", "C++", source)]);
    assert!(
        !rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id.ends_with(":method:shop.Bill.pay")),
        "{rows:?}"
    );
}

#[test]
fn cpp_local_shadowing_applies_to_every_declarator() {
    let source = r#"
namespace first { struct Bill { void pay() {} }; }
namespace second { struct Bill { void pay() {} }; }
void run(first::Bill& b) { { second::Bill a, b; b.pay(); } }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    let targets: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:run"))
        .map(|r| r.to_id.rsplit(':').next().unwrap())
        .collect();
    assert_eq!(targets, ["second.Bill.pay"]);
}

#[test]
fn cpp_methods_sharing_a_declaration_keep_their_own_parameter_types() {
    let source = r#"
namespace first { struct Bill {}; }
namespace second { struct Bill {}; }
namespace shop { struct Desk { void buy(first::Bill), refund(second::Bill); }; }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    for (method, owner) in [("buy", "first.Bill"), ("refund", "second.Bill")] {
        let id = format!(":method:shop.Desk.{method}#sig:");
        for kind in ["PARAM_TYPE", "USES_TYPE"] {
            let targets: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == kind && r.from_id.contains(&id))
                .map(|r| r.to_id.rsplit(':').next().unwrap())
                .collect();
            assert_eq!(targets, [owner], "{method} {kind}");
        }
        assert!(
            !rows
                .iter()
                .any(|r| r.kind == "CALLS" && r.from_id.contains(&id)),
            "{method}"
        );
    }
}

#[test]
fn cpp_parsed_calls_include_unparenthesized_new_and_qualified_namesakes() {
    let source = r#"
namespace first { class Bill {}; int fee() { return 3; } }
namespace second { class Bill {}; int fee() { return first::fee(); } }
using first::Bill;
Bill* make() { return new Bill; }
Bill* empty() { return new Bill{}; }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    for (caller, kind, owner) in [
        ("second.fee", "CALLS", "first.fee"),
        ("make", "CONSTRUCTS", "first.Bill"),
        ("empty", "CONSTRUCTS", "first.Bill"),
    ] {
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == kind && r.from_id.ends_with(caller))
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect();
        assert_eq!(targets, [owner], "{caller} {kind}");
    }
}

#[test]
fn cpp_using_selects_type_in_signatures_construction_and_calls() {
    let chosen =
        "namespace shop::billing { class Invoice { public: int amount() { return 7; } }; }";
    let other = "namespace returns { class Invoice { public: int amount() { return 2; } }; }";
    for using in [
        "using shop::billing::Invoice;",
        "using namespace shop::billing;",
    ] {
        check(
            "C++",
            &format!(
                "{using}\nInvoice issue(Invoice& bill) {{ bill.amount(); return Invoice(); }}"
            ),
            chosen,
            other,
            &[
                ("CALLS", "amount"),
                ("USES_TYPE", "Invoice"),
                ("PARAM_TYPE", "Invoice"),
                ("RETURNS_TYPE", "Invoice"),
                ("CONSTRUCTS", "Invoice"),
            ],
        );
    }
    for absent in [
        "using absent::Invoice;",
        "using shop::billing::Invoice; using returns::Invoice;",
        "// using shop::billing::Invoice;",
        "const char* text = \"using shop::billing::Invoice;\";",
    ] {
        check(
            "C++",
            &format!(
                "{absent}\nInvoice issue(Invoice& bill) {{ bill.amount(); return Invoice(); }}"
            ),
            chosen,
            other,
            &[],
        );
    }
}

#[test]
fn cpp_qualified_parameters_and_nested_using_keep_their_declared_types() {
    let source = r#"
namespace first { struct Invoice { int net() {return 2;} }; int tax() {return 3;} }
namespace second { struct Invoice { int net() {return 5;} }; int tax() {return 7;} }
using first::Invoice;
int both(first::Invoice& a, second::Invoice& b) { return a.net()+b.net(); }
int local() { using second::Invoice; Invoice bill; return bill.net() + second::tax(); }
int outer(Invoice& bill) { using second::Invoice; return bill.net() + first::tax(); }
"#;
    let rows = fixture(true, &[("app.cpp", "C++", source)]);
    let targets = |caller: &str, kind: &str| {
        let mut actual: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == kind && r.from_id.ends_with(caller))
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect();
        actual.sort_unstable();
        actual
    };
    assert_eq!(
        targets(":function:both", "PARAM_TYPE"),
        ["first.Invoice", "second.Invoice"]
    );
    assert_eq!(
        targets(":function:both", "CALLS"),
        ["first.Invoice.net", "second.Invoice.net"]
    );
    assert_eq!(
        targets(":function:local", "CALLS"),
        ["second.Invoice.net", "second.tax"]
    );
    assert_eq!(
        targets(":function:outer", "CALLS"),
        ["first.Invoice.net", "first.tax"]
    );
}

#[test]
fn cpp_class_alias_keeps_both_type_references_beside_namespaced_namesake() {
    let rows = fixture(
        true,
        &[
            (
                "client.cpp",
                "C++",
                "struct Rate {\n using Amount = int;\n};\nstruct Bill { Rate::Amount total(); };",
            ),
            ("other.cpp", "C++", "namespace other { struct Amount {}; }"),
        ],
    );
    for kind in ["USES_TYPE", "RETURNS_TYPE"] {
        let mut targets = rows
            .iter()
            .filter(|r| r.kind == kind && r.from_id.contains(":method:Bill.total"))
            .inspect(|r| {
                if r.to_id.ends_with(":type:Rate.Amount") {
                    assert_eq!(r.resolution, "exact", "{kind}");
                    assert_eq!(r.relation_scope, "file", "{kind}");
                }
            })
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect::<Vec<_>>();
        targets.sort_unstable();
        assert_eq!(targets, ["Rate", "Rate.Amount"], "{kind}");
    }
}

#[test]
fn cpp_nearer_declarations_hide_outer_imports_and_absolute_paths_bypass_them() {
    let source = r#"
namespace primary { struct Bill { void pay() {} static void mark() {} }; }
namespace shop {
    void before(Bill b) { b.pay(); }
    using primary::Bill;
    namespace local {
        struct Bill { void pay() {} static void mark() {} };
        void inside(Bill b) { b.pay(); Bill::mark(); }
        void absolute(::primary::Bill b) { b.pay(); ::primary::Bill::mark(); }
    }
}
namespace shop { void reopened(Bill b) { b.pay(); Bill::mark(); } }
namespace shopfront { void outside(Bill b) { b.pay(); } }
namespace nearby { void local() { using primary::Bill; Bill::mark(); } }
namespace nearby { void later(Bill b) { b.pay(); } }
namespace orders { using namespace primary; }
namespace orders { void again(Bill b) { b.pay(); Bill::mark(); } }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    for (caller, owner) in [
        ("shop.local.inside", "shop.local.Bill"),
        ("shop.local.absolute", "primary.Bill"),
        ("shop.reopened", "primary.Bill"),
        ("orders.again", "primary.Bill"),
    ] {
        let mut actual = rows
            .iter()
            .filter(|r| {
                r.from_id.ends_with(caller) && matches!(r.kind.as_str(), "PARAM_TYPE" | "CALLS")
            })
            .map(|r| r.to_id.rsplit(':').next().unwrap())
            .collect::<Vec<_>>();
        actual.sort_unstable();
        assert_eq!(
            actual,
            [
                owner.to_owned(),
                format!("{owner}.mark"),
                format!("{owner}.pay")
            ],
            "{caller}"
        );
    }
    for caller in ["shop.before", "shopfront.outside", "nearby.later"] {
        assert!(
            !rows.iter().any(|r| r.from_id.ends_with(caller)
                && matches!(r.kind.as_str(), "CALLS" | "PARAM_TYPE" | "USES_TYPE")),
            "{caller}"
        );
    }
}

#[test]
fn cpp_return_flow_uses_only_the_call_in_the_return_statement() {
    let source = r#"
namespace first { int value() { return 3; } }
namespace second { int value() { return 5; } }
int total() {
    { using first::value; value(); }
    { using second::value; return value(); }
}
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    let mut calls: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:total"))
        .map(|r| r.to_id.rsplit(':').next().unwrap())
        .collect();
    calls.sort_unstable();
    assert_eq!(calls, ["first.value", "second.value"]);
    let returns: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "DATA_FLOWS" && r.to_id.ends_with(":function:total"))
        .map(|r| r.from_id.rsplit(':').next().unwrap())
        .collect();
    assert_eq!(returns, ["second.value"]);
}

#[test]
fn cpp_qualified_static_call_selects_the_matching_out_of_line_definition() {
    let source = r#"
namespace first { struct Invoice { static int tax(); }; int Invoice::tax() { return 3; } }
namespace second { struct Invoice { static int tax(); }; int Invoice::tax() { return 5; } }
int total() { return second::Invoice::tax(); }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    let calls: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:total"))
        .map(|r| r.to_id.as_str())
        .collect();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(
        calls[0].ends_with(":function:second.Invoice.tax"),
        "{calls:?}"
    );
}

#[test]
fn cpp_using_controls_static_calls_and_the_named_constructor() {
    let source = r#"
namespace shop { struct Bill { Bill() {} static int tax() {return 7;} }; }
namespace alt { struct Bill { Bill() {} static int tax() {return 2;} }; }
using shop::Bill;
int run() { auto bill = new Bill(); return Bill::tax(); }
"#;
    let rows = fixture(true, &[("consumer.cpp", "C++", source)]);
    let mut targets: Vec<_> = rows
        .iter()
        .filter(|r| {
            r.from_id.ends_with(":function:run")
                && matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS")
        })
        .map(|r| (r.kind.as_str(), r.to_id.rsplit(':').next().unwrap()))
        .collect();
    targets.sort_unstable();
    assert_eq!(
        targets,
        [
            ("CALLS", "shop.Bill.Bill"),
            ("CALLS", "shop.Bill.tax"),
            ("CONSTRUCTS", "shop.Bill")
        ]
    );
}
