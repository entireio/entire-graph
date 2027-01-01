//! Exercise the production parser, IDs and resolver together.
use super::*;

fn fixture(language: &str, path: &str, source: &str) -> Inventory {
    let inv = parse_fixture(language, path, source);
    assert!(inv.failures.is_empty(), "{path}: {:?}", inv.failures);
    inv
}

fn parse_fixture(language: &str, path: &str, source: &str) -> Inventory {
    let mut inv = Inventory {
        key: "repo".into(),
        full: true,
        files: vec![File {
            id: format!("repo:file:{path}"),
            path: path.into(),
            language: language.into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    populate_with_options(&mut inv, 1, false);
    inv
}

fn declarations(language: &str, path: &str, source: &str, expected: &str) {
    let inv = fixture(language, path, source);
    let symbols = &inv.files[0].symbols;
    let ids: HashSet<_> = symbols.iter().map(|s| &s.id).collect();
    assert_eq!(ids.len(), symbols.len(), "{path} duplicate ID");
    let mut got = symbols
        .iter()
        .map(|s| {
            if let Some((scope, _)) = s.qualified_name.rsplit_once('.') {
                assert!(
                    symbols
                        .iter()
                        .any(|p| p.qualified_name == scope && p.id == s.container_id),
                    "{path} orphaned {}",
                    s.qualified_name
                );
            }
            format!("{}:{}", s.kind, s.qualified_name)
        })
        .collect::<Vec<_>>();
    let mut want = expected.split_whitespace().collect::<Vec<_>>();
    got.sort();
    want.sort();
    assert_eq!(got, want, "{path}");
}

#[test]
fn csharp_nested_types_keep_their_declaring_type() {
    declarations(
        "C#",
        "Store.cs",
        r#"namespace Shop {
    class Store {
        public int record() => 1;
        public class Record {
            public int m() => 2;
            public struct Detail { public int read() => 3; }
            public interface Reader { int Read(); }
            public record Item { public class Extra {} }
            public delegate void Handler();
        }
    }
    class Other { public class Record { public int m() => 4; } }
}"#,
        "class:Store method:Store.record class:Store.Record method:Store.Record.m \
         struct:Store.Record.Detail method:Store.Record.Detail.read \
         interface:Store.Record.Reader method:Store.Record.Reader.Read \
         class:Store.Record.Item class:Store.Record.Item.Extra type:Store.Record.Handler \
         class:Other class:Other.Record method:Other.Record.m",
    );
}

#[test]
fn csharp_directives_preserve_the_nearest_declaring_type() {
    declarations(
        "C#",
        "Store.cs",
        r#"class Store {
#region Records
    class Record {
#if DEBUG
        class Detail { public void Read() {} }
#endif
    }
#endregion
    class Sibling {}
}"#,
        "class:Store class:Store.Record class:Store.Record.Detail \
         method:Store.Record.Detail.Read class:Store.Sibling",
    );
}

#[test]
fn kotlin_nested_classes_keep_their_declaring_type() {
    declarations(
        "Kotlin",
        "Store.kt",
        "class Store {\n    fun record() = 1\n    class Record {\n        fun m() = 2\n        inner class Detail {\n            fun read() = m()\n        }\n    }\n    fun local() {\n        class Local {\n            fun run() = 3\n        }\n    }\n}\n",
        "class:Store method:Store.record class:Store.Record method:Store.Record.m \
         class:Store.Record.Detail method:Store.Record.Detail.read method:Store.local \
         class:Local method:Local.run",
    );
    let inline = fixture(
        "Kotlin",
        "Both.kt",
        "class A { class Record { fun m() {} } }\nclass B { class Record { fun m() = 2 } }\n",
    );
    let names = inline.files[0]
        .symbols
        .iter()
        .map(|s| {
            assert_eq!(s.start_line, s.end_line);
            (s.qualified_name.as_str(), s.start_line)
        })
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            ("A", 1),
            ("A.Record", 1),
            ("A.Record.m", 1),
            ("B", 2),
            ("B.Record", 2),
            ("B.Record.m", 2),
        ]
    );
}

#[test]
fn kotlin_nested_classes_require_the_owner_of_their_body() {
    declarations(
        "Kotlin",
        "Owners.kt",
        r#"enum class Color {
    RED {
        class EntryLocal {
            fun test() = 1
        }
    };
    class Palette
}
object Registry {
    class Item
}
class C {
    companion object {
        class Factory
    }
    fun create() = object {
        class AnonymousLocal {
            fun run() = 2
        }
    }
}
"#,
        "enum:Color field:Color.RED class:EntryLocal method:EntryLocal.test class:Color.Palette \
         class:Registry class:Registry.Item class:C class:C.Companion class:C.Companion.Factory \
         method:C.create class:AnonymousLocal method:AnonymousLocal.run",
    );
}

#[test]
fn kotlin_nested_class_retry_keeps_malformed_input_diagnostic() {
    let inv = parse_fixture(
        "Kotlin",
        "Bad.kt",
        "class A { class B { fun f() = 1 } }\nfun broken() { if (true) { call() } else { val x = } }\n",
    );
    assert!(
        inv.failures.iter().any(|f| {
            f.code == "E_PARSE_ERROR"
                && f.file_path == "Bad.kt"
                && f.detail.contains("line 1 column 1")
        }),
        "{:?}",
        inv.failures
    );
}

#[test]
fn constructors_enums_and_requirements() {
    declarations("C#", "Decl.cs",
        "public delegate int Compute(int input);\npartial class Worker { public Worker(int x) {} static Worker() {} }\npartial class Worker { public void Run() {} }\nenum Tone { Low, High = 2 }",
        "type:Compute class:Worker class:Worker method:Worker.Worker method:Worker.Worker method:Worker.Run enum:Tone field:Tone.Low field:Tone.High");
    declarations("Kotlin", "Decl.kt",
        "class Worker(val x: Int) {\n init { print(x) }\n constructor() : this(0)\n companion object { fun create() = Worker() }\n}\nobject Registry {\n fun get() = Worker()\n}\nenum class Tone { LOW, HIGH }\n",
        "class:Worker method:Worker.constructor method:Worker.constructor field:Worker.x method:Worker.init class:Worker.Companion method:Worker.Companion.create class:Registry method:Registry.get enum:Tone field:Tone.LOW field:Tone.HIGH");
    declarations("PHP", "Decl.php",
        "<?php\ntrait Shared { function log() {} }\nconst INIT = 1, OTHER = 2;\nclass Worker { use Shared; public const FIRST = 1, LAST = 2; public function __construct() {} }\nenum Tone: string { case Low = 'low'; case High = 'high'; }",
        "trait:Shared method:Shared.log variable:INIT variable:OTHER class:Worker variable:Worker.FIRST variable:Worker.LAST method:Worker.__construct enum:Tone field:Tone.Low field:Tone.High");
    declarations("Swift", "Decl.swift",
        "typealias Name = String\nprotocol Face {\n var name: String { get }\n func run(_ value: Int) -> Bool\n init()\n associatedtype Item\n}\nclass Worker {\n init() {}\n deinit {}\n}\nenum Tone { case low, high(Int) }\n",
        "type:Name protocol:Face field:Face.name method:Face.run method:Face.init type:Face.Item class:Worker method:Worker.init method:Worker.deinit enum:Tone field:Tone.low field:Tone.high");
}

