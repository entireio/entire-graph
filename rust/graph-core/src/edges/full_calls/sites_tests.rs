//! Measured resolution must yield exactly the same native relations.
use super::*;
use std::cell::RefCell;

fn check(language: &str, files: &[(&str, &str)], kind: &str, path: &str, target: &str) {
    let mut expected = vec![];
    let mut inputs = vec![];
    for &(path, text) in files {
        let mut code = String::new();
        for (line, s) in text.lines().enumerate() {
            let mut col = 0;
            for (index, part) in s.split('@').enumerate() {
                if index > 0 {
                    let len = part
                        .bytes()
                        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
                        .count();
                    assert!(len > 0);
                    expected.push((path.to_owned(), [line, col, line, col + len]));
                }
                code.push_str(part);
                col += part.len();
            }
            code.push('\n');
        }
        inputs.push((path, code));
    }
    let resolve = |enabled| {
        let mut inv = Inventory {
            full: true,
            key: "local/unit".into(),
            files: inputs
                .iter()
                .map(|(file, code)| File {
                    id: format!("file:{file}"),
                    path: (*file).into(),
                    language: language.into(),
                    content: code.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_for_provider(&mut inv, 1, false, enabled);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let targets: Vec<_> = inv
            .files
            .iter()
            .filter(|file| file.path == path)
            .flat_map(|file| &file.symbols)
            .filter(|s| s.name == target || s.qualified_name == target)
            .map(|s| s.id.clone())
            .collect();
        let refs = RefCell::new(Vec::new());
        let sink = |frame: scip::Frame<'_>| {
            if frame.kind == kind
                && (targets.iter().any(|id| id == frame.to_id) || frame.to_id == target)
            {
                refs.borrow_mut().extend(
                    frame
                        .sites
                        .into_iter()
                        .map(|site| (frame.file_path.to_owned(), site)),
                );
            }
        };
        let mut rows = Vec::new();
        let emit = |edge: Relation| {
            rows.push((
                edge.from_id,
                edge.kind,
                edge.to_id,
                edge.confidence,
                edge.resolution,
            ))
        };
        if enabled {
            crate::resolve_with_sites(&mut inv, emit, Some(&sink));
        } else {
            crate::resolve_base_relations(&mut inv, emit);
        }
        (rows, refs.into_inner())
    };
    let (base, _) = resolve(false);
    let (measured, mut sites) = resolve(true);
    assert_eq!(base, measured);
    expected.sort_unstable();
    sites.sort_unstable();
    assert_eq!(sites, expected, "{language} {target} {measured:?}");
}

#[test]
fn callbacks_and_shadowed_arguments() {
    for (language, path) in [("JavaScript", "main.js"), ("TypeScript", "main.ts")] {
        check(language, &[(path, "function work() {}\nfunction use() { items.map(@work); queue(@work); /* queue(work) */ }\nfunction skip(work) { queue(work) }")], "X-ENTIRE:REFERENCES", path, "work");
    }
    check("Python", &[("app.py", "def work(x): return x\ndef run(xs): return map(@work, xs), sorted(xs, key=@work)\ndef skip(work): return map(work, [])")], "X-ENTIRE:REFERENCES", "app.py", "work");
}

/// `target` of `path` is used as a value exactly where `@` marks it.
fn values(language: &str, files: &[(&str, &str)], path: &str, target: &str) {
    check(language, files, "X-ENTIRE:REFERENCES", path, target);
}

#[test]
fn jsx_and_alternative_values() {
    let api = ("api.ts", "export function work() {}");
    values("TypeScript", &[api, ("main.tsx", "import {work} from './api';\nconst A = (p) => <B on={@work} a={p.x || @work} b={p.x && @work} c={p.x ? @work : @work} />;\nconst S = ({work}) => <B on={work} a={work()} />;\nconst T = (p) => <B a={work ? 1 : 2} b={work && p} c={work()} />;")], "api.ts", "work");
    values("JavaScript", &[("main.js", "function work() {}\nfunction use({fn = @work}) { return fn }\nfunction skip({work}) { return work || 1 }")], "main.js", "work");
    values(
        "JavaScript",
        &[(
            "main.js",
            "let work = () => 1;\nwork = () => 2;\nfunction use() { return <B on={work} /> }",
        )],
        "main.js",
        "work",
    );
}

#[test]
fn own_methods_as_values() {
    values("TypeScript", &[("main.ts", "class A {\n work() {}\n constructor() { this.work = this.work.bind(this); on(() => run(this.@work)) }\n go() { run(this.@work); this.work(); run(this.work()); run(function () { run(this.work) }) }\n static s() { run(this.work) }\n}\nconst o = { work() {}, go() { run(this.work) } };")], "main.ts", "A.work");
    values(
        "JavaScript",
        &[(
            "main.js",
            "class A { work() {} set(f) { this.work = f } go() { run(this.work) } }",
        )],
        "main.js",
        "A.work",
    );
    values(
        "JavaScript",
        &[(
            "main.js",
            "class A { get work() { return 1 } go() { run(this.work) } }",
        )],
        "main.js",
        "A.work",
    );
    values(
        "JavaScript",
        &[(
            "main.js",
            "class A { constructor() {} go() { run(this.constructor) } }",
        )],
        "main.js",
        "A.constructor",
    );
    values("Python", &[("app.py", "class A:\n def work(self): pass\n def go(self):\n  run(self.@work); self.work()\n  return lambda: run(self.@work)\n def no(this, self): run(self.work)")], "app.py", "A.work");
    values("Python", &[("app.py", "class A:\n def work(self): pass\n def set(self, f): self.work = f\n def go(self): run(self.work)")], "app.py", "A.work");
}

#[test]
fn methods_replaced_by_a_quoted_name() {
    for write in [
        "this[\"work\"] = () => 2",
        "this['work'] = f",
        "[this[\"work\"]] = f",
        "this[`work`] = f",
    ] {
        let code = format!(
            "class A {{ constructor(f) {{ {write} }} work() {{}} go() {{ run(this.work) }} }}"
        );
        values("TypeScript", &[("main.ts", &code)], "main.ts", "A.work");
    }
    values("TypeScript", &[("main.ts", "class A { constructor(f, k) { this[\"other\"] = f; this[k] = f } work() {} go() { run(this.@work) } }")], "main.ts", "A.work");
}

#[test]
fn a_python_module_imported_as_self() {
    let helpers = ("helpers.py", "def run(): pass");
    values("Python", &[helpers, ("use.py", "import helpers as self\ndef callback(): return self.@run\nclass A:\n def go(self): return self.run\n def no(this): return self.@run")], "helpers.py", "run");
}

#[test]
fn a_first_parameter_that_only_starts_like_self() {
    values("Python", &[("app.py", "class A:\n def work(self): pass\n def no(selfish, self): return self.work\n def typed(self: 'A'): return self.@work")], "app.py", "A.work");
}

#[test]
fn a_rust_type_hidden_in_one_block_only() {
    let code = "struct Tool; impl Tool { fn work() {} }\nstruct Other; impl Other { fn work() {} }\nfn f() { { type Tool = Other; run(Tool::work); } run(Tool::@work); }\nfn g() { run(Tool::@work); { type Tool = Other; run(Tool::work); } }";
    values("Rust", &[("src/lib.rs", code)], "src/lib.rs", "Tool.work");
}

#[test]
fn a_generic_type_beside_a_plain_one() {
    let types = ("Result.cs", "class Result { public static void Ok() {} }\nclass Result<T> { public static void Ok() {} public static void Fail() {} }");
    let uses = |name: &str| format!("class A {{ void F() {{ Run(Result.{name}); }} }}");
    let found = value_edges("C#", &sources(&[types, ("A.cs", &uses("Ok"))]));
    assert_eq!(found.len(), 1, "{found:?}");
    let found = value_edges("C#", &sources(&[types, ("A.cs", &uses("Fail"))]));
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn rust_types_of_a_sibling_module() {
    let decoy = "mod decoy { pub struct Worker; impl Worker { pub fn id() -> u32 { 0 } } }\n";
    let alias = "mod caller {\n use std::process as Worker;\n pub fn callback() -> fn() -> u32 { Worker::id } }\nfn out() -> fn() -> u32 { Worker::id }\n";
    let import =
        "mod user {\n use super::decoy::Worker;\n pub fn callback() -> fn() -> u32 { Worker::@id } }";
    for rest in [
        alias.to_owned(),
        import.to_owned(),
        import.replace("super::decoy::Worker", "super::decoy::{Worker}"),
    ] {
        let code = format!("{decoy}{rest}");
        values("Rust", &[("src/lib.rs", &code)], "src/lib.rs", "Worker.id");
    }
}

#[test]
fn overloads_whose_parameter_types_only_share_a_name() {
    let code = "class Base {\n static class Arg {}\n void take(Arg v) {}\n void put(Arg v) {}\n void one(Other v) {}\n}\nclass Other {}\nclass Child extends Base {\n static class Arg {}\n void take(Arg v) {}\n @Override void put(Arg v) {}\n void one(Other v) {}\n void go() { run(this::NAME); }\n}";
    for (name, linked) in [("take", false), ("put", true), ("one", true)] {
        let found = value_edges(
            "Java",
            &sources(&[("Child.java", &code.replace("NAME", name))]),
        );
        assert_eq!(!found.is_empty(), linked, "{name}: {found:?}");
    }
}

#[test]
fn python_alternatives() {
    values("Python", &[("app.py", "def work(): pass\ndef a(f): return f or @work\ndef b(f): return run(@work if f else None)\ndef c(f): return 1 if work else f or work()\ndef d(work): return work or 1")], "app.py", "work");
}

#[test]
fn java_method_references() {
    let tool = (
        "lib/Tool.java",
        "package lib;\npublic class Tool { public static int work(int x) { return x; } }",
    );
    values("Java", &[tool, ("app/A.java", "package app;\nimport lib.Tool;\nclass A { void f() { run(Tool::@work); Tool.work(1); } void g(Fn Tool2) { run(Tool2::work); } }")], "lib/Tool.java", "Tool.work");
    values("Java", &[tool, ("app/A.java", "package app;\nimport lib.*;\nclass A { void f() { run(Tool::@work); run(lib.Tool::@work); } }")], "lib/Tool.java", "Tool.work");
    values(
        "Java",
        &[
            tool,
            (
                "app/A.java",
                "package app;\nimport other.Tool;\nclass A { void f() { run(Tool::work); } }",
            ),
        ],
        "lib/Tool.java",
        "Tool.work",
    );
    values(
        "Java",
        &[
            tool,
            (
                "app/A.java",
                "package app;\nclass A { void f() { run(Tool::work); } }",
            ),
        ],
        "lib/Tool.java",
        "Tool.work",
    );
    values("Java", &[("A.java", "class A { int work(int x) { return x; } void f() { run(this::@work); run(A::@work); new Object() { void g() { run(this::work); } }; } }")], "A.java", "A.work");
    values("Java", &[("A.java", "class A { int work(int x) { return x; } int work(String x) { return 1; } void f() { run(this::work); } }")], "A.java", "A.work");
}

#[test]
fn csharp_method_groups() {
    values("C#", &[("A.cs", "class A { static int Work(int x) { return x; } void F() { Run(@Work); E += this.@Work; Run(Work(1)); Run(nameof(Work)); } void G(int Work) { Run(Work); } void H() { var Work = 1; Run(Work); } }")], "A.cs", "A.Work");
    values("C#", &[("A.cs", "class A { int Work(int x) { return x; } int Work(string x) { return 1; } void F() { Run(Work); } }")], "A.cs", "A.Work");
    let tool = (
        "T.cs",
        "namespace Lib { public class T { public static void Work() {} } }",
    );
    values(
        "C#",
        &[
            tool,
            (
                "A.cs",
                "using Lib;\nclass A { void F() { Run(T.@Work); } void G(X T) { Run(T.Work); } }",
            ),
        ],
        "T.cs",
        "T.Work",
    );
    values(
        "C#",
        &[tool, ("A.cs", "class A { void F() { Run(T.Work); } }")],
        "T.cs",
        "T.Work",
    );
}

#[test]
fn rust_function_items() {
    values("Rust", &[("src/lib.rs", "fn work(x: i32) -> i32 { x }\nfn a() { run(@work); run(H { f: @work }); work(1); run(work(1)); }\nfn b(work: i32) { run(work) }\nfn c(v: E) { if let E::A(work) = v { run(work) } }\nfn d() -> F { @work }\nmod m { fn e() { run(work) } }")], "src/lib.rs", "work");
    values("Rust", &[("src/lib.rs", "struct T;\nimpl T { fn work() {} fn a() { run(Self::@work) } }\nfn b() { run(T::@work); T::work(); }\nstruct U;\nfn c() { run(U::work) }")], "src/lib.rs", "T.work");
    values("Rust", &[("src/m.rs", "pub fn work() {}"), ("src/lib.rs", "mod m;\nuse m::work;\nfn a() { run(@work); run(m::@work) }\nfn b() { let work = 1; run(work) }")], "src/m.rs", "work");
}

#[test]
fn alias_callback_and_await() {
    let files = [("api.ts", "export function work() {}"), ("main.ts", "import {work as task} from './api';\nasync function run() { queue(task); await @task(); await @task(); }")];
    check("TypeScript", &files, "CALLS", "api.ts", "work");
    check("TypeScript", &files, "ASYNC_CALLS", "api.ts", "work");
    check("TypeScript", &[files[0], ("main.ts", "import {work as task} from './api';\nasync function run() { queue(@task); await task(); await task(); }")], "X-ENTIRE:REFERENCES", "api.ts", "work");
}

#[test]
fn python_attribute_and_constructor() {
    check("Python", &[("app.py", "class Client:\n def work(self): pass\nclass Handler:\n def __init__(self): self.client = Client()\n def run(self):\n  self.client.@work(); self.client.@work() # self.client.work()")], "CALLS", "app.py", "work");
    check(
        "Python",
        &[(
            "app.py",
            "class Client: pass\ndef run():\n return @Client(), @Client() # Client()",
        )],
        "CONSTRUCTS",
        "app.py",
        "Client",
    );
}

#[test]
fn receiver_repeats_and_imports() {
    check(
        "Python",
        &[
            ("api.py", "def work(): pass"),
            (
                "main.py",
                "import api as lib\ndef run():\n lib.@work(); lib.@work() # lib.work()",
            ),
        ],
        "CALLS",
        "api.py",
        "work",
    );
    check(
        "TypeScript",
        &[
            ("api.ts", "export function work() {}"),
            (
                "main.ts",
                "import * as lib from './api';\nfunction run() { lib.@work(); lib.@work(); }",
            ),
        ],
        "CALLS",
        "api.ts",
        "work",
    );
}

#[test]
fn constructor_repeats_exclude_callback() {
    check(
        "TypeScript",
        &[(
            "main.ts",
            "class Box {}\nfunction run() { queue(Box); new @Box(); new @Box(); }",
        )],
        "CONSTRUCTS",
        "main.ts",
        "Box",
    );
}

#[test]
fn field_tokens_follow_native_read_write_and_address_roles() {
    for (kind, expression) in [
        ("WRITES_FIELD", "x.@a = 2; x.@a++; return x.a;"),
        ("READS_FIELD", "x.a = 2; /* x.a */ return x.@a + x.@a;"),
        ("ACCESSES", "int *p = &x.@a; return *p;"),
    ] {
        let source = format!("typedef struct {{ int a; }} User;\nint f(User x) {{ {expression} }}");
        check("C", &[("types.c", &source)], kind, "types.c", "a");
    }
}

#[test]
fn python_qualified_aliases_do_not_cross_targets() {
    check(
        "Python",
        &[
            ("one.py", "def work(): pass"),
            ("two.py", "def work(): pass"),
            (
                "main.py",
                "import one as a\nimport two as b\ndef run():\n a.@work(); b.work(); a.@work()",
            ),
        ],
        "CALLS",
        "one.py",
        "work",
    );
}

#[test]
fn imported_external_tokens_preserve_spelling() {
    check(
        "Python",
        &[(
            "app.py",
            "from vendor import next_step as step\ndef run():\n step_var = @step(); @step()",
        )],
        "CALLS",
        "",
        "external:symbol:vendor.next_step",
    );
}

#[test]
fn interface_sites_keep_each_native_dispatch_target() {
    let code = "export interface Pet { owner(): string; }\n\
        export class Dog implements Pet { owner(): string { return 'a'; } }\n\
        export class Cat implements Pet { owner(): string { return 'b'; } }\n\
        export function callPet(p: Pet): string { return p.@owner() + p.@owner(); }";
    for ty in ["Dog.owner", "Cat.owner"] {
        check("TypeScript", &[("app.ts", code)], "CALLS", "app.ts", ty);
    }
}

#[test]
fn an_item_of_an_inner_module_hides_the_outer_function() {
    let kept = "fn work() {}\nmod other { pub fn work() {} pub mod work {} pub enum K { work } }\nmod k { use super::*; mod other2 {} struct work2; fn f() { run(@work); } }\nmod k2 { use super::*; use super::work; fn f() { run(@work); } }\nmod k3 { use super::*; use super::{work, other}; use other::work as other3; fn f() { run(@work); } }\nmod k4 { use super::*; struct work { x: i32 } fn f() { run(@work); } }\n";
    let hidden: String = [
        "const work: i32 = 0;",
        "static work: i32 = 0;",
        "struct work;",
        "struct work(i32);",
        "extern \"C\" { fn work(); }",
        "extern \"C\" { static work: i32; }",
        "use super::other::k::work;",
        "use super::other::{self, K::work};",
        "use super::other::K::{work};",
        "use super::other::K as work;",
    ]
    .iter()
    .enumerate()
    .map(|(i, item)| format!("mod m{i} {{ use super::*; {item} fn f() {{ run(work); }} }}\n"))
    .collect();
    let local =
        "fn g() { struct work; run(work); }\nfn h() { extern \"C\" { fn work(); } run(work); }\n";
    values(
        "Rust",
        &[("src/lib.rs", &format!("{kept}{hidden}{local}"))],
        "src/lib.rs",
        "work",
    );
    // The same through an import of the file.
    values("Rust", &[("src/api.rs", "pub fn work() {}"), ("src/lib.rs", "mod api;\nuse api::work;\nmod a { use super::*; const work: i32 = 0; fn f() { run(work); } }\nmod b { use super::*; fn f() { run(@work); } }")], "src/api.rs", "work");
    // An inner module's own import is the function it uses.
    values("Rust", &[("src/api.rs", "pub fn work() {}"), ("src/lib.rs", "mod api;\nfn work() {}\nmod a { use super::*;\n use crate::api::work;\n fn f() { run(@work); } }")], "src/api.rs", "work");
    values("Rust", &[("src/api.rs", "pub fn work() {}\npub enum K { work }"), ("src/lib.rs", "mod api;\nmod a { use super::*;\n use crate::api::K::{work};\n fn f() { run(work); } }")], "src/api.rs", "work");
    values(
        "Rust",
        &[
            ("src/api.rs", "pub fn work() {}\npub enum K { work }"),
            (
                "src/lib.rs",
                "mod api;\nuse crate::api::K::work;\nfn f() { run(work); }",
            ),
        ],
        "src/api.rs",
        "work",
    );
}

/// One snippet for every node of the Java, C# and Rust grammars that binds a
/// name, each with a use of the name. `N` stands for the bound name.
mod bindings {
    use super::{sources, value_edges};

    fn none(language: &str, files: &[(&str, &str)]) {
        let found = value_edges(language, &sources(files));
        assert!(found.is_empty(), "{files:?}: {found:?}");
    }

    #[test]
    fn java_names_that_hide_a_type() {
        let tool = ("Tool.java", "class Tool { static void work() {} }");
        for member in [
            "void f(){ for (O Tool : xs) run(Tool::work); }",
            "void f(){ for (final var Tool : xs) { run(Tool::work); } }",
            "void f(){ for (O Tool = x;;) run(Tool::work); }",
            "void f(){ O Tool = x; run(Tool::work); }",
            "void f(){ O a = y, Tool = x; run(Tool::work); }",
            "void f(){ O Tool[] = x; run(Tool::work); }",
            "void f(O Tool){ run(Tool::work); }",
            "void f(O Tool[]){ run(Tool::work); }",
            "void f(O... Tool){ run(Tool::work); }",
            "void f(@X final O Tool){ run(Tool::work); }",
            "A(O Tool){ run(Tool::work); }",
            "O Tool; void f(){ run(Tool::work); }",
            "O a, Tool = z; void f(){ run(Tool::work); }",
            "void f(){ try {} catch (E Tool) { run(Tool::work); } }",
            "void f(){ try {} catch (final E | F Tool) { run(Tool::work); } }",
            "void f(){ try (R Tool = x) { run(Tool::work); } }",
            "void f(){ try (R a = b; var Tool = x) { run(Tool::work); } }",
            "void f(){ run(Tool -> run(Tool::work)); }",
            "void f(){ run((a, Tool) -> run(Tool::work)); }",
            "void f(){ run((O a, O Tool) -> run(Tool::work)); }",
            "void f(){ run((var a, var Tool) -> { run(Tool::work); }); }",
            "void f(){ if (x instanceof O Tool) run(Tool::work); }",
            "void f(){ if (x instanceof final O Tool) run(Tool::work); }",
            "void f(){ if (x instanceof P(O Tool, var b)) run(Tool::work); }",
            "void f(){ if (x instanceof P(Q(var Tool), var b)) run(Tool::work); }",
            "void f(){ switch (x) { case O Tool -> run(Tool::work); default -> {} } }",
            "void f(){ switch (x) { case O Tool when Tool.ok() -> run(Tool::work); default -> {} } }",
            "void f(){ switch (x) { case P(O Tool) -> run(Tool::work); default -> {} } }",
            "void f(){ switch (x) { case O Tool: run(Tool::work); break; default: } }",
            "Object f(){ return switch (x) { case P(var Tool) -> g(Tool::work); default -> 1; }; }",
            "<Tool> void f(){ run(Tool::work); }",
            "<@X Tool extends B & C> void f(){ run(Tool::work); }",
            "<Tool> A(){ run(Tool::work); }",
            "void f(){ class Tool {} run(Tool::work); }",
            "void f(){ record Tool(int a) {} run(Tool::work); }",
            "void f(){ enum Tool { X } run(Tool::work); }",
            "void f(){ interface Tool {} run(Tool::work); }",
            "class Tool {} void f(){ run(Tool::work); }",
            "@interface Tool {} void f(){ run(Tool::work); }",
            "void f(){ record R(O Tool) { R { run(Tool::work); } } }",
            "void f(){ new O(){ O Tool; void g(){ run(Tool::work); } }; }",
        ] {
            none("Java", &[tool, ("A.java", &format!("class A {{\n{member}\n}}"))]);
        }
        for file in [
            "class A<Tool> { void f(){ run(Tool::work); } }",
            "interface A<Q, Tool extends B> { default void f(){ run(Tool::work); } }",
            "record A<Tool>(int a) { void f(){ run(Tool::work); } }",
            "record A(int a, O Tool) { void f(){ run(Tool::work); } }",
            "record A(O Tool) { A { run(Tool::work); } }",
            "record A(O... Tool) { void f(){ run(Tool::work); } }",
            "interface A { O Tool = x; default void f(){ run(Tool::work); } }",
            "@interface A { O Tool = x; Q q = run(Tool::work); }",
            "enum A { Tool(1); void f(){ run(Tool::work); } }",
            "enum A { X { void g(){ run(Tool::work); } }, Tool; }",
            "import static p.C.Tool;\nclass A { void f(){ run(Tool::work); } }",
            "import p.Tool;\nclass A { void f(){ run(Tool::work); } }",
            "class A extends B { void f(){ run(Tool::work); } }\nclass B { O Tool; }",
            "class A { void f(){ run(Tool::work); } }\nclass Tool {}",
        ] {
            none("Java", &[tool, ("A.java", file)]);
        }
        let user = "{ void f() { run(Tool::work); } }";
        for (head, base) in [
            (
                "class A extends B",
                "class B extends C {} class C { O a, Tool; }",
            ),
            ("class A implements B", "interface B { O Tool = x; }"),
        ] {
            none(
                "Java",
                &[
                    tool,
                    ("A.java", &format!("{head} {user}")),
                    ("B.java", base),
                ],
            );
        }
        let used = "class A extends B { void f() { for (O x : Tool.all()) run(Tool::work); } }";
        let base = "/** put(Tool, x) */ class B { O x = Tool.first(); // Tool;\n }";
        let files = sources(&[tool, ("A.java", used), ("B.java", base)]);
        assert_eq!(value_edges("Java", &files).len(), 1);
    }

    #[test]
    fn csharp_names_that_hide_a_method_or_a_type() {
        let tool = ("T.cs", "static class Tool { public static void Work() {} }");
        for member in [
            "void F(){ foreach (O N in xs) Run(U); }",
            "void F(){ foreach (var N in xs) { Run(U); } }",
            "void F(){ foreach (var (a, N) in xs) Run(U); }",
            "void F(){ foreach ((int a, O N) in xs) Run(U); }",
            "void F(){ foreach (var (a, (b, N)) in xs) Run(U); }",
            "async void F(){ await foreach (var N in xs) Run(U); }",
            "void F(){ foreach (ref var N in xs) Run(U); }",
            "void F(){ for (O N = x;;) Run(U); }",
            "void F(){ using (var N = x) Run(U); }",
            "void F(){ using var N = x; Run(U); }",
            "async void F(){ await using var N = x; Run(U); }",
            "unsafe void F(){ fixed (int* N = x) Run(U); }",
            "void F(){ O N = x; Run(U); }",
            "void F(){ O a, N; Run(U); }",
            "void F(){ const int N = 1; Run(U); }",
            "void F(){ ref O N = ref x; Run(U); }",
            "void F(){ scoped S N = x; Run(U); }",
            "void F(){ T(out var N); Run(U); }",
            "void F(){ T(out O N); Run(U); }",
            "void F(){ var (N, b) = x; Run(U); }",
            "void F(){ (O N, var b) = x; Run(U); }",
            "void F(){ var (a, (N, b)) = x; Run(U); }",
            "void F(){ try {} catch (E N) { Run(U); } }",
            "void F(){ try {} catch (E N) when (Run(U)) {} }",
            "void F(O N){ Run(U); }",
            "void F(ref O N){ Run(U); }",
            "void F(params O[] N){ Run(U); }",
            "void F(int a, params O[] N){ Run(U); }",
            "void F(O N = null){ Run(U); }",
            "A(O N){ Run(U); }",
            "A(O N) : base(Run(U)) {}",
            "object this[O N] => Run(U);",
            "object this[O N] { get { return Run(U); } }",
            "public static A operator +(A N, A b) => Run(U);",
            "public static implicit operator A(O N) => Run(U);",
            "void F(){ void N() {} Run(U); }",
            "void F(){ void G(O N) { Run(U); } }",
            "void F(){ Run(U); void N() {} }",
            "void F(){ static async Task N(int a) => 1; Run(U); }",
            "void F(){ Run(N => Run(U)); }",
            "void F(){ Run((a, N) => Run(U)); }",
            "void F(){ Run((N) => Run(U)); }",
            "void F(){ Run((O a, O N) => { Run(U); }); }",
            "void F(){ Run(async N => Run(U)); }",
            "void F(){ Run(static N => Run(U)); }",
            "void F(){ var f = O (O N) => Run(U); }",
            "void F(){ var f = (params O[] N) => Run(U); }",
            "void F(){ D f = (ref O N) => Run(U); }",
            "void F(){ Run(delegate (O N) { Run(U); }); }",
            "void F(){ if (x is O N) Run(U); }",
            "void F(){ if (x is var N) Run(U); }",
            "void F(){ if (x is not O N) return; Run(U); }",
            "void F(){ if (x is { P: O N }) Run(U); }",
            "void F(){ if (x is { P: var N }) Run(U); }",
            "void F(){ if (x is { P: 1 } N) Run(U); }",
            "void F(){ if (x is { } N) Run(U); }",
            "void F(){ if (x is Q { P: 1 } N) Run(U); }",
            "void F(){ if (x is (var N, 1)) Run(U); }",
            "void F(){ if (x is Q(1, 2) N) Run(U); }",
            "void F(){ if (x is var (a, N)) Run(U); }",
            "void F(){ if (x is [1, 2] N) Run(U); }",
            "void F(){ if (x is List<int> N) Run(U); }",
            "void F(){ if (x is int[] N) Run(U); }",
            "void F(){ if (x is (O or P) and var N) Run(U); }",
            "void F(){ switch (x) { case O N: Run(U); break; } }",
            "void F(){ switch (x) { case O N when Run(U): break; } }",
            "void F(){ switch (x) { case var N: Run(U); break; } }",
            "object F() => x switch { O N => Run(U), _ => 1 };",
            "object F() => x switch { O N when Run(U) => 1, _ => 1 };",
            "object F() => x switch { { P: O N } => Run(U), _ => 1 };",
            "void F(){ switch (x) { case 1: O N = y; Run(U); break; } }",
            "object F() => from N in xs select Run(U);",
            "object F() => from O N in xs select Run(U);",
            "object F() => from a in xs from N in a select Run(U);",
            "object F() => from a in xs from O N in a select Run(U);",
            "object F() => from a in xs let N = a select Run(U);",
            "object F() => from a in xs join N in ys on a equals N select Run(U);",
            "object F() => from a in xs join O N in ys on a equals N select Run(U);",
            "object F() => from a in xs join b in ys on a equals b into N select Run(U);",
            "object F() => from a in xs group a by a into N select Run(U);",
            "object F() => from a in xs select a into N select Run(U);",
            "void F<N>(){ Run(U); }",
            "Func<O,O> f = N => Run(U);",
            "Func<O,O> P => N => Run(U);",
            "object P { get { var N = 1; return Run(U); } }",
            "event D E { add { var N = 1; Run(U); } remove {} }",
            "~A(){ var N = 1; Run(U); }",
            "void F(){ switch (x) { case var (a, N): Run(U); break; } }",
            "object F() => x switch { var (a, N) => Run(U), _ => 1 };",
            "object F() => (x, y) switch { (var N, _) => Run(U), _ => 1 };",
            "object F() => x switch { [var N, _] => Run(U), _ => 1 };",
        ] {
            let named = |name: &str, used: &str| {
                let word =
                    regex::Regex::new(r"\bN\b").map(|n| n.replace_all(member, name).into_owned());
                word.unwrap_or_default()
                    .replace("Run(U)", &format!("Run({used})"))
            };
            let bare = format!(
                "class A {{ static void Work() {{}}\n{}\n}}",
                named("Work", "Work")
            );
            none("C#", &[("A.cs", &bare)]);
            let typed = format!("class A {{\n{}\n}}", named("Tool", "Tool.Work"));
            none("C#", &[tool, ("A.cs", &typed)]);
        }
        for file in [
            "class A<Tool> { void F(){ Run(Tool.Work); } }",
            "interface A<in Tool> { void F(){ Run(Tool.Work); } }",
            "class A(O Tool) { void F(){ Run(Tool.Work); } }",
            "struct A(O Tool) { void F(){ Run(Tool.Work); } }",
            "record A(O Tool) { void F(){ Run(Tool.Work); } }",
            "record struct A(O Tool) { void F(){ Run(Tool.Work); } }",
            "class A(params O[] Tool) { void F(){ Run(Tool.Work); } }",
            "class A(O Tool) : B(Run(Tool.Work)) {}",
            "class A { O a, Tool; void F(){ Run(Tool.Work); } }",
            "class A { O Tool { get; } void F(){ Run(Tool.Work); } }",
            "class A { event D Tool; void F(){ Run(Tool.Work); } }",
            "class A { void Tool(){} void F(){ Run(Tool.Work); } }",
            "class A { enum Tool { Work } void F(){ Run(Tool.Work); } }",
            "class A { delegate void Tool(); void F(){ Run(Tool.Work); } }",
            "using Tool = X.Y;\nclass A { void F(){ Run(Tool.Work); } }",
            "namespace Q { using Tool = X.Y; class A { void F(){ Run(Tool.Work); } } }",
            "global using Tool = X.Y;\nclass A { void F(){ Run(Tool.Work); } }",
            "extern alias Tool;\nclass A { void F(){ Run(Tool.Work); } }",
            "namespace Q.Tool { class Z {} }\nnamespace Q { class A { void F(){ Run(Tool.Work); } } }",
            "var Tool = x;\nRun(Tool.Work);",
            "Run(Tool => Run(Tool.Work));",
            "file class Tool {}\nclass A { void F(){ Run(Tool.Work); } }",
            "class A : B { void F(){ Run(Tool.Work); } }\nclass B { protected O Tool; }",
            "class A : B { void F(){ Run(Tool.Work); } }\nclass B : C {}\nclass C { protected O Tool => x; }",
        ] {
            none("C#", &[tool, ("A.cs", file)]);
        }
        for file in [
            "class O { static void Work(){} class A(O Work) { void F(){ Run(Work); } } }",
            "class O { static void Work(){} record A(O Work) { void F(){ Run(Work); } } }",
            "class O { static void Work(){} class A(params O[] Work) { void F(){ Run(Work); } } }",
            "var Work = x;\nRun(Work);\nclass Q { static void Work(){} }",
            "void Work(){}\nRun(Work);",
            "class O { static void Work(){} enum A { Work, X = Work } }",
            "class O { static void Work(){} struct A { int a, Work; void F(){ Run(Work); } } }",
            "class O { static void Work(){} unsafe struct A { fixed int Work[3]; void F(){ Run(Work); } } }",
            "class O { static void Work(){} class A { D Work { get; } = Run(Work); } }",
            "class O { static void Work(){} class A<Work> { void F(){ Run(Work); } } }",
        ] {
            none("C#", &[("A.cs", file)]);
        }
        let user = ("A.cs", "class A { void F() { Run(Tool.Work); } }");
        none("C#", &[tool, user, ("G.cs", "global using Tool = X.Y;")]);
        none("C#", &[tool, user, ("O.cs", "class Tool {}")]);
        for other in [
            "file class Tool { public static void Work() {} }",
            "class Z { object F() => from b in xs join Tool.K a in ys on a equals b select a; }",
            "namespace Q.Tool { class Z {} }",
        ] {
            let files = sources(&[tool, user, ("O.cs", other)]);
            assert_eq!(value_edges("C#", &files).len(), 1, "{other}");
        }
    }

    #[test]
    fn rust_names_that_hide_a_function_or_a_type() {
        for item in [
            "fn f(work: fn()) { run(work); }",
            "fn f(mut work: O) { run(work); }",
            "fn f(&work: &O) { run(work); }",
            "fn f((a, work): (O,O)) { run(work); }",
            "fn f(S { work, .. }: S) { run(work); }",
            "fn f(S { a: work, .. }: S) { run(work); }",
            "fn f([work, _]: [O;2]) { run(work); }",
            "fn f() { let work = 1; run(work); }",
            "fn f() { let work: O; run(work); }",
            "fn f() { let mut work = 1; run(work); }",
            "fn f() { let ref work = x; run(work); }",
            "fn f() { let (a, work) = x; run(work); }",
            "fn f() { let (ref mut work, _) = x; run(work); }",
            "fn f() { let Some(work) = x else { return; }; run(work); }",
            "fn f() { let S { ref work } = x; run(work); }",
            "fn f() { let [a, work @ ..] = x; run(work); }",
            "fn f() { if let Some(work) = x { run(work); } }",
            "fn f() { if a && let Some(work) = x && ok(work) { run(work); } }",
            "fn f() { if let A(work) | B(work) = x { run(work); } }",
            "fn f() { if a {} else if let Some(work) = x { run(work); } }",
            "fn f() { while let Some(work) = x.next() { run(work); } }",
            "fn f() { while let Some(work) = x.next() && a { run(work); } }",
            "fn f() { for work in xs { run(work); } }",
            "fn f() { for (i, work) in xs { run(work); } }",
            "fn f() { for &work in xs { run(work); } }",
            "fn f() { 'a: for work in xs { run(work); } }",
            "fn f() { match x { work => run(work), } }",
            "fn f() { match x { Some(work) => run(work), _ => {} } }",
            "fn f() { match x { Some(work) if run(work) => 1, _ => 2 } }",
            "fn f() { match x { work @ 1..=2 => run(work), _ => {} } }",
            "fn f() { match x { S { work } => run(work), _ => {} } }",
            "fn f() { match x { &work => run(work) } }",
            "fn f() { match x { A(B { c: [work, ..] }) => run(work), _ => {} } }",
            "fn f() -> O { match x { work => work } }",
            "fn f() { run(|work| run(work)); }",
            "fn f() { run(|work: O| run(work)); }",
            "fn f() { run(|(a, work)| run(work)); }",
            "fn f() { run(|&work| run(work)); }",
            "fn f() { run(|mut work| run(work)); }",
            "fn f() { run(|mut work: O| run(work)); }",
            "fn f() { run(move |a, work| { run(work) }); }",
            "fn f() { run(async move |work| { run(work) }); }",
            "fn f() { run(|S { work, .. }| run(work)); }",
            "fn f() { run(|work: O| -> O { work }); }",
            "fn f<const work: usize>() { run(work); }",
            "fn f() { const work: O = 1; run(work); }",
            "fn f() { static work: O = 1; run(work); }",
            "fn f() { static mut work: O = 1; run(work); }",
            "fn f() { fn work() {} run(work); }",
            "fn f() { run(work); fn work() {} }",
            "fn f() { struct work; run(work); }",
            "fn f() { struct work(i32); run(work); }",
            "fn f() { use a::work; run(work); }",
            "fn f() { use a::b as work; run(work); }",
            "fn f() { use a::{b, work}; run(work); }",
            "fn f() { use K::*; run(work); }\nenum K { work }",
            "fn f() { { use a::*; run(work); } }",
            "fn f() { use K::{work}; run(work); }\nenum K { work }",
            "fn f() { extern \"C\" { fn work(); } run(work); }",
            "fn f() { extern \"C\" { static work: O; } run(work); }",
            "fn f() { let x = 1; tokio::pin!(work); run(work); }",
            "fn f() { bind!(work = 1); run(work); }",
            "fn f() { bind! { work = 1 } run(work); }",
            "fn f() { m!(|work| run(work)); }",
            "fn f() { m!(run(work)); }",
            "fn f() { match x { p!(work) => run(work), _ => {} } }",
            "fn f() { let p!(work) = x; run(work); }",
            "fn f() { select! { work = x => run(work), } }",
            "struct Q; impl Q { fn f(&self, work: O) { run(work); } }",
            "trait Q { fn f(work: O) { run(work); } }",
            "struct Q; impl<const work: usize> Q { fn f() { run(work); } }",
            "struct Q; impl Q { const A: O = |work| run(work); }",
            "static A: O = |work| run(work);",
            "const A: O = { let work = 1; run(work) };",
            "static A: O = { fn work() {} run(work) };",
            "fn f() { let work = 1; let c = || run(work); }",
            "fn f() { let work = 1; async { run(work) }; }",
            "fn f(work: O) { S { work }; }",
            "unsafe fn f(work: O) { run(work); }",
            "extern \"C\" fn f(work: O) { run(work); }",
            "fn f() { loop { let work = 1; run(work); } }",
            "fn f(work: impl Fn()) { run(&work); }",
            "fn f() { let r = { let work = 1; work }; run(r); }",
        ] {
            none(
                "Rust",
                &[("src/lib.rs", &format!("fn work() {{}}\n{item}\n"))],
            );
            let inner = format!("fn work() {{}}\nmod m {{ use super::work;\n{item}\n}}\n");
            none("Rust", &[("src/lib.rs", &inner)]);
        }
        for item in [
            "fn f<Tool: X>() { run(Tool::work); }",
            "struct Q<T>(T); impl<Tool: X> Q<Tool> { fn f() { run(Tool::work); } }",
            "trait Q<Tool: X> { fn f() { run(Tool::work); } }",
            "fn f() { struct Tool; run(Tool::work); }",
            "fn f() { enum Tool { A } run(Tool::work); }",
            "fn f() { type Tool = O; run(Tool::work); }",
            "fn f() { trait Tool {} run(Tool::work); }",
            "fn f() { union Tool { a: i32 } run(Tool::work); }",
            "fn f() { use a::Tool; run(Tool::work); }",
            "fn f() { use a::B as Tool; run(Tool::work); }",
            "fn f() { use a::*; run(Tool::work); }",
            "mod q { type Tool = u8; fn f() { run(Tool::work); } }",
            "mod q { use super::*; type Tool = u8; fn f() { run(Tool::work); } }",
            "mod q { use a::Tool; fn f() { run(Tool::work); } }",
            "mod q { use super::*; use a::Tool; fn f() { run(Tool::work); } }",
            "mod q {\nuse a::Tool;\nfn f() { run(Tool::work); } }",
            "mod q { fn f() { run(Tool::work); } }",
            "trait Q { type Tool; fn f() { run(Self::Tool::work); } }",
            "fn f() { m!(Tool); run(Tool::work); }",
            "mod api { pub fn work(){} }\nfn f() { mod api { } run(api::work); }",
            "mod api { pub fn work(){} }\nfn f() { use a::api; run(api::work); }",
            "mod api { pub fn work(){} }\nfn f() { use a::*; run(api::work); }",
        ] {
            let code = format!("pub struct Tool;\nimpl Tool {{ pub fn work() {{}} }}\n{item}\n");
            none("Rust", &[("src/lib.rs", &code)]);
        }
        // An item macro can declare a name that hides a glob import's.
        none(
            "Rust",
            &[(
                "src/lib.rs",
                "fn work() {}\nmod m { use super::*; make!(work); fn f() { run(work); } }",
            )],
        );
        // These bind nothing the use can see.
        for item in [
            "group!(b, work);\nfn f() { run(work); }",
            "fn f() { assert!(ok(work)); println!(\"{}\", work); run(work); }",
            "static A: O = |work| 1;\nstatic B: O = [work];",
            "fn g() { use a::*; }\nfn f() { run(work); }",
        ] {
            let code = format!("fn work() {{}}\n{item}\n");
            assert_eq!(
                value_edges("Rust", &sources(&[("src/lib.rs", &code)])).len(),
                1,
                "{item}"
            );
        }
        for f in [
            "use K::*; run(Tool::work);",
            "tri!(x.map_err(Tool::work)); run(Tool::work);",
        ] {
            let code = format!(
                "struct Tool;\nimpl Tool {{ fn work() {{}} }}\nenum K {{ A }}\nfn f() {{ {f} }}"
            );
            assert_eq!(
                value_edges("Rust", &sources(&[("src/lib.rs", &code)])).len(),
                1,
                "{f}"
            );
        }
    }
}

#[test]
fn names_that_no_longer_mean_the_method() {
    for (language, path) in [("JavaScript", "main.js"), ("TypeScript", "main.ts")] {
        for write in [
            "[this.work] = x",
            "({ a: this.work } = x)",
            "[...this.work] = x",
            "[this.work = 1] = x",
        ] {
            let code = format!(
                "class A {{ work() {{}} constructor() {{ {write}; }} f() {{ run(this.work) }} }}"
            );
            values(language, &[(path, &code)], path, "A.work");
        }
    }
    // The `@` here is the source's own.
    let code = "class A:\n def work(self): pass\n @staticmethod\n def f(self): run(self.work)\n def g(self): run(self.work)";
    assert_eq!(
        value_edges("Python", &sources(&[("app.py", code)])),
        [("A.g".to_owned(), "A.work".to_owned(), 1.0)]
    );
    let tool = ("Tool.java", "class Tool { static void work() {} }");
    let user = (
        "A.java",
        "class A extends B { void f() { run(Tool::work); } }",
    );
    values(
        "Java",
        &[
            tool,
            user,
            (
                "B.java",
                "class B extends C {}\nclass C { static class Tool {} }",
            ),
        ],
        "Tool.java",
        "Tool.work",
    );
    values(
        "Java",
        &[
            tool,
            (
                "A.java",
                "class A extends B { void f() { run(Tool::@work); } }",
            ),
            ("B.java", "class B { static class Other {} }"),
        ],
        "Tool.java",
        "Tool.work",
    );
}

/// `@` marks the uses of the function of `src/lib.rs` or `src/api.rs`.
#[test]
fn an_explicit_rust_import_is_followed() {
    // Each module names the function of the file's own module.
    let own = [
        "mod m { use super::work; fn f() { let cb: fn() = @work; } }",
        "mod m {\n use super::work;\n fn f() { run(@work); }\n}",
        "mod m { use super::{work, other as o}; fn f() { run(@work); run(o); } }",
        "mod m { use super::work as w; fn f() { run(@w); } fn work() {} fn g() { run(@work); } }",
        "mod m { use crate::work; fn f() { run(@work); } }",
        "mod m { use crate::{self as c, work as w}; fn f() { run(@w); run(c::@work); } }",
        "mod m { mod n { use super::super::work; fn f() { run(@work); } } }",
        "mod m { use super::work; mod n { use super::work as v; fn f() { run(@v); } } }",
        "mod m { pub use super::work; } mod n { use super::m::work; fn f() { run(@work); } }",
        "mod m { pub use super::*; } mod n { use crate::m; fn f() { run(m::@work); } }",
        "mod m { fn f() { run(super::@work); run(crate::@work); run(self::work); } }",
        "use self::work as w; fn f() { run(@w); run(self::@work); }",
        "mod m { const F: fn() = super::@work; }",
        // None of these is that function.
        "mod m { use super::k::work; fn f() { run(work); } } mod k { pub const work: i32 = 0; }",
        "mod m { use super::K::work; fn f() { run(work); } } enum K { work }",
        "mod m { use super::k::work; fn f() { run(work); } } enum k { work }",
        "mod m { use ext::work; fn f() { run(work); } }",
        "mod m { use ext::*; fn f() { run(work); } }",
        "mod m { use super::work; fn f(work: i32) { run(work); } }",
        "mod m { use super::work; fn f() { work(); } }",
        "mod m { #[cfg(a)] use super::work; #[cfg(b)] use ext::work; fn f() { run(work); } }",
        "mod m { mod work {} fn f() { run(self::work); } }",
        "mod m { use self::n::work; mod n { use super::work; } fn f() { run(work); } }",
    ];
    for code in own {
        let code = format!("fn work() {{}}\nfn other() {{}}\n{code}\n");
        values("Rust", &[("src/lib.rs", &code)], "src/lib.rs", "work");
    }
    // Each names the function of another file.
    let api = [
        "mod m { use crate::api::work; fn f() { run(@work); } }",
        "mod m { use super::api::work as w; fn f() { run(@w); } }",
        "mod m { use super::api; fn f() { run(api::@work); } }",
        "mod m { use super::*; use api::work as w; fn f() { run(@w); } }",
        "use api::work as w; mod m { use super::w as v; fn f() { run(@v); } } fn g() { run(@w); }",
        "use self::api::{work}; fn f() { run(@work); }",
        "mod m { use super::api::K::work; fn f() { run(work); } }",
        "mod m { use crate::api::work; } mod n { use ext::*; fn f() { run(work); } }",
        "mod m { use crate::api::work; } use ext::*; fn f() { run(work); }",
        "mod m { use ext::work; } fn work() {} mod n { use super::work; fn f() { run(work); } }",
    ];
    for code in api {
        for code in [code.to_owned(), code.replace("use ", "\nuse ")] {
            let code = format!("mod api;\n{code}\n");
            let files = [
                ("src/lib.rs", code.as_str()),
                ("src/api.rs", "pub fn work() {}\npub enum K { work }"),
            ];
            values("Rust", &files, "src/api.rs", "work");
        }
    }
    // `crate` in a file below the root is not that file.
    for root in ["use crate::work;", "\n use super::super::work;\n"] {
        let api = format!("fn work() {{}}\nmod m {{ {root} use super::work as w; fn f() {{ run(work); }} fn g() {{ run(w); }} }}");
        let mut inv = inventory(
            "Rust",
            &sources(&[
                ("Cargo.toml", "[package]\nname = \"app\"\n"),
                ("src/lib.rs", "mod api;\npub fn work() {}"),
                ("src/api.rs", &api),
            ]),
        );
        let mut found = Vec::new();
        crate::resolve_base_relations(&mut inv, |edge: Relation| {
            if edge.kind == "X-ENTIRE:REFERENCES" {
                let user = edge.from_id.ends_with(":f");
                found.push((user, edge.to_id.contains("src/lib.rs")));
            }
        });
        found.sort_unstable();
        assert_eq!(found, [(false, false), (true, true)], "{root}");
    }
}

#[test]
fn a_member_that_is_no_method_hides_the_outer_one() {
    for member in [
        "const int Work = 1;",
        "static int Work;",
        "int Work { get; }",
        "int Work => 1;",
        "event Action Work;",
        "event Action Work { add {} remove {} }",
    ] {
        values("C#", &[("A.cs", &format!("class A {{ static void Work() {{}} class B {{ {member} void F() {{ Run(Work); }} }} class C {{ void F() {{ Run(@Work); }} }} }}"))], "A.cs", "A.Work");
    }
    let tool = ("Tool.java", "class Tool { static void work() {} }");
    for code in [
        "enum E { Tool; void f() { run(Tool::work); } }",
        "class A { int Tool; void f() { run(Tool::work); } }",
        "record A(Object Tool) { void f() { run(Tool::work); } }",
        "class A { void f(Object o) { if (o instanceof P(X Tool)) { run(Tool::work); } } }",
    ] {
        values("Java", &[tool, ("A.java", code)], "Tool.java", "Tool.work");
    }
    values(
        "Java",
        &[
            tool,
            ("A.java", "enum E { One; void f() { run(Tool::@work); } }"),
        ],
        "Tool.java",
        "Tool.work",
    );
}

#[test]
fn a_static_field_reads_the_static_method() {
    for (language, path) in [("JavaScript", "main.js"), ("TypeScript", "main.ts")] {
        values(language, &[(path, "class A { static work() {} static cb = this.@work; static c = x ? this.@work : 1; static d = () => run(this.@work); static { run(this.@work); on(() => run(this.@work)); on(function () { run(this.work) }) } e = this.work; f = () => run(this.work); static o = { m() { run(this.work) } } }")], path, "A.work");
        values(language, &[(path, "class A { work() {} static cb = this.work; static d = () => run(this.work); static { run(this.work) } e = this.@work; f = () => run(this.@work); [run(this.work)] = 1; [run(this.work)]() {} }")], path, "A.work");
        // With both, each use names the one of its own kind.
        let files = sources(&[(path, "class A {\n work() {}\n static work() {}\n static cb = this.work;\n static { run(this.work) }\n}\nclass B {\n work() {}\n static work() {}\n cb = this.work;\n}")]);
        let mut inv = inventory(language, &files);
        let mut lines: Vec<_> = Vec::new();
        let symbols: HashMap<_, _> = inv.files[0]
            .symbols
            .iter()
            .map(|s| (s.id.clone(), s.start_line))
            .collect();
        crate::resolve_base_relations(&mut inv, |edge: Relation| {
            if edge.kind == "X-ENTIRE:REFERENCES" {
                lines.push(symbols.get(&edge.to_id).copied());
            }
        });
        lines.sort_unstable();
        lines.dedup();
        assert_eq!(lines, [Some(3), Some(8)], "{language}");
    }
    // A decorator runs outside the class. The `@` here is the source's own.
    let code =
        "class A { work() {} @on(this.work) m() {} @on(this.work) n = 1; go() { run(this.work) } }";
    assert_eq!(
        value_edges("TypeScript", &sources(&[("main.ts", code)])),
        [("A.go".to_owned(), "A.work".to_owned(), 1.0)]
    );
}

/// Every value reference as (from, to, confidence).
fn value_edges(language: &str, files: &[(String, String)]) -> Vec<(String, String, f64)> {
    resolved_values(&mut inventory(language, files))
}

fn inventory(language: &str, files: &[(String, String)]) -> Inventory {
    let mut inv = Inventory {
        full: true,
        files: files
            .iter()
            .map(|(path, code)| File {
                id: format!("file:{path}"),
                path: path.clone(),
                language: if path.ends_with(".toml") {
                    "TOML".into()
                } else {
                    language.into()
                },
                content: code.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    inv
}

fn resolved_values(inv: &mut Inventory) -> Vec<(String, String, f64)> {
    let mut rows = Vec::new();
    crate::resolve_base_relations(inv, |edge: Relation| {
        if edge.kind == "X-ENTIRE:REFERENCES" {
            let short = |id: &str| id.rsplit(':').next().unwrap_or(id).to_owned();
            rows.push((short(&edge.from_id), short(&edge.to_id), edge.confidence));
        }
    });
    rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    rows
}

fn sources(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let own = |s: &str| s.to_owned();
    files.iter().map(|(p, c)| (own(p), own(c))).collect()
}

#[test]
fn qualified_values_outside_a_function() {
    let cmds = (
        "Cmds.cs",
        "class Cmds { public static void Go() {} public static void Hid() {} }",
    );
    let uses = ("A.cs", "using System;\nclass A {\n static readonly Action Run = Cmds.@Go;\n Action Prop => Cmds.@Go;\n}\nclass B {\n int Cmds;\n Action Run = Cmds.Go;\n}\nclass C : B2 {\n Action Run = Cmds.Go;\n}\nclass B2 { protected int Cmds; }");
    values("C#", &[cmds, uses], "Cmds.cs", "Cmds.Go");
    values("Rust", &[("src/cmds.rs", "pub fn go() {}"), ("src/lib.rs", "mod cmds;\nstatic TABLE: &[fn()] = &[cmds::@go];\nstruct T;\nimpl T { const F: fn() = cmds::@go; }")], "src/cmds.rs", "go");
    values("Rust", &[("src/lib.rs", "struct T;\nimpl T { fn go() {} const F: fn() = Self::@go; const G: fn() = T::@go; }\nstruct U;\nimpl U { const F: fn() = Self::go; }")], "src/lib.rs", "T.go");
    values(
        "Java",
        &[
            ("Cmds.java", "class Cmds { static void go() {} }"),
            (
                "A.java",
                "class A { static final Runnable RUN = Cmds::@go; }",
            ),
        ],
        "Cmds.java",
        "Cmds.go",
    );
}

#[test]
fn overloads_beyond_one_declaration_give_no_edge() {
    let edges = |language: &str, files: &[(&str, &str)]| -> Vec<(String, f64)> {
        let mut found = value_edges(language, &sources(files));
        // The uses of one function become one record later.
        found.dedup();
        found.into_iter().map(|(_, to, c)| (to, c)).collect()
    };
    // Another part, a base of the repository, and a base of a base.
    let use_part = "partial class A { static void Go(int x) {} void F() { Run(Go); Run(A.Go); } }";
    assert_eq!(edges("C#", &[("A.cs", use_part)]).len(), 1);
    let part = "partial class A { static void Go(string x) {} }";
    assert_eq!(edges("C#", &[("A.cs", use_part), ("B.cs", part)]), []);
    let split = "partial class A { static partial void Go(int y); }";
    assert_eq!(edges("C#", &[("A.cs", use_part), ("B.cs", split)]).len(), 1);
    let derived =
        "class A : Mid { protected void Go(int x) {} void F() { Run(Go); Run(this.Go); } }\nclass Mid : Base {}";
    let base = "class Base { protected void Go(string x) {} }";
    assert_eq!(edges("C#", &[("A.cs", derived), ("B.cs", base)]), []);
    assert_eq!(
        edges(
            "Java",
            &[
                (
                    "A.java",
                    "class A extends Base { void go(int x) {} void f() { run(this::go); } }"
                ),
                ("Base.java", "class Base { void go(String x) {} }")
            ]
        ),
        []
    );
    assert_eq!(
        edges(
            "Java",
            &[
                ("A.java", "class A { void f() { run(T::go); } }"),
                (
                    "T.java",
                    "class T extends Base { static void go(int x) {} }"
                ),
                ("Base.java", "class Base { static void go(String x) {} }")
            ]
        ),
        []
    );
    // A replaced method is no overload, also with a generic base's types.
    for (code, base) in [
        ("class A extends Base { void go(int y) {} void f() { run(this::go); } }", "class Base { void go(final int x) {} }"),
        ("class A extends Base<String> { @Override void go(String y) {} void f() { run(this::go); } }", "class Base<T> { void go(T x) {} }"),
        ("class A extends Base { void go(int y) {} void f() { run(this::go); } }", "class Base { void other(String x) {} }"),
    ] {
        assert_eq!(edges("Java", &[("A.java", code), ("Base.java", base)]), [("A.go".to_owned(), 1.0)], "{code}");
    }
    let own = "class A : Base { protected override void Go(int x) {} void F() { Run(Go); } }";
    let base = "abstract class Base { protected abstract void Go(int y); }";
    assert_eq!(
        edges("C#", &[("A.cs", own), ("B.cs", base)]),
        [("A.Go".to_owned(), 1.0)]
    );
    // A base outside the repository can add an overload.
    assert_eq!(edges("C#", &[("A.cs", own)]), [("A.Go".to_owned(), 0.75)]);
    assert_eq!(
        edges(
            "Java",
            &[(
                "A.java",
                "class A extends Outside { void go() {} void f() { run(this::go); } }"
            )]
        ),
        [("A.go".to_owned(), 0.75)]
    );
    // Two parts in one file, and a method of an anonymous class, which is no
    // overload.
    let parts = "partial class A { void Go(int x) {} void F() { Run(Go); } } partial class A { void Go(string x) {} }";
    assert_eq!(edges("C#", &[("A.cs", parts)]), []);
    assert_eq!(
        edges("Java", &[("A.java", "class A { void go(int x) {} void f() { run(this::go); } Object g() { return new Object() { void go() {} }; } }")]).len(),
        1
    );
    // An interface adds no member to a C# class.
    assert_eq!(
        edges(
            "C#",
            &[(
                "A.cs",
                "class A : IOutside { void Go() {} void F() { Run(Go); } }"
            )]
        ),
        [("A.Go".to_owned(), 1.0)]
    );
}

#[test]
fn an_accessor_value_is_not_a_method_named_value() {
    let code = "class A { static void value() {} int P { get { return 1; } set { Run(value); } } int Q { init => Run(value); } event E Z { add { Run(value); } remove { Run(value); } } void F() { Run(@value); } }";
    // The `@` of the source marks the one use.
    assert_eq!(
        value_edges("C#", &sources(&[("A.cs", code)])),
        [("A.F".to_owned(), "A.value".to_owned(), 1.0)]
    );
}

#[test]
fn python_self_is_read_once_for_each_scope() {
    values("Python", &[("app.py", "class A:\n def work(self): pass\n def go(self, a, b):\n  run(self.@work, self.@work); return lambda: run(self.@work, lambda self: run(self.work))\n def no(this, self, a): run(self.work)\nclass B:\n def work(self): pass\n def go(self): run(self.work)")], "app.py", "A.work");
}

/// Many files that each declare a type of one name look up their own by its
/// path: they take about as long as files whose types have names of their own.
#[test]
fn types_of_one_name_in_many_files() {
    const FILES: usize = 800;
    for language in ["C#", "Java"] {
        let took = |name: &dyn Fn(usize) -> String| {
            let files: Vec<_> = (0..FILES)
                .map(|i| {
                    let helper = name(i);
                    if language == "C#" {
                        let uses = format!("void M() {{ Use({helper}.Run); }}\n").repeat(20);
                        (format!("p{i}/F.cs"), format!("namespace P{i} {{\nstatic class {helper} {{ public static void Run() {{}} }}\nclass C{i} {{\n{uses}}}\n}}\n"))
                    } else {
                        let uses = format!("void m() {{ use({helper}::run); }}\n").repeat(20);
                        (format!("p{i}/F.java"), format!("package p{i};\nclass {helper} {{ static void run() {{}} }}\nclass C{i} {{\n{uses}}}\n"))
                    }
                })
                .collect();
            let mut inv = inventory(language, &files);
            let started = std::time::Instant::now();
            // One edge for each of the twenty overloads that use it.
            assert_eq!(resolved_values(&mut inv).len(), FILES * 20, "{language}");
            started.elapsed()
        };
        let own = took(&|i| format!("Helper{i}"));
        let same = took(&|_| "Helper".to_owned());
        println!("{language} {own:?} {same:?}");
        assert!(
            same < own * 2 + std::time::Duration::from_millis(500),
            "{language}: {own:?} with names of their own, {same:?} with one name"
        );
    }
}
