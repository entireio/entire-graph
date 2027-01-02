//! Direct calls whose names also occur in a language's predeclared scope.
use crate::model::{File, Inventory};
use std::collections::BTreeSet;

fn calls(language: &str, full: bool, sources: &[(&str, &str)]) -> BTreeSet<String> {
    calls_with_targets(language, full, sources, false)
}

fn inventory(language: &str, full: bool, sources: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full,
        files: sources
            .iter()
            .map(|&(path, source)| File {
                id: format!("file:{path}"),
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    inv
}

fn calls_with_targets(
    language: &str,
    full: bool,
    sources: &[(&str, &str)],
    include_paths: bool,
) -> BTreeSet<String> {
    let mut inv = inventory(language, full, sources);
    // Overload IDs end in a disambiguator. Assert the declaration that
    // actually won lookup instead of depending on the hash spelling.
    let targets: std::collections::HashMap<_, _> = inv
        .files
        .iter()
        .flat_map(|file| &file.symbols)
        .filter(|s| {
            include_paths || s.kind == "method" && (s.language == "C#" || s.id.contains("#sig:"))
        })
        .map(|s| {
            (
                s.id.clone(),
                if include_paths {
                    format!("{}@{}", s.qualified_name, s.file_path)
                } else {
                    format!("{}@{}", s.qualified_name, s.start_line)
                },
            )
        })
        .collect();
    let mut result = BTreeSet::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                if !full {
                    assert!(
                        matches!(
                            r.resolution.as_str(),
                            "exact" | "package" | "import_resolved"
                        ),
                        "fast would withhold {}",
                        r.to_id
                    );
                }
                let short = |id: &str| id.rsplit(':').next().unwrap_or_default().to_owned();
                result.insert(format!(
                    "{} {} {}",
                    short(&r.from_id),
                    r.kind,
                    targets
                        .get(&r.to_id)
                        .cloned()
                        .unwrap_or_else(|| short(&r.to_id))
                ));
            }
        },
        None,
    );
    result
}

#[test]
fn builtin_imports_respect_lexical_scope() {
    for full in [false, true] {
        for (lang, sources) in [
            ("Python", [
                ("defs.py", "def close(): pass\ndef make(): pass\ndef copy(): pass\ndef append(): pass\n"),
                ("run.py", "from defs import close, make, copy, append\ndef run(): close(); make(); copy(); append()\ndef shadow(close): close()\n"),
            ]),
            ("TypeScript", [
                ("defs.ts", "export function close() {}\nexport function make() {}\nexport function copy() {}\nexport function append() {}\n"),
                ("run.ts", "import {close, make, copy, append} from './defs';\nfunction run() { close(); make(); copy(); append(); }\nfunction shadow(make: () => void) { make(); }\n"),
            ]),
        ] {
            assert_eq!(
                calls(lang, full, &sources),
                ["close", "make", "copy", "append"].map(|name| format!("run CALLS {name}")).into(),
                "{lang} full={full}"
            );
        }
    }
}