#[test]
fn values_unions_and_object_members() {
    declarations("Go", "values.go",
        "package demo\nconst (\n A, B = 1, 2\n _ = 3\n C = 4\n)\nvar (\n count, size int\n)\nfunc sample() { var local int; _ = local }\n",
        "variable:A variable:B variable:C variable:count variable:size function:sample");
    for (lang, path) in [("C", "value.c"), ("C++", "value.cpp")] {
        declarations(
            lang,
            path,
            "union Value { int i; double d; };\nunion Value *value;\n",
            "union:Value field:Value.i field:Value.d",
        );
    }
    declarations("JavaScript", "api.js",
        "const registry = { size: 2, get() {}, set: x => x, name: function() {}, nested: { run() {} }, 'code': 1, value };\n",
        "variable:registry field:registry.size method:registry.get method:registry.set method:registry.name field:registry.nested method:registry.nested.run field:registry.code field:registry.value");
    declarations("TypeScript", "log.ts",
        "function Log<T extends Constructor>(Base: T) { return class extends Base { log() {} }; }\nconst Named = <T extends Constructor>(Base: T) => class extends Base { name() {} };\n",
        "function:Log class:Log method:Log.log function:Named class:Named method:Named.name");
}

fn relations(inv: &Inventory, kinds: &[&str]) -> Vec<String> {
    let mut got = Vec::new();
    let name = |id: &str| {
        inv.files
            .iter()
            .flat_map(|f| &f.symbols)
            .find(|s| s.id == id)
            .map(|s| s.qualified_name.clone())
            .unwrap_or_else(|| id.to_owned())
    };
    edges::resolve(inv, &mut |r| {
        if kinds.contains(&r.kind.as_str()) {
            got.push(format!(
                "{}:{}:{}",
                name(&r.from_id),
                r.kind,
                name(&r.to_id)
            ));
        }
    });
    got.sort();
    got
}

#[test]
fn java_member_types_keep_their_declaring_type() {
    declarations(
        "Java",
        "Store.java",
        r#"class Store {
    int record() { return 1; }
    static class Record {
        void m() { class Local { void run() {} } }
        class Detail { void read() {} }
    }
    enum Mode { ONE; class Detail {} }
    interface Group { class Detail {} }
    @interface Mark { class Detail {} }
    record Pair(int x) { class Detail {} }
    Object anonymous = new Object() { class Hidden {} };
}
class Other { class Record { void m() {} } }"#,
        "class:Store method:Store.record class:Store.Record method:Store.Record.m \
         class:Local method:Local.run class:Store.Record.Detail method:Store.Record.Detail.read \
         enum:Store.Mode field:Store.Mode.ONE class:Store.Mode.Detail \
         interface:Store.Group class:Store.Group.Detail annotation:Store.Mark class:Store.Mark.Detail \
         class:Store.Pair class:Store.Pair.Detail field:Store.anonymous class:Hidden \
         class:Other class:Other.Record method:Other.Record.m",
    );
}

#[test]
fn nominal_bases_match_java_control() {
    let cases = [
        ("Java", "Types.java", "class Base {}\ninterface Face {}\nclass Worker extends Base implements Face {}"),
        ("Kotlin", "Types.kt", "open class Base<T>\ninterface Face\nclass Worker(val x: Int): Base<Int>(), Face\n"),
        ("Kotlin", "Types.kt", "open class Base<T>\ninterface Face\nclass Worker(val ok: Boolean = 1 < 2): Base<Int>(), Face\n"),
        ("Scala", "Types.scala", "class Base[A]\ntrait Face\nclass Worker[A <: Any](ok: Boolean = 1 < 2) extends Base[Int] with Face\n"),
        ("Scala", "Types.scala", "class Base[A]\ntrait Face\nclass Worker(x: Int) extends Base[Int] with Face\n"),
        ("Dart", "types.dart", "class Base {}\nabstract class Face {}\nclass Worker extends Base implements Face {}\n"),
        ("Swift", "Types.swift", "class Base {}\nprotocol Face {}\nclass Worker: Base, Face {}\n"),
        ("Objective-C", "Types.m", "@protocol Face\n@end\n@interface Base\n@end\n@interface Worker : Base <Face>\n@end\n"),
        ("C++", "types.cpp", "class Base {};\nclass Worker : public virtual Base {};\n"),
        ("Julia", "types.jl", "abstract type Base{T} end\nstruct Worker <: Base{Int}\n value::Int\nend\n"),
        ("Go", "types.go", "package demo\ntype Base struct{}\ntype Other struct{}\ntype Worker struct{ *Base; Value Other }\n"),
        ("Go", "types.go", "package demo\ntype Base interface{ Get() }\ntype Worker interface{ Base; Set() }\n"),
        ("Go", "types.go", "package demo\ntype Base[T any] struct{}\ntype Worker[T any] struct{ Base[T] }\n"),
    ];
    for (lang, path, src) in cases {
        let mut want = vec!["Worker:EXTENDS:Base", "Worker:INHERITS:Base"];
        if src.contains("Face") {
            want.insert(1, "Worker:IMPLEMENTS:Face");
        }
        assert_eq!(
            relations(
                &fixture(lang, path, src),
                &["EXTENDS", "IMPLEMENTS", "INHERITS"]
            ),
            want,
            "{lang}"
        );
    }
}

#[test]
fn python_module_constant_declarations() {
    for (source, expected) in [
        ("X = 1", "variable:X"),
        ("X: int = 1", "variable:X"),
        ("X: int", ""),
        ("X = f()", ""),
        ("A, B = 1, 2", ""),
        ("Mixed_Name = 1", ""),
        ("class C:\n    X = 1", "class:C field:C.X"),
        ("def f():\n    X = 1", "function:f"),
    ] {
        declarations("Python", "mod.py", source, expected);
    }
}

