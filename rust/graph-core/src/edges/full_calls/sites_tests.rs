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