#[test]
fn builtin_go_package_shadows_only_in_scope() {
    for full in [false, true] {
        let sources = [
            ("a/defs.go", "package a\nfunc close() {}\nfunc Map() {}\n"),
            ("a/run.go", "package a\nfunc run() { close(); Map(); _ = len(\"x\") }\nfunc shadow(close func()) { close() }\n"),
            ("b/other.go", "package b\nfunc len(s string) int { return 0 }\nfunc drain(c chan int) { close(c) }\n"),
        ];
        assert_eq!(
            calls("Go", full, &sources),
            ["run CALLS close".into(), "run CALLS Map".into()].into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_java_implicit_types_require_visible_replacements() {
    for full in [false, true] {
        for prefix in ["", "package b;\n"] {
            let source = format!("{prefix}class Use {{ void run() {{ new Error(); new String(); new Object(); new Boolean(true); }} }}\n");
            let files = [
                ("Use.java", source.as_str()),
                ("a/Error.java", "package a;\npublic class Error {}\n"),
                ("a/String.java", "package a;\npublic class String {}\n"),
                ("a/Object.java", "package a;\npublic class Object {}\n"),
                ("a/Boolean.java", "package a;\npublic class Boolean {}\n"),
            ];
            assert_eq!(
                calls("Java", full, &files),
                BTreeSet::new(),
                "full={full} {prefix}"
            );
        }
        for (prefix, package) in [
            ("", ""),
            ("package a;\n", "package a;\n"),
            ("import a.Error;\n", "package a;\n"),
        ] {
            let source = format!("{prefix}class Use {{ void run() {{ new Error(); }} }}\n");
            let target = format!("{package}public class Error {{}}\n");
            let files = [
                ("Use.java", source.as_str()),
                ("a/Error.java", target.as_str()),
            ];
            assert_eq!(
                calls("Java", full, &files),
                ["Use.run CONSTRUCTS Error".into()].into(),
                "full={full} {prefix}"
            );
        }
    }
}

#[test]
fn builtin_globals_construct_user_types() {
    for (lang, path, text) in [
        ("Python", "use.py", "class Map: pass\nclass Request: pass\nclass Error: pass\ndef run(): Map(); Request(); Error()\n"),
        ("Java", "Use.java", "class Map {}\nclass Request {}\nclass Error {}\nclass Use { void run() { new Map(); new Request(); new Error(); } }\n"),
        ("Kotlin", "Use.kt", "class Map\nclass Request\nclass Error\nfun run() { Map(); Request(); Error() }\n"),
        ("Swift", "Use.swift", "class Map {}\nclass Request {}\nclass Error {}\nfunc run() { _ = Map(); _ = Request(); _ = Error() }\n"),
        ("TypeScript", "use.ts", "export class Map {}\nclass Request {}\nclass Error {}\nfunction run() { new Map(); new Request(); new Error(); }\nfunction shadow(Map: new () => object) { new Map(); }\n"),
    ] {
        for full in [false, true] {
            let caller = if lang == "Java" { "Use.run" } else { "run" };
            assert_eq!(
                calls(lang, full, &[(path, text)]),
                ["Map", "Request", "Error"].map(|name| format!("{caller} CONSTRUCTS {name}")).into(),
                "{lang} full={full}"
            );
        }
    }
}

#[test]
fn builtin_associated_functions_bind_to_their_type() {
    let source = "struct Store;\nimpl Store { fn new() {} fn open() {} fn close() {} fn copy() {} fn make() {} }\nfn run() { Store::new(); Store::open(); Store::close(); Store::copy(); Store::make(); }\nfn nested() { let _ = vec![String::new()]; }\n";
    for full in [false, true] {
        let other = "fn unrelated() { let _ = String::new(); }\n";
        assert_eq!(
            calls("Rust", full, &[("lib.rs", source), ("other.rs", other)]),
            ["new", "open", "close", "copy", "make"]
                .map(|n| format!("run CALLS Store.{n}"))
                .into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_generic_calls_use_the_parsed_function() {
    let source = "fn close<T>() {}\nstruct Store;\nimpl Store { fn make<T>() {} }\nfn run() { close::<u8>(); Store::make::<u8>(); }\nfn other() { Unknown::close::<u8>(); }\n";
    for full in [false, true] {
        assert_eq!(
            calls("Rust", full, &[("lib.rs", source)]),
            ["run CALLS close".into(), "run CALLS Store.make".into()].into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_rust_raw_generic_calls_keep_identifier_ranges() {
    let source = "fn load<T>() {}\nfn copy<T>() {}\nfn r#save<T>() {}\nfn run() { r#load::<u8>(); r#copy::<u8>(); r#save::<u8>(); }\nfn nested() { let _ = vec![r#load::<u8>()]; }\nfn hidden() { let copy = || {}; r#copy(); }\n";
    for full in [false, true] {
        assert_eq!(
            calls("Rust", full, &[("lib.rs", source)]),
            [
                "run CALLS load",
                "run CALLS copy",
                "run CALLS r#save",
                "nested CALLS load"
            ]
            .map(String::from)
            .into(),
            "full={full}"
        );
    }

    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "lib.rs".into(),
            id: "file:lib.rs".into(),
            language: "Rust".into(),
            content: source.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let ranges = std::cell::RefCell::new(BTreeSet::new());
    crate::next::link::resolve_with_sites(
        &mut inv,
        |_| {},
        Some(&|frame| {
            if frame.kind == "CALLS" {
                ranges.borrow_mut().extend(frame.sites);
            }
        }),
    );
    let expected = [
        [3, 13, 3, 17],
        [3, 29, 3, 33],
        [3, 43, 3, 49],
        [4, 29, 4, 33],
    ];
    assert_eq!(ranges.into_inner(), expected.into());
}

#[test]
fn builtin_rust_qualified_generics_keep_targets_and_identifier_ranges() {
    let source = "mod helpers;\nfn load<T>() {}\nfn run() { helpers::r#load::<u8>(); load::<u16>(); }\nfn plain() { helpers::load::<u8>(); }\nfn missing() { absent::r#load::<u8>(); }\nfn associated() { helpers::Reader::r#read::<u8>(); }\n";
    let files = [
        ("src/lib.rs", source),
        (
            "src/helpers.rs",
            "pub fn load<T>() {}\npub struct Reader;\nimpl Reader { pub fn read<T>() {} }\n",
        ),
    ];
    let local = "run CALLS load@src/lib.rs".to_owned();
    assert_eq!(
        calls_with_targets("Rust", false, &files, true),
        [local.clone()].into()
    );
    assert_eq!(
        calls_with_targets("Rust", true, &files, true),
        [
            local,
            "run CALLS load@src/helpers.rs".into(),
            "plain CALLS load@src/helpers.rs".into(),
            "associated CALLS Reader.read@src/helpers.rs".into(),
        ]
        .into()
    );

    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|&(path, source)| File {
                path: path.into(),
                id: format!("file:{path}"),
                language: "Rust".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let ranges = std::cell::RefCell::new(BTreeSet::new());
    crate::next::link::resolve_with_sites(
        &mut inv,
        |_| {},
        Some(&|frame| {
            if frame.kind == "CALLS" {
                for range in frame.sites {
                    ranges.borrow_mut().insert((frame.to_id.to_owned(), range));
                }
            }
        }),
    );
    assert_eq!(
        ranges.into_inner(),
        [
            ("src/helpers.rs:function:load", [2, 22, 2, 26]),
            ("src/lib.rs:function:load", [2, 36, 2, 40]),
            ("src/helpers.rs:function:load", [3, 22, 3, 26]),
            ("src/helpers.rs:method:Reader.read", [5, 37, 5, 41]),
        ]
        .map(|(id, range)| (format!(":Rust:{id}"), range))
        .into()
    );
}

#[test]
fn builtin_rust_qualified_generics_require_generic_declarations() {
    let files = [
        (
            "src/lib.rs",
            "mod helpers;\nfn raw() { helpers::r#load::<u8>(); }\nfn plain() { helpers::load::<u8>(); }\nfn ordinary() { helpers::load(); }\nfn valid() { helpers::r#pick::<3>(); }\n",
        ),
        ("src/helpers.rs", "pub fn load() {}\n#[inline]\npub fn pick<const N: usize>() {}\n"),
    ];
    assert!(calls_with_targets("Rust", false, &files, true).is_empty());
    assert_eq!(
        calls_with_targets("Rust", true, &files, true),
        [
            "ordinary CALLS load@src/helpers.rs".into(),
            "valid CALLS pick@src/helpers.rs".into(),
        ]
        .into()
    );
}

#[test]
fn builtin_recursion_uses_the_input_family() {
    let source = "fn copy(n: u8) { if n > 0 { copy(n - 1); } }\n";
    for full in [false, true] {
        assert_eq!(
            calls("Rattle", full, &[("lib.rt", source)]),
            ["copy CALLS copy".into()].into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_module_scope_matches_ordinary_names() {
    for (lang, defs, run) in [
        (
            "Kotlin",
            ("Defs.kt", "package demo\nfun make() {}\nfun build() {}\n"),
            ("Use.kt", "package demo\nfun run() { make(); build() }\n"),
        ),
        (
            "Swift",
            ("Defs.swift", "func make() {}\nfunc build() {}\n"),
            ("Use.swift", "func run() { make(); build() }\n"),
        ),
    ] {
        assert_eq!(
            calls(lang, true, &[defs, run]),
            ["run CALLS make".into(), "run CALLS build".into()].into(),
            "{lang}"
        );
    }
    for full in [false, true] {
        let dart = [
            ("other.dart", "void print(String s) {}\n"),
            ("use.dart", "void run() { print('x'); }\n"),
        ];
        assert!(calls("Dart", full, &dart).is_empty());
        let imported = [
            dart[0],
            (
                "use.dart",
                "import 'other.dart';\nvoid run() { print('x'); }\n",
            ),
        ];
        assert_eq!(
            calls("Dart", full, &imported),
            ["run CALLS print".into()].into(),
            "Dart full={full}"
        );
        let script = "class RecordType {}\nfunction run() { new RecordType(); }\nfunction shadow(RecordType: new () => object) { new RecordType(); }\n";
        assert_eq!(
            calls("TypeScript", full, &[("use.ts", script)]),
            ["run CONSTRUCTS RecordType".into()].into()
        );
    }
}

#[test]
fn builtin_cpp_local_scope() {
    let source = "void real() {}\nvoid run() { real(); }\nvoid shadow(int (*real)(int)) { real(1); }\nint make();\nstruct Box { int field; Box() : field(make()) {} };\nint make() { return 1; }\n";
    assert_eq!(
        calls("C++", true, &[("use.cpp", source)]),
        ["run CALLS real".into(), "Box.Box CALLS make".into()].into()
    );
}

#[test]
fn builtin_generic_method_on_constant_keeps_its_declared_receiver() {
    let files = [
        ("src/lib.rs", "mod app;\npub struct Boxed;\nimpl Boxed { pub fn unpack<T>(&self) {} }\n"),
        ("src/app.rs", "const API: crate::Boxed = crate::Boxed;\npub fn run() { API.unpack::<u8>(); }\npub fn unrelated(other: Unknown) { other.unpack::<u8>(); }\n"),
    ];
    assert_eq!(
        calls("Rust", true, &files),
        ["run CALLS Boxed.unpack".into()].into()
    );
}

#[test]
fn builtin_generic_path_keeps_the_module_target() {
    let files = [
        (
            "src/lib.rs",
            "mod tasks;\nfn run() { tasks::load::<u8>(); }\n",
        ),
        ("src/tasks.rs", "pub fn load<T>() {}\n"),
    ];
    assert_eq!(
        calls("Rust", true, &files),
        ["run CALLS load".into()].into()
    );
}

#[test]
fn builtin_rust_local_values_hide_module_functions() {
    let source = r#"
fn close() {}
fn make() {}
fn copy() {}
fn run() { close(); make(); copy(); }
fn shadow() { let close = || (); close(); }
fn branch() { let copy = || (); copy(); }
fn inner() { { let make = || (); make(); } make(); }
fn before() { close(); let close = || (); close(); }
fn argument(close: fn()) { close(); }
fn captured() { let copy = || (); let _ = || copy(); }
"#;
    for full in [false, true] {
        assert_eq!(
            calls("Rust", full, &[("lib.rs", source)]),
            [
                "run CALLS close".into(),
                "run CALLS make".into(),
                "run CALLS copy".into(),
                "inner CALLS make".into(),
                "before CALLS close".into()
            ]
            .into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_rust_macro_generic_operands() {
    let source = r#"
fn load<T>() -> u8 { 0 }
fn close<T>() -> u8 { 0 }
fn run() { let _ = vec![load::<u8>()]; }
fn standard() { let _ = vec![close::<Vec<u8>>()]; }
fn masked() { let _ = stringify!(close::<u8>()); }
fn path() { let _ = vec![Unknown::close::<u8>()]; }
"#;
    for full in [false, true] {
        assert_eq!(
            calls("Rust", full, &[("lib.rs", source)]),
            ["run CALLS load".into(), "standard CALLS close".into()].into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_csharp_members_follow_normal_lookup() {
    let files = [
        ("Base.cs", "class Base { protected void Map() {} protected void Shut() {} }"),
        ("Child.cs", "class Child : Base { void Run(){ Map(); Shut(); } }\nclass Box { void Error() {}\nvoid Error(int i) {} void Test(){ Error(1); } void Mixed() { { System.Action Local = () => {}; Local(); } Local(); } void Local() {} }"),
    ];
    assert_eq!(
        calls("C#", true, &files),
        [
            "Child.Run CALLS Base.Map@1".into(),
            "Child.Run CALLS Base.Shut@1".into(),
            "Box.Test CALLS Box.Error@3".into(),
            "Box.Mixed CALLS Box.Local@3".into()
        ]
        .into()
    );
}

#[test]
fn builtin_unrelated_declarations_do_not_shadow_runtime_calls() {
    for (lang, defs, usage) in [
        (
            "Kotlin",
            (
                "one/Defs.kt",
                "package one\nfun println(value: String) {}\n",
            ),
            (
                "two/Use.kt",
                "package two\nfun run() { println(\"hello\") }\n",
            ),
        ),
        (
            "Lua",
            ("one/other.lua", "local function print(x) end\n"),
            ("two/use.lua", "function run() print(1) end\n"),
        ),
        (
            "C",
            ("one/other.c", "static void close(int i) {}\n"),
            ("two/use.c", "void run(int fd) { close(fd); }\n"),
        ),
    ] {
        for full in [false, true] {
            assert!(
                calls(lang, full, &[defs, usage]).is_empty(),
                "{lang} full={full}"
            );
        }
    }
    let visible = [
        (
            "one/Defs.kt",
            "package one\nfun println(value: String) {}\n",
        ),
        (
            "two/Use.kt",
            "package one\nfun run() { println(\"hello\") }\n",
        ),
    ];
    assert_eq!(
        calls("Kotlin", true, &visible),
        ["run CALLS println".into()].into()
    );
}

#[test]
fn builtin_kotlin_constructors_require_visible_declarations() {
    let defs = ("a/Defs.kt", "package a\nclass Error\nclass String\nclass Array\nclass Map\nclass Set\nclass Number\nclass Boolean\nclass Object\n");
    let source = "package b\nfun run() { Error(); String(); Array(); Map(); Set(); Number(); Boolean(); Object() }\n";
    for full in [false, true] {
        assert_eq!(
            calls("Kotlin", full, &[defs, ("b/Use.kt", source)]),
            BTreeSet::new(),
            "full={full}"
        );
    }
    for prefix in [
        "package a",
        "package b\nimport a.Error",
        "package b\nimport a.*",
    ] {
        let usage = format!("{prefix}\nfun run() {{ Error() }}\n");
        assert_eq!(
            calls("Kotlin", true, &[defs, ("b/Use.kt", &usage)]),
            ["run CONSTRUCTS Error".into()].into(),
            "{prefix}"
        );
    }
}

#[test]
fn builtin_implicit_members_precede_free_functions_across_files() {
    for (lang, base, use_file, local, sources) in [
        (
            "Swift",
            "Base.swift",
            "Use.swift",
            "func print(_ s: String) {}\nfunc copy() {}\nfunc run() { print(\"x\"); copy() }\n",
            [
                "class Base { func print(_ s: String) {}\n func copy() {} }",
                "class Child: Base { func inherited() { print(\"x\"); copy() } }",
            ],
        ),
        (
            "Kotlin",
            "Base.kt",
            "Use.kt",
            "fun print(s: String) {}\nfun copy() {}\nfun run() { print(\"x\"); copy() }\n",
            [
                "open class Base { fun print(s: String) {}\n fun copy() {} }",
                "class Child: Base() { fun inherited() { print(\"x\"); copy() } }",
            ],
        ),
    ] {
        let combined = format!("{local}{}", sources[1]);
        for full in [false, true] {
            for together in [false, true] {
                let remote = format!("{local}{}", sources[0]);
                let files = if together {
                    [(base, sources[0]), (use_file, combined.as_str())]
                } else {
                    [(base, remote.as_str()), (use_file, sources[1])]
                };
                let mut expected =
                    BTreeSet::from(["run CALLS print".into(), "run CALLS copy".into()]);
                if full {
                    expected.insert("Child.inherited CALLS Base.print".into());
                    expected.insert("Child.inherited CALLS Base.copy".into());
                }
                assert_eq!(
                    calls(lang, full, &files),
                    expected,
                    "{lang} full={full} together={together}"
                );
            }
        }
    }
}

#[test]
fn builtin_kotlin_local_superclass_keeps_its_factory() {
    let files = [(
        "Use.kt",
        r#"open class Source { fun make() = 1 }
class Child : Source() { fun read() = make() }
class Missing : External() { fun read() = make() }
fun make() = 2
fun outside() = make()
"#,
    )];
    for full in [false, true] {
        assert_eq!(
            calls("Kotlin", full, &files),
            [
                "Child.read CALLS Source.make".to_owned(),
                "outside CALLS make".to_owned(),
            ]
            .into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_kotlin_extension_and_generated_members_shadow_free_functions() {
    let files = [(
        "Log.kt",
        r#"class Log { fun print(s: String) {} }
fun print(s: String) {}
fun Log.run() { print("member") }
fun outside() { print("free") }
data class Point(val x: Int) {
    fun moved() = copy(x = 1)
}
fun copy(x: Int) = x
fun Point.step() = copy(x = 2)
fun plain() = copy(x = 3)
"#,
    )];
    for full in [false, true] {
        assert_eq!(
            calls("Kotlin", full, &files),
            [
                "run CALLS Log.print",
                "outside CALLS print",
                "plain CALLS copy"
            ]
            .map(str::to_owned)
            .into(),
            "full={full}"
        );
    }
}

#[test]
fn builtin_kotlin_flows_use_the_same_receiver_as_calls() {
    let mut inv = inventory("Kotlin", true, &[
        ("Other.kt", "package other\nclass Elsewhere { fun close(s: String): String { return s } }"),
        ("Log.kt", "package logs\nclass Log { fun print(s: String): String { return s } }"),
        ("Use.kt", "package app\nimport logs.Log\nfun run(s: String): String { return close(s) }\nfun Log.read(s: String): String { return print(s) }"),
    ]);
    let mut edges = BTreeSet::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "DATA_FLOWS") && r.target_kind == "symbol" {
                let short = |id: &str| id.rsplit(':').next().unwrap_or_default().to_owned();
                edges.insert((short(&r.from_id), r.kind.to_string(), short(&r.to_id)));
            }
        },
        None,
    );
    assert_eq!(
        edges,
        [
            ("read".into(), "CALLS".into(), "Log.print".into()),
            ("Log.print".into(), "DATA_FLOWS".into(), "read".into())
        ]
        .into()
    );
}

#[test]
fn builtin_same_owner_overloads_keep_the_selected_declaration() {
    for (lang, path, src, expected) in [
        (
            "Swift",
            "Log.swift",
            r#"class Log {
    func print(_ n: Int) {}
    func print(_ s: String) {}
    func number() { print(1) }
    func text() { print("s") }
}"#,
            vec!["Log.number CALLS Log.print@2", "Log.text CALLS Log.print@3"],
        ),
        (
            "Kotlin",
            "Log.kt",
            r#"class Log {
    fun close() {}
    fun close(force: Boolean) {}
    fun run() { close() }
}"#,
            vec!["Log.run CALLS Log.close@2"],
        ),
    ] {
        let files = [(path, src)];
        assert!(calls(lang, false, &files).is_empty());
        // The adapter used in direct linker tests has no literal policies.
        // Exercise full overload selection with the actual family backend.
        if !crate::next::selected(lang) {
            continue;
        }
        assert_eq!(
            calls(lang, true, &files),
            expected.into_iter().map(str::to_owned).collect(),
            "{lang}"
        );
    }
}

#[test]
fn builtin_diamond_keeps_free_function_but_cycle_does_not() {
    for (lang, path, source) in [
        ("Kotlin","Use.kt","interface Root {}\ninterface Left: Root {}\ninterface Right: Root {}\nclass Leaf: Left, Right { fun run() { close() } }\nfun close() {}"),
        ("Swift","Use.swift","protocol Root {}\nprotocol Left: Root {}\nprotocol Right: Root {}\nclass Leaf: Left, Right { func run() { close() } }\nfunc close() {}"),
    ] {
        assert_eq!(calls(lang,true,&[(path,source)]),["Leaf.run CALLS close".into()].into());
        assert!(calls(lang,false,&[(path,source)]).is_empty());
    }
    let cycle = "interface Left: Right {}\ninterface Right: Left {}\nclass Leaf: Left { fun run() { close() } }\nfun close() {}";
    assert!(calls("Kotlin", true, &[("Cycle.kt", cycle)]).is_empty());
}

#[test]
fn builtin_swift_nearest_visible_member_or_no_target() {
    let files = [
        ("Base.swift", "class Parent { func print(_ s: String) {} }\nclass Base: Parent { override func print(_ s: String) {}\nprivate func make() {} }"),
        ("Extra.swift", "extension Base { func copy() {} }"),
        ("Use.swift", r#"func print(_ s: String) {}
func copy() {}
func make() {}
class Child: Base { func run() { print("x"); copy(); make() } }
extension Base { func own() { print("y"); copy() } }
class Missing: Unknown { func call() { print("z") } }
"#),
    ];
    assert_eq!(calls("Swift", false, &files), BTreeSet::new());
    assert_eq!(
        calls("Swift", true, &files),
        [
            "Child.run CALLS Base.print",
            "Child.run CALLS Base.copy",
            "Child.run CALLS make",
            "Base.own CALLS Base.print",
            "Base.own CALLS Base.copy",
        ]
        .map(str::to_owned)
        .into()
    );
    let ambiguous = [
        ("One.swift", "class Base { func print(_ s: String) {} }"),
        ("Two.swift", "class Base { func print(_ s: String) {} }"),
        (
            "Run.swift",
            "func print(_ s: String) {}\nclass Child: Base { func run() { print(\"x\") } }",
        ),
    ];
    for full in [false, true] {
        assert!(calls("Swift", full, &ambiguous).is_empty());
    }
}

#[test]
fn builtin_swift_print_requires_a_receiver() {
    let log = r#"class Logger {
    func print(_ message: String) {}
    func own() { print("member") }
    static func typeCall() { print("static") }
}
extension Logger { func more() { print("extension") } }
class Child: Logger { func inherited() { print("base") } }
class Other { func output() { print("other") } }
func run() { print("outside") }
func explicit(_ log: Logger) { log.print("explicit") }
"#;
    for full in [false, true] {
        let mut expected = BTreeSet::from([
            "Logger.own CALLS Logger.print".into(),
            "Logger.more CALLS Logger.print".into(),
        ]);
        if full {
            expected.insert("Child.inherited CALLS Logger.print".into());
            expected.insert("explicit CALLS Logger.print".into());
        }
        assert_eq!(
            calls("Swift", full, &[("Log.swift", log)]),
            expected,
            "full={full}"
        );
        let method = "class Logger { func print(_ message: String) {} }";
        let caller = r#"func run() { print("outside") }"#;
        assert!(calls(
            "Swift",
            full,
            &[("Log.swift", method), ("Run.swift", caller)]
        )
        .is_empty());
        let both = r#"func print(_ message: String) {}
class Logger {
    func print(_ message: String) {}
    func own() { print("member") }
}
func run() { print("outside") }
"#;
        assert_eq!(
            calls("Swift", full, &[("Both.swift", both)]),
            [
                "Logger.own CALLS Logger.print".into(),
                "run CALLS print".into()
            ]
            .into()
        );
    }
}

#[test]
fn builtin_kotlin_print_requires_a_receiver() {
    let source = r#"package logs
open class Log {
    fun println(s: String) {}
    fun print(s: String) {}
    fun write() { println("member"); print("member") }
}
class Child : Log() {
    fun inherited() { println("base"); print("base") }
}
class Other {
    fun output() { println("other"); print("other") }
}
fun run() { println("outside"); print("outside") }
fun explicit(l: Log) { l.println("explicit"); l.print("explicit") }
"#;
    for full in [false, true] {
        let mut expected = BTreeSet::new();
        for name in ["print", "println"] {
            expected.insert(format!("Log.write CALLS Log.{name}"));
            expected.insert(format!("Child.inherited CALLS Log.{name}"));
            if full {
                expected.insert(format!("explicit CALLS Log.{name}"));
            }
        }
        assert_eq!(
            calls("Kotlin", full, &[("Log.kt", source)]),
            expected,
            "full={full}"
        );
        let files = [
            (
                "Log.kt",
                "package logs\nclass Log { fun println(s: String) {} }\n",
            ),
            (
                "Run.kt",
                "package logs\nfun run() { println(\"outside\") }\n",
            ),
        ];
        assert!(calls("Kotlin", full, &files).is_empty(), "full={full}");
    }
}

#[test]
fn builtin_c_function_pointers_hide_only_their_own_calls() {
    let file = [(
        "input.c",
        r#"void copy(void) {}
void close(void) {}
void make(void) {}
void shut(void) {}
void ordinary(void (*shut)(void)) { shut(); copy(); }
void object(void (*p)(void)) { void (*shut)(void) = p; shut(); }
void visible(void) { shut(); }
void run(void (*copy)(void)) { copy(); close(); }
void local(void (*p)(void)) { void (*close)(void) = p; close(); copy(); }
void scoped(void (*p)(void)) { { void (*make)(void) = p; make(); } make(); }
void valid(void) { copy(); close(); make(); }
int append(void) { return 1; }
int order(int (*p)(void)) {
    int x = append(), (*append)(void) = p;
    return x + append();
}
int param(int append(void)) { return append(); }
"#,
    )];
    for full in [false, true] {
        let found = calls("C", full, &file);
        assert!(
            !found.contains("run CALLS copy")
                && !found.contains("local CALLS close")
                && !found.contains("ordinary CALLS shut")
                && !found.contains("object CALLS shut")
                && !found.contains("param CALLS append"),
            "{found:?}"
        );
        if full {
            assert_eq!(
                found,
                [
                    "run CALLS close",
                    "local CALLS copy",
                    "ordinary CALLS copy",
                    "visible CALLS shut",
                    "scoped CALLS make",
                    "valid CALLS copy",
                    "valid CALLS close",
                    "order CALLS append",
                    "valid CALLS make"
                ]
                .map(String::from)
                .into()
            );
        }
    }
}

#[test]
fn builtin_c_macro_uses_the_expanding_translation_unit() {
    let files = [
        ("wrapper.h", "#define WRAP(x) helper(x)\n"),
        ("use.c", "#include \"wrapper.h\"\nstatic int helper(int n) { return n; }\nint run(int n) { return WRAP(n); }\n"),
        ("other.c", "static int helper(int n) { return n; }\n"),
    ];
    assert_eq!(
        calls_with_targets("C", true, &files, true),
        ["WRAP CALLS helper@use.c".into()].into()
    );
}

#[test]
fn builtin_c_inline_body_sees_only_prior_declarations() {
    let files = [
        (
            "wrapper.h",
            "static inline void wrap(void) { helper(); later(); }\n",
        ),
        ("bridge.h", "#include \"wrapper.h\"\n"),
        (
            "use.c",
            "static void helper(void) {}\n#include \"bridge.h\"\nstatic void later(void) {}\n",
        ),
        ("other.c", "static void helper(void) {}\n"),
    ];
    for full in [false, true] {
        let expected = if full {
            ["wrap CALLS helper@use.c".into()].into()
        } else {
            BTreeSet::new()
        };
        assert_eq!(
            calls_with_targets("C", full, &files, true),
            expected,
            "full={full}"
        );
    }
}

#[test]
fn builtin_c_late_definition_requires_visible_prototype_and_include() {
    let files = [
        ("api.h", "static void close(void);\n"),
        (
            "impl.h",
            "static void shut(void) {}\nstatic void close(void) {}\nstatic void late(void) {}\n",
        ),
        ("elsewhere.c", "static void absent(void) {}\n"),
        (
            "use.c",
            r#"#include "api.h"
static void shut(void);
static void absent(void);
void run(void) { shut(); close(); absent(); late(); }
static void late(void);
#include "impl.h"
"#,
        ),
    ];
    for full in [false, true] {
        let expected = if full {
            ["run CALLS close".into(), "run CALLS shut".into()].into()
        } else {
            BTreeSet::new()
        };
        assert_eq!(calls("C", full, &files), expected, "full={full}");
    }
}

#[test]
fn builtin_c_external_and_internal_linkage() {
    let files = [
        ("defs.c", "void close(int n) {}\nvoid shut(int n) {}\n#ifdef X\nstatic void hide(int);\n#endif\nvoid hide(int n) {}\nstatic void copy(int);\nvoid copy(int n) {}\nstatic void local(int n) {}\n"),
        ("use.c", "void run(int n) { close(n); shut(n); hide(n); copy(n); local(n); }\n"),
    ];
    for full in [false, true] {
        let expected = if full {
            ["run CALLS close".into(), "run CALLS shut".into()].into()
        } else {
            BTreeSet::new()
        };
        assert_eq!(calls("C", full, &files), expected, "full={full}");
    }
}

#[test]
fn builtin_c_header_linkage_follows_literal_include_paths() {
    let files = [
        ("include/helpers.h", "static inline void shut(void) {}\n"),
        ("src/head.h", "#include \"middle.h\"\n"),
        ("src/middle.h", "#include \"head.h\"\n#include \"leaf.h\"\n"),
        ("src/leaf.h", "static inline void close(void) {}\n"),
        (
            "custom/detail/extra.h",
            "static inline void extra(void) {}\n",
        ),
        ("src/fallback.h", "static inline void fallback(void) {}\n"),
        ("src/active.h", "static inline void active(void) {}\n"),
        ("src/skipped.h", "static inline void skipped(void) {}\n"),
        ("src/chosen.h", "static inline void chosen(void) {}\n"),
        ("src/ignored.h", "static inline void ignored(void) {}\n"),
        ("src/off.h", "static inline void off(void) {}\n"),
        ("src/late.h", "static inline void late(void) {}\n"),
        ("one/other.h", "static inline void other(void) {}\n"),
        ("two/other.h", "static inline void unrelated(void) {}\n"),
        (
            "src/use.c",
            r#"#include "../include/./helpers.h"
#ifdef X
#include "head.h"
#endif
#include <detail/extra.h>
#include <other.h>
#if 0
#include "off.h"
#else
#include "fallback.h"
#endif
#if 1
#include "active.h"
#else
#include "skipped.h"
#endif
#if 0
#elif 0
#include "ignored.h"
#elif 1
#include "chosen.h"
#else
#include "ignored.h"
#endif
void run(void) {
    shut(); close(); extra(); off(); other(); late();
    fallback(); active(); skipped(); ignored(); chosen();
}
#include "late.h"
"#,
        ),
    ];
    for full in [false, true] {
        let expected = if full {
            [
                "run CALLS shut".into(),
                "run CALLS close".into(),
                "run CALLS extra".into(),
                "run CALLS fallback".into(),
                "run CALLS active".into(),
                "run CALLS chosen".into(),
            ]
            .into()
        } else {
            BTreeSet::new()
        };
        assert_eq!(calls("C", full, &files), expected, "full={full}");
    }
}

#[test]
fn builtin_perl_receiver_keeps_independent_bare_and_qualified_calls() {
    let files = [
        ("run.pl", "sub shut {}\nsub new {}\nsub run { main::shut(); }\nsub mixed { Foo->new(); new(); }\nsub arrow { Foo->new(); }\n"),
        ("Foo.pm", "package Foo;\nsub new {}\n"),
    ];
    for full in [false, true] {
        assert_eq!(
            calls("Perl", full, &files),
            [
                "run CALLS shut".into(),
                "mixed CALLS Foo.new".into(),
                "mixed CALLS new".into(),
                "arrow CALLS Foo.new".into()
            ]
            .into(),
            "full={full}"
        );
    }
}