#[test]
fn python_evaluated_class_expressions_exclude_method_bodies() {
    let mut inv = fixture("Python", "worker.py", "from helpers import decorate\ndef register(cls): pass\ndef build(): pass\ndef meta(): pass\ndef inside(): pass\n@register\n@decorate()\nclass Worker:\n    x: meta() = build()\n    def run(self):\n        return inside()\n");
    // Relations are resolved without the field symbols, see `resolve_runtime`.
    let inv = edges::python_fields::Detached::new(&mut inv);
    assert_eq!(
        relations(&inv, &["CALLS"]),
        [
            "Worker.run:CALLS:inside",
            "Worker:CALLS:build",
            "Worker:CALLS:external:symbol:helpers.decorate",
            "Worker:CALLS:meta",
            "Worker:CALLS:register"
        ]
    );
}

#[test]
fn python_nested_classes_keep_their_declaring_type() {
    declarations(
        "Python",
        "shop.py",
        r#"class Store:
    def record(self): pass
    @decorate
    class Record:
        def m(self):
            def helper(): pass
            class Local:
                def run(self): pass
        class Detail:
            def read(self): pass
class Other:
    class Record:
        def m(self): pass
"#,
        "class:Store method:Store.record class:Store.Record method:Store.Record.m \
         function:Store.Record.m.helper class:Local method:Local.run \
         class:Store.Record.Detail method:Store.Record.Detail.read \
         class:Other class:Other.Record method:Other.Record.m",
    );
}

#[test]
fn python_class_decorator_is_not_a_child_declaration() {
    let mut inv = fixture(
        "Python",
        "worker.py",
        "def register(): pass\n@register()\nclass Worker:\n    def register(self): pass\n",
    );
    for full in [false, true] {
        inv.full = full;
        assert_eq!(relations(&inv, &["CALLS"]), ["Worker:CALLS:register"]);
    }
}

#[test]
fn mixin_factories_are_not_external_type_parameters() {
    let inv = fixture(
        "TypeScript",
        "types.ts",
        "class Root {}\nfunction Log<T extends Constructor>(Base: T) { return class extends Base { log() {} }; }\nclass Worker extends Log(Root) {}\n",
    );
    assert_eq!(
        relations(&inv, &["EXTENDS", "INHERITS"]),
        [
            "Worker:EXTENDS:Log",
            "Worker:EXTENDS:Root",
            "Worker:INHERITS:Log",
            "Worker:INHERITS:Root"
        ]
    );
}

#[test]
fn constructor_types_and_go_constraints_are_not_bases() {
    for (lang, path, src) in [
        (
            "Kotlin",
            "Worker.kt",
            "class Value\nclass Worker(val x: Value)\n",
        ),
        (
            "Go",
            "worker.go",
            "package demo\ntype Value int\ntype Worker interface { Value | string }\n",
        ),
    ] {
        assert!(relations(
            &fixture(lang, path, src),
            &["EXTENDS", "INHERITS", "IMPLEMENTS"]
        )
        .is_empty());
    }
}

#[test]
fn vue_groups_keep_existing_method_names() {
    declarations(
        "JavaScript",
        "mixin.js",
        "export const paging = { methods: { advance() {} } };",
        "variable:paging method:advance",
    );
    declarations(
        "JavaScript",
        "store.js",
        "const actions = { save() {} }; export default { namespaced: true, actions };",
        "method:save",
    );
    declarations(
        "JavaScript",
        "ordinary.js",
        "const actions = { save() {} };",
        "method:save",
    );
    declarations(
        "JavaScript",
        "arrow.js",
        "const actions = { save: () => {} };",
        "variable:actions method:actions.save",
    );
}

#[test]
fn primary_constructor_does_not_call_itself() {
    let inv = fixture("Kotlin", "Worker.kt", "class Worker(x: Int) {}\n");
    assert!(relations(&inv, &["CALLS", "CONSTRUCTS"]).is_empty());
}

#[test]
fn object_binding_is_limited_to_top_level_callable_tables() {
    declarations("JavaScript", "buttons.jsx",
        "const Menu = { Choice() {}, child: { Nested() {} } }; export const actions = { save() {} };",
        "method:Choice method:Nested variable:actions method:save");
    declarations("JavaScript", "locals.js",
        "{ const local = { save: () => {} }; }\nconst labels = { locale: { text: 'hello' }, rows: [{ x: 1 }] };", "");
    declarations("JavaScript", "registry.js",
        "export const registry = { save: () => {}, data: { labels: { x: 1 }, arr: [{ z: 2 }] }, rows: [{ k: 0 }] };",
        "variable:registry method:registry.save field:registry.data field:registry.rows");
}

#[test]
fn large_config_does_not_expand_data_or_hide_late_methods() {
    let data = (0..2000)
        .map(|i| format!("k{i}: {{ rows: [{{x: 1}}] }},"))
        .collect::<String>();
    declarations(
        "JavaScript",
        "data.js",
        &format!("const data = {{ {data} }};"),
        "",
    );
    let inv = fixture(
        "JavaScript",
        "config.js",
        &format!("const config = {{ {data} save: () => {{}} }};"),
    );
    let symbols = &inv.files[0].symbols;
    assert_eq!(symbols.len(), 66);
    assert!(symbols
        .iter()
        .any(|s| s.qualified_name == "config.save" && s.kind == "method"));
    assert!(symbols
        .iter()
        .all(|s| s.qualified_name.matches('.').count() <= 1));
}

#[test]
fn external_kotlin_and_swift_bases_use_declaration_syntax() {
    let kinds = ["EXTENDS", "INHERITS", "IMPLEMENTS"];
    let kotlin = fixture("Kotlin", "Types.kt",
        "class Job : Runnable\nclass Task(val x: Int) : Base<Int>(x, x), Runnable\ninterface Composite : Runnable\n");
    assert_eq!(
        relations(&kotlin, &kinds),
        [
            "Composite:EXTENDS:external:type:Runnable",
            "Composite:INHERITS:external:type:Runnable",
            // Without parentheses or a declaration, a class's supertype may
            // be a class or an interface: only the neutral relation is known.
            "Job:INHERITS:external:type:Runnable",
            "Task:EXTENDS:external:type:Base",
            "Task:INHERITS:external:type:Base",
            "Task:INHERITS:external:type:Runnable",
        ]
    );
    let swift = fixture("Swift", "Types.swift",
        "struct Point: Equatable {}\nenum Tone: String, Codable { case high }\nclass Worker: NSObject, Runnable {}\n");
    assert_eq!(
        relations(&swift, &kinds),
        [
            "Point:IMPLEMENTS:external:type:Equatable",
            "Tone:IMPLEMENTS:external:type:Codable",
            "Tone:IMPLEMENTS:external:type:String",
            "Worker:EXTENDS:external:type:NSObject",
            "Worker:IMPLEMENTS:external:type:Runnable",
            "Worker:INHERITS:external:type:NSObject",
        ]
    );
}

fn kotlin_files(files: &[(&str, &str)]) -> Inventory {
    kotlin_inventory(files, 1)
}

fn kotlin_inventory(files: &[(&str, &str)], workers: usize) -> Inventory {
    let mut inv = Inventory {
        key: "repo".into(),
        full: true,
        files: files
            .iter()
            .map(|(path, source)| File {
                id: format!("repo:file:{path}"),
                path: (*path).into(),
                language: if path.ends_with(".java") {
                    "Java"
                } else {
                    "Kotlin"
                }
                .into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    populate_with_options(&mut inv, workers, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv
}

#[test]
fn kotlin_supertype_without_parentheses_takes_its_kind_from_the_declaration() {
    let kinds = ["EXTENDS", "INHERITS", "IMPLEMENTS", "OVERRIDES"];
    let base = "package k\nopen class Base { open fun f() {} }\ninterface Marker { fun m() }\n";
    let child = "package k\nclass Child : Base, Marker {\n    constructor() : super()\n    override fun f() {}\n    override fun m() {}\n}\n";
    let want = [
        "Child.f:OVERRIDES:Base.f",
        "Child.m:OVERRIDES:Marker.m",
        "Child:EXTENDS:Base",
        "Child:IMPLEMENTS:Marker",
        "Child:INHERITS:Base",
    ];
    let same_file = format!("{base}{}", child.trim_start_matches("package k\n"));
    assert_eq!(
        relations(&kotlin_files(&[("k/One.kt", &same_file)]), &kinds),
        want,
        "same file"
    );
    let cross_file = kotlin_files(&[("k/Base.kt", base), ("k/Child.kt", child)]);
    assert_eq!(relations(&cross_file, &kinds), want, "cross file");
    // The constructor-call spelling is the control and stays unchanged.
    let paren = child.replace(
        ": Base, Marker {\n    constructor() : super()\n",
        ": Base(), Marker {\n",
    );
    for inv in [
        kotlin_files(&[(
            "k/One.kt",
            &format!("{base}{}", paren.trim_start_matches("package k\n")),
        )]),
        kotlin_files(&[("k/Base.kt", base), ("k/Child.kt", &paren)]),
    ] {
        assert_eq!(relations(&inv, &kinds), want, "parenthesized control");
    }
    // An interface's supertype is extended whatever its declaration says.
    let sub = kotlin_files(&[
        ("k/Base.kt", base),
        ("k/Sub.kt", "package k\ninterface Sub : Marker\n"),
    ]);
    assert_eq!(
        relations(&sub, &["EXTENDS", "INHERITS", "IMPLEMENTS"]),
        ["Sub:EXTENDS:Marker", "Sub:INHERITS:Marker"]
    );
}

/// Inheritance relations with each target's file, so a test can tell
/// same-named declarations apart.
fn kotlin_bases(files: &[(&str, &str)], workers: usize) -> Vec<String> {
    let inv = kotlin_inventory(files, workers);
    let mut got = Vec::new();
    edges::resolve(&inv, &mut |r| {
        if matches!(r.kind.as_str(), "EXTENDS" | "INHERITS" | "IMPLEMENTS") {
            let to = inv
                .files
                .iter()
                .flat_map(|f| &f.symbols)
                .find(|s| s.id == r.to_id)
                .map_or_else(
                    || r.to_id.clone(),
                    |s| format!("{}:{}", s.file_path, s.name),
                );
            got.push(format!("{} {to}", r.kind));
        }
    });
    got.sort();
    got
}

#[test]
fn kotlin_ambiguous_supertype_kind_needs_agreeing_candidates() {
    let class = |pkg: &str| format!("package {pkg}\nopen class Thing\n");
    let interface = |pkg: &str| format!("package {pkg}\ninterface Thing\n");
    let child = "package c\nclass C : Thing\n";
    let undetermined = ["INHERITS external:type:Thing"];
    // A class in one package and an interface in another, no import: the
    // result is the same whichever file or worker comes first.
    for (a, b) in [(class("a"), interface("b")), (interface("a"), class("b"))] {
        for files in [
            [
                ("a/Thing.kt", a.as_str()),
                ("b/Thing.kt", b.as_str()),
                ("c/C.kt", child),
            ],
            [
                ("c/C.kt", child),
                ("b/Thing.kt", b.as_str()),
                ("a/Thing.kt", a.as_str()),
            ],
        ] {
            for workers in [1, 4] {
                assert_eq!(kotlin_bases(&files, workers), undetermined, "{files:?}");
            }
        }
    }
    let both = |a: &str, b: &str| {
        kotlin_bases(
            &[("a/Thing.kt", a), ("b/Thing.kt", b), ("c/C.kt", child)],
            1,
        )
    };
    let extends = both(&class("a"), &class("b"));
    assert_eq!(extends.len(), 2, "{extends:?}");
    assert!(
        extends[0].starts_with("EXTENDS ") && extends[1].starts_with("INHERITS "),
        "{extends:?}"
    );
    let implements = both(&interface("a"), &interface("b"));
    assert_eq!(implements.len(), 1, "{implements:?}");
    assert!(implements[0].starts_with("IMPLEMENTS "), "{implements:?}");
    // An import or the class's own package chooses the declaration.
    let mixed = [("a/Thing.kt", class("a")), ("b/Thing.kt", interface("b"))];
    let with = |path: &str, source: &str| {
        let mut files: Vec<_> = mixed.iter().map(|(p, s)| (*p, s.as_str())).collect();
        files.push((path, source));
        kotlin_bases(&files, 1)
    };
    assert_eq!(
        with("c/C.kt", "package c\nimport b.Thing\nclass C : Thing\n"),
        ["IMPLEMENTS b/Thing.kt:Thing"]
    );
    assert_eq!(
        with("c/C.kt", "package c\nimport a.*\nclass C : Thing\n"),
        ["EXTENDS a/Thing.kt:Thing", "INHERITS a/Thing.kt:Thing"]
    );
    assert_eq!(
        with("b/C.kt", "package b\nclass C : Thing\n"),
        ["IMPLEMENTS b/Thing.kt:Thing"]
    );
    // An import from outside the repository is not a same-named local type.
    assert_eq!(
        with("c/C.kt", "package c\nimport ext.Thing\nclass C : Thing\n"),
        undetermined
    );
}

#[test]
fn kotlin_same_file_supertype_wins_in_a_shared_default_package() {
    let files = [
        ("Base.java", "class Base {}\ninterface Shape {}\n"),
        (
            "a.kt",
            "open class Base\ninterface Shape\nclass Kid : Base(), Shape\n",
        ),
    ];
    assert_eq!(
        kotlin_bases(&files, 1),
        [
            "EXTENDS a.kt:Base",
            "IMPLEMENTS a.kt:Shape",
            "INHERITS a.kt:Base"
        ]
    );
}

#[test]
fn kotlin_nested_supertypes_shadow_imports_and_the_package() {
    // A qualified supertype resolves by its first segment, not by an
    // import of its last one.
    let qualified = [
        (
            "p/A.kt",
            "package p\nimport q.Base\nclass Outer {\n    open class Base { open fun f() {} }\n    class Child : Outer.Base() { override fun f() {} }\n}\n",
        ),
        ("q/Base.kt", "package q\nopen class Base { open fun f() {} }\n"),
    ];
    assert_eq!(
        kotlin_bases(&qualified, 1),
        ["EXTENDS p/A.kt:Base", "INHERITS p/A.kt:Base"]
    );
    let inv = kotlin_files(&qualified);
    let mut overridden = Vec::new();
    edges::resolve(&inv, &mut |r| {
        if r.kind == "OVERRIDES" {
            overridden.push(r.to_id);
        }
    });
    assert_eq!(overridden.len(), 1, "{overridden:?}");
    assert!(overridden[0].contains("p/A.kt"), "{overridden:?}");
    // A type nested in an enclosing declaration hides a package-level one.
    let nested = [
        (
            "p/Outer.kt",
            "package p\nclass Outer {\n    interface Marker\n    class Child : Marker\n}\n",
        ),
        ("p/Marker.kt", "package p\nopen class Marker\n"),
    ];
    assert_eq!(kotlin_bases(&nested, 1), ["IMPLEMENTS p/Outer.kt:Marker"]);
}

#[test]
fn kotlin_nested_type_hides_an_import_alias_of_the_same_name() {
    let files = [
        ("q/Marker.kt", "package q\ninterface Marker\n"),
        (
            "p/Outer.kt",
            "package p\nimport q.Marker as M\nclass Outer {\n    open class M\n    class Child : M()\n}\n",
        ),
    ];
    assert_eq!(
        kotlin_bases(&files, 1),
        ["EXTENDS p/Outer.kt:M", "INHERITS p/Outer.kt:M"]
    );
}

#[test]
fn kotlin_package_qualified_supertypes_take_their_declared_kind() {
    let files = [
        (
            "lib/Decl.kt",
            "package lib\nopen class Base\ninterface Marker\n",
        ),
        (
            "other/Decl.kt",
            "package other\ninterface Base\nopen class Marker\n",
        ),
        (
            "c/C.kt",
            "package c\nclass C : lib.Base, lib.Marker {\n    constructor() : super()\n}\n",
        ),
    ];
    assert_eq!(
        kotlin_bases(&files, 1),
        [
            "EXTENDS lib/Decl.kt:Base",
            "IMPLEMENTS lib/Decl.kt:Marker",
            "INHERITS lib/Decl.kt:Base"
        ]
    );
}

#[test]
fn kotlin_expect_and_actual_declarations_resolve_as_one_type() {
    let common = (
        "src/commonMain/kotlin/a/Base.kt",
        "package a\nexpect open class Base()\nexpect interface Marker\n",
    );
    let jvm = (
        "src/jvmMain/kotlin/a/Base.kt",
        "package a\nactual open class Base actual constructor()\nactual interface Marker\n",
    );
    let child = (
        "src/commonMain/kotlin/c/C.kt",
        "package c\nimport a.Base\nimport a.Marker\nclass C : Base(), Marker\nclass D : Base, Marker {\n    constructor() : super()\n}\n",
    );
    let want = [
        "EXTENDS src/commonMain/kotlin/a/Base.kt:Base",
        "EXTENDS src/commonMain/kotlin/a/Base.kt:Base",
        "IMPLEMENTS src/commonMain/kotlin/a/Base.kt:Marker",
        "IMPLEMENTS src/commonMain/kotlin/a/Base.kt:Marker",
        "INHERITS src/commonMain/kotlin/a/Base.kt:Base",
        "INHERITS src/commonMain/kotlin/a/Base.kt:Base",
    ];
    for files in [[common, jvm, child], [child, jvm, common]] {
        assert_eq!(kotlin_bases(&files, 1), want, "{files:?}");
    }
}

#[test]
fn kotlin_aliased_supertype_takes_the_kind_of_its_declaration() {
    let decls = (
        "a/Decl.kt",
        "package a\nopen class Base\ninterface Marker\n",
    );
    assert_eq!(
        kotlin_bases(
            &[
                decls,
                (
                    "c/C.kt",
                    "package c\nimport a.Base as B\nimport a.Marker as M\nclass C : B, M {\n    constructor() : super()\n}\n",
                ),
            ],
            1
        ),
        [
            "EXTENDS a/Decl.kt:Base",
            "IMPLEMENTS a/Decl.kt:Marker",
            "INHERITS a/Decl.kt:Base"
        ]
    );
}

#[test]
fn kotlin_unresolved_supertype_is_not_given_a_guessed_kind() {
    let inv = kotlin_files(&[(
        "k/Child.kt",
        "package k\ninterface Marker\nclass Child : Missing, Marker {\n    constructor() : super()\n}\n",
    )]);
    assert_eq!(
        relations(&inv, &["EXTENDS", "INHERITS", "IMPLEMENTS"]),
        [
            "Child:IMPLEMENTS:Marker",
            "Child:INHERITS:external:type:Missing"
        ]
    );
    let mut reasons = Vec::new();
    edges::resolve(&inv, &mut |r| {
        if r.to_id == "external:type:Missing" {
            reasons.push((r.kind, r.resolution, r.target_kind, r.reason));
        }
    });
    assert_eq!(
        reasons,
        [(
            "INHERITS".to_owned(),
            "name_only".to_owned(),
            "external".to_owned(),
            "INHERITS unresolved supertype: no declaration decides EXTENDS or IMPLEMENTS"
                .to_owned(),
        )]
    );
}

#[test]
fn rust_recovers_items_and_calls_after_unclosed_bracket() {
    for (tail, expected, calls) in [
        (
            "fn after() { before(); }\r\nstruct Later;\r\nimpl Later { fn method(&self) { after(); } }\r\n",
            vec![("before", false), ("after", true), ("Later", false), ("Later.method", false)],
            vec!["Later.method:CALLS:after", "after:CALLS:before"],
        ),
        (
            "struct Later;\r\nimpl Later { fn method(&self) { before(); } }\r\n",
            vec![("before", false), ("Later", true), ("Later.method", true)],
            vec!["Later.method:CALLS:before"],
        ),
    ] {
        let src = format!("fn before() {{}}\r\nconst X: [i32; 1] = [\r\n{tail}");
        let mut inv = parse_fixture("Rust", "worker.rs", &src);
        assert_eq!(inv.failures.len(), 1);
        assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
        let symbols = &inv.files[0].symbols;
        assert_eq!(symbols.iter().map(|s| (s.qualified_name.as_str(), s.recovered)).collect::<Vec<_>>(), expected);
        let fixed = fixture("Rust", "worker.rs", &src.replace("const X: [i32; 1] = [", "//nst X: [i32; 1] = ["));
        assert_eq!(symbols.len(), fixed.files[0].symbols.len());
        for (s, clean) in symbols.iter().zip(&fixed.files[0].symbols) {
            assert!(!clean.recovered);
            assert_eq!(s.id, clean.id);
            assert_eq!(s.body_hash, clean.body_hash);
            assert_eq!(s.source_start_byte, clean.source_start_byte);
            assert_eq!(s.source_end_byte, clean.source_end_byte);
            assert_eq!(s.start_line, clean.start_line);
            assert_eq!(s.end_line, clean.end_line);
        }
        for full in [false, true] {
            inv.full = full;
            assert_eq!(relations(&inv, &["CALLS"]), calls);
        }
    }
}

#[test]
fn rust_recovery_keeps_impl_scope() {
    let src = "struct S;\nimpl S {\n    const BAD: [u8; 1] = [\n    fn run(&self) {}\n}\n";
    let inv = parse_fixture("Rust", "worker.rs", src);
    assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
    let symbols = &inv.files[0].symbols;
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[1].qualified_name, "S.run");
    assert!(symbols[1].recovered);
    assert_eq!(symbols[1].container_id, symbols[0].id);
}

#[test]
fn python_recovers_declarations_and_calls_after_unclosed_bracket() {
    let src = "def before(): pass\r\nbroken = [\r\ndef after():\r\n    before()\r\nclass Later:\r\n    def method(self):\r\n        after()\r\n";
    let mut inv = parse_fixture("Python", "worker.py", src);
    assert_eq!(inv.failures.len(), 1);
    assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
    assert!(inv.failures[0].detail.contains("line 2"));
    let symbols = &inv.files[0].symbols;
    assert_eq!(
        symbols
            .iter()
            .map(|s| (s.qualified_name.as_str(), s.start_line, s.recovered))
            .collect::<Vec<_>>(),
        [
            ("before", 1, false),
            ("after", 3, true),
            ("Later", 5, true),
            ("Later.method", 6, true)
        ]
    );
    let fixed = fixture(
        "Python",
        "worker.py",
        &src.replace("broken = [", "broken = 0"),
    );
    for (s, clean) in symbols.iter().zip(&fixed.files[0].symbols) {
        assert!(!clean.recovered);
        assert_eq!(s.id, clean.id);
        assert_eq!(s.body_hash, clean.body_hash);
        assert_eq!(s.source_start_byte, clean.source_start_byte);
        assert_eq!(s.source_end_byte, clean.source_end_byte);
        assert_eq!(s.end_line, clean.end_line);
    }
    for full in [false, true] {
        inv.full = full;
        assert_eq!(
            relations(&inv, &["CALLS"]),
            ["Later.method:CALLS:after", "after:CALLS:before"]
        );
    }
}

#[test]
fn python_decorator_survives_unrecoverable_parse_error() {
    let inv = parse_fixture("Python", "worker.py", "def register(): pass\n@register()\nclass Worker:\n    pass\n\ndef broken(:\n    return 1\n");
    assert!(!inv.failures.is_empty());
    assert!(inv.files[0].symbols.iter().any(|s| s.name == "Worker"));
    assert_eq!(relations(&inv, &["CALLS"]), ["Worker:CALLS:register"]);
}

#[test]
fn python_recovers_class_calls_around_unrelated_errors() {
    let mut inv = parse_fixture("Python", "worker.py", "def register(cls): pass\ndef base(): pass\ndef build(): pass\ndef inside(): pass\n@register\nclass Worker(base()):\n    field = build()\n    def run(self):\n        return inside()\n\ndef broken(:\n    return 1\n");
    assert!(inv.failures.iter().any(|f| f.code == "E_PARSE_ERROR"));
    // Relations are resolved without the field symbols, see `resolve_runtime`.
    let mut inv = edges::python_fields::Detached::new(&mut inv);
    for full in [false, true] {
        inv.full = full;
        assert_eq!(
            relations(&inv, &["CALLS"]),
            [
                "Worker.run:CALLS:inside",
                "Worker:CALLS:base",
                "Worker:CALLS:build",
                "Worker:CALLS:register",
            ]
        );
    }
}

#[test]
fn new_call_targets_class_despite_constructor_overloads() {
    let mut inv = fixture("C#", "Pool.cs", "class Pool {\n public Pool() {}\n public Pool(int size) {}\n}\nclass Worker {\n public Pool Start() { return new Pool(1); }\n}\n");
    for full in [true, false] {
        inv.full = full;
        assert_eq!(
            relations(&inv, &["CONSTRUCTS"]),
            ["Worker.Start:CONSTRUCTS:Pool"]
        );
    }
}

#[test]
fn swift_requirement_is_not_a_concrete_implementation() {
    let source = "protocol Handler {\n    func run()\n}\nclass A: Handler {\n    func run() {}\n}\nclass Worker {\n    private var handler: Handler?\n    func start() { handler?.run() }\n}\n";
    let inv = fixture("Swift", "Worker.swift", source);
    assert_eq!(relations(&inv, &["CALLS"]), ["Worker.start:CALLS:A.run"]);
    let inv = fixture(
        "Swift",
        "Worker.swift",
        &format!("{source}class B: Handler {{\n    func run() {{}}\n}}\n"),
    );
    assert_eq!(
        relations(&inv, &["CALLS"]),
        ["Worker.start:CALLS:Handler.run"]
    );
}

#[test]
fn multiline_mixin_calls_the_factory() {
    let source = r#"class Root {}
function Log(Base) {
  return class extends Base {};
}
function build() { return Log(Root); }
"#;
    let mut inv = fixture("TypeScript", "types.ts", source);
    for full in [true, false] {
        inv.full = full;
        let calls = relations(&inv, &["CALLS", "CONSTRUCTS"]);
        assert!(calls.iter().any(|c| c == "build:CALLS:Log"), "{calls:?}");
        assert!(
            !calls.iter().any(|c| c == "build:CONSTRUCTS:Log"),
            "{calls:?}"
        );
    }
}

#[test]
fn object_arrow_can_invoke_same_named_module_function() {
    for (body, called) in [
        ("() => loadData()", true),
        ("key => loadData(key)", true),
        ("() => 1", false),
        ("(loadData) => loadData()", false),
    ] {
        let code = format!("function loadData() {{}}\nconst api = {{ loadData: {body} }};");
        let mut inv = fixture("JavaScript", "api.js", &code);
        for full in [true, false] {
            inv.full = full;
            let calls = relations(&inv, &["CALLS"]);
            assert_eq!(
                calls
                    .iter()
                    .any(|edge| edge == "api.loadData:CALLS:loadData"),
                called,
                "{code} full={full}: {calls:?}"
            );
        }
    }
}

#[test]
fn attributes_are_not_declarations() {
    // A leading attribute must neither name a class nor hide a declaration.
    declarations("Objective-C", "A.h",
        "__attribute__((objc_root_class))\n@interface Root\n- (void)go;\n@end\n__attribute__((visibility(\"default\")))\n@interface Vis : Root\n@end\n__attribute__((objc_subclassing_restricted))\n@protocol Proto\n- (void)p;\n@end\n",
        "class:Root class:Vis interface:Proto method:Proto.p method:Root.go");
    declarations("Objective-C", "A.m",
        "#import \"A.h\"\n__attribute__((objc_root_class))\n@implementation Root\n- (void)go {}\n@end\n",
        "class:Root method:Root.go");
    declarations("C", "a.c",
        "struct __attribute__((packed)) Packed { int a; };\n__attribute__((visibility(\"default\"))) int vis_fn(void) { return 1; }\n__attribute__((noreturn)) void die(void) { for (;;) {} }\n__declspec(dllexport) void exported(void) {}\n",
        "struct:Packed field:Packed.a function:vis_fn function:die function:exported");
    declarations("C++", "k.cpp",
        "class [[nodiscard]] Keep { public: int v(); };\nstruct alignas(16) Aligned { int a; };\n[[nodiscard]] int pure_fn() { return 1; }\nclass __attribute__((visibility(\"default\"))) Vc { void m(); };\n[[deprecated(\"x\")]] void old_fn() {}\n",
        "class:Keep method:Keep.v struct:Aligned field:Aligned.a function:pure_fn class:Vc method:Vc.m function:old_fn");
    // The fast profile reads C and C++ declarations from text.
    for (language, path, source, want) in [
        ("C", "a.c", "__attribute__((visibility(\"default\"))) int vis_fn(void) { return 1; }\nstruct __attribute__((packed)) Packed { int a; };\n__declspec(dllexport) void exported(void) {}\n", ["vis_fn", "Packed", "exported"]),
        ("C++", "k.cpp", "struct alignas(16) Aligned { int a; };\n[[nodiscard]] int pure_fn() { return 1; }\nclass __attribute__((visibility(\"default\"))) Vc { void m(); };\n", ["Aligned", "pure_fn", "Vc"]),
    ] {
        let mut inv = parse_fixture(language, path, source);
        inv.full = false;
        let mut fast = Inventory { key: "repo".into(), ..Default::default() };
        fast.files = std::mem::take(&mut inv.files);
        for f in &mut fast.files {
            f.symbols.clear();
            f.cached = false;
        }
        populate_with_options(&mut fast, 1, false);
        let names: Vec<_> = fast.files[0].symbols.iter().map(|s| s.name.as_str()).collect();
        for bad in ["__attribute__", "__declspec", "alignas", "visibility", "packed", "nodiscard"] {
            assert!(!names.contains(&bad), "{path}: {names:?}");
        }
        for name in want {
            assert!(names.contains(&name), "{path}: {names:?}");
        }
    }
}

#[test]
fn c_attribute_masking_ignores_literals_and_stays_linear() {
    // A "[[" and "]]" in strings must not swallow the function between.
    let source = "const char *opening = \"[[\";\nint between(int a,\n            int b) { return a + b; }\nconst char *closing = \"]]\";\n";
    let mut fast = Inventory {
        key: "repo".into(),
        ..Default::default()
    };
    fast.files.push(File {
        id: "repo:file:s.c".into(),
        path: "s.c".into(),
        language: "C".into(),
        content: source.as_bytes().to_vec(),
        ..Default::default()
    });
    // Unclosed openers stop at their statement instead of rescanning the file.
    let unclosed = "[[ ".repeat(200_000) + "\nint after(void) { return 1; }\n";
    fast.files.push(File {
        id: "repo:file:u.c".into(),
        path: "u.c".into(),
        language: "C".into(),
        content: unclosed.into_bytes(),
        ..Default::default()
    });
    populate_with_options(&mut fast, 1, false);
    let names = |i: usize| {
        fast.files[i]
            .symbols
            .iter()
            .map(|s| s.name.clone())
            .collect::<Vec<_>>()
    };
    assert!(names(0).contains(&"between".to_owned()), "{:?}", names(0));
    assert!(names(1).contains(&"after".to_owned()), "{:?}", names(1));
}

#[test]
fn swift_member_types_keep_their_declaring_type_and_extension_scope() {
    declarations(
        "Swift",
        "Store.swift",
        r#"class Store {
    func record() {}
    class Record {
        func m() { struct Local { func work() {} } }
        struct Detail { func read() {} }
    }
    enum Mode { case active; struct Item {} }
    protocol Source { func load() }
}
extension Store.Record {
    enum State { case ready }
    func printRecord() {}
}
struct Other { class Record { func m() {} } }"#,
        "class:Store method:Store.record class:Store.Record method:Store.Record.m \
         struct:Local method:Local.work struct:Store.Record.Detail method:Store.Record.Detail.read \
         enum:Store.Mode field:Store.Mode.active struct:Store.Mode.Item \
         protocol:Store.Source method:Store.Source.load enum:Store.Record.State \
         field:Store.Record.State.ready method:Store.Record.printRecord \
         struct:Other class:Other.Record method:Other.Record.m",
    );
}

#[test]
fn swift_protocol_type_requirements_keep_their_owner() {
    declarations(
        "Swift",
        "Source.swift",
        r#"struct Store {
    protocol Source {
        associatedtype Key
        typealias Value = String
        func load(_ key: Key) -> Value
    }
}"#,
        "struct:Store protocol:Store.Source type:Store.Source.Key \
         type:Store.Source.Value method:Store.Source.load",
    );
}

#[test]
fn swift_property_local_types_own_their_nested_members() {
    declarations(
        "Swift",
        "Properties.swift",
        r#"struct Outer {
    let stored: Int = {
        struct Initial {
            struct Detail { func read() {} }
            func helper() {}
        }
        return 42
    }()
    var computed: Int {
        struct Access {
            struct Child { func parse() {} }
            func local() {}
        }
        return 0
    }
    struct Real { func use() {} }
}"#,
        "struct:Outer field:Outer.stored struct:Initial struct:Initial.Detail \
         method:Initial.Detail.read method:Initial.helper field:Outer.computed \
         struct:Access struct:Access.Child method:Access.Child.parse method:Access.local \
         struct:Outer.Real method:Outer.Real.use",
    );
}

#[test]
fn swift_locals_are_not_fields() {
    declarations("Swift", "S.swift",
        "struct P {\n  var x: Int\n  let y = 1\n  static let z = 2\n  var c: Int { let t = 1; return t + x }\n  func f() -> Int {\n    let local = 3\n    guard let g = Optional(1) else { return 0 }\n    if let h = Optional(2) { _ = h }\n    for i in 0..<2 { let inner = i; _ = inner }\n    switch x { case let s: _ = s }\n    let closure = { () -> Int in let cl = 1; return cl }\n    return local + g + closure()\n  }\n}\nenum E { case a; static let shared = 1 }\nclass K { var k = 0; init() { let tmp = 1; k = tmp } }\n",
        "struct:P field:P.x field:P.y field:P.z field:P.c method:P.f enum:E field:E.a field:E.shared class:K field:K.k method:K.init");
}

#[test]
fn ejs_scopes_keep_original_lines_and_skip_literal_text() {
    let inv = fixture(
        "EJS",
        "page.ejs",
        r#"<%# function commented() {} %>
<%% function escaped() {} %>
<p>function markup() {}</p>
<%_ function render(value) { -%>
    <%= value %>
<% } _%>
<script type="application/json">{"name":"function data() {}"}</script>
<!-- <script>function invisible() {}</script> -->
<script type="module">
function display() { return <%- JSON.stringify(value) %> }
</script>"#,
    );
    let symbols = &inv.files[0].symbols;
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].name, "render");
    assert_eq!((symbols[0].start_line, symbols[0].end_line), (4, 6));
    assert_eq!(symbols[1].name, "display");
    assert_eq!(symbols[1].start_line, 10);
}

#[test]
fn gherkin_preserves_localized_titles_and_ignores_doc_strings() {
    let inv = fixture(
        "Gherkin",
        "ledger.feature",
        r#"# language: fr
Fonctionnalité: Solde v1.2
  @exemple
  Scénario: Afficher 3.14
    Soit le texte
      """
      Scénario: Pas un test
      """"#,
    );
    let symbols = &inv.files[0].symbols;
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].name, "Solde v1.2");
    assert_eq!(symbols[1].name, "Afficher 3.14");
    assert_eq!(symbols[1].container_id, symbols[0].id);
    assert_eq!((symbols[1].start_line, symbols[1].end_line), (4, 8));
}

#[test]
fn qml_members_belong_to_their_component() {
    declarations("QML", "Panel.qml", r#"import QtQuick
Item {
    property alias title: heading.text
    Text { id: heading; text: "property int fake" }
    // function hidden() {}
    component Row: Item { readonly property int count: 2; function size(): int { return count } }
    function reset() { title = "" }
}"#, "component:Panel property:Panel.title component:Panel.Row property:Panel.Row.count function:Panel.Row.size function:Panel.reset");
}

#[test]
fn malformed_ejs_gherkin_and_qml_report_the_source_path() {
    for (language, path, source) in [
        ("EJS", "page.ejs", "<% function bad() {"),
        ("Gherkin", "bad.feature", "Scenario: Missing feature"),
        ("QML", "Bad.qml", "Item { property int x: "),
    ] {
        let inv = parse_fixture(language, path, source);
        assert!(
            inv.failures
                .iter()
                .any(|f| f.code == "E_PARSE_ERROR" && f.file_path == path),
            "{path}: {:?}",
            inv.failures
        );
    }
}

#[test]
fn ejs_browser_declarations_are_independent_of_the_surrounding_scriptlet() {
    let inv = fixture(
        "EJS",
        "view.ejs",
        r#"<% function render() { %>
<script type="Text/JavaScript; charset=utf-8">
function display() {
    function inner() {}
}
</script>
<% function server() {} %>
<% } %>"#,
    );
    let symbols = &inv.files[0].symbols;
    let get = |name: &str| symbols.iter().find(|s| s.name == name).unwrap();
    assert!(get("display").container_id.is_empty());
    assert_eq!(get("inner").container_id, get("display").id);
    assert_eq!(get("server").container_id, get("render").id);
}

#[test]
fn ejs_terminates_line_comments_at_tag_boundaries() {
    let inv = fixture("EJS", "view.ejs", "<% // note %><% function visible() {} %>\n<%= value // note %><% function next() {} %>\n<script>// note</script><script>function client() {}</script>");
    let names: Vec<_> = inv.files[0]
        .symbols
        .iter()
        .map(|s| (s.name.as_str(), s.start_line))
        .collect();
    assert_eq!(names, [("visible", 1), ("next", 2), ("client", 3)]);
}

#[test]
fn gherkin_untitled_scenarios_have_distinct_ids_across_line_shifts() {
    let source = "Feature: Orders\n  Scenario:\n    Given one\n  Scenario:\n    Given two\n  Scenario Outline:\n    Given <word>\n    Examples:\n      | word |\n      | hi |\n";
    let ids = |text: &str| {
        let inv = fixture("Gherkin", "orders.feature", text);
        let symbols = &inv.files[0].symbols;
        assert_eq!(symbols.len(), 4);
        symbols[1..]
            .iter()
            .map(|s| {
                assert_eq!(s.kind, "scenario");
                assert_eq!(s.container_id, symbols[0].id);
                s.id.clone()
            })
            .collect::<Vec<_>>()
    };
    let original = ids(source);
    assert_eq!(original.iter().collect::<HashSet<_>>().len(), 3);
    assert_eq!(original, ids(&format!("# comment\n{source}")));
}

#[test]
fn qml_designer_file_does_not_promote_child_members() {
    declarations("QML", "forms/Screen01.ui.qml", r#"Item {
        property int count: 0
        Rectangle { property int count: 1; function reset() {} }
        Rectangle { property int count: 2 }
        property Item content: Item { property int nested: 0 }
        component Badge: Item {
            property string label
            Text { property int size: 2 }
        }
    }"#, "component:Screen01 property:Screen01.count property:Screen01.content component:Screen01.Badge property:Screen01.Badge.label");
}
