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
}

#[test]
fn literal_class_keys_hide_only_the_matching_method() {
    for (language, path) in [("JavaScript", "main.js"), ("TypeScript", "main.ts")] {
        for field in [
            r#"["work"] = 0;"#,
            "'work' = 0;",
            "[`work`] = () => 1;",
            r#"[/* key */ ("w\u006frk")] = 0;"#,
            r#"get ['w\x6frk']() { return 0; }"#,
        ] {
            let code = format!("class A {{ work() {{}} {field} go() {{ run(this.work) }} }}");
            assert!(
                value_edges(language, &sources(&[(path, &code)])).is_empty(),
                "{language}: {code}"
            );
        }
        values(language, &[(path, "class A { static ['work'] = 0; [work] = 1; [`wo${part}`] = 2; work() {} go() { run(this.@work) } }")], path, "A.work");
        values(
            language,
            &[(
                path,
                "class A { static work() {} static ['work'] = 0; static go() { run(this.work) } }",
            )],
            path,
            "A.work",
        );
    }
}

#[test]
fn escaped_keys_hide_methods_in_declarations_and_writes() {
    for (language, path) in [("JavaScript", "main.js"), ("TypeScript", "main.ts")] {
        for key in [
            r#""\work""#,
            r"'w\ork'",
            r"`\w\x6fr\u{6b}`",
            "'wo\\\nrk'",
            "\"wo\\\r\nrk\"",
            "`wo\\\rrk`",
            "'wo\\\u{2028}rk'",
            "`wo\\\u{2029}rk`",
        ] {
            let code = format!(
                "class A {{
                    work() {{}} [{key}] = 0;
                    go() {{ run(this.work) }}
                }}
                class B {{
                    work() {{}} constructor() {{ this[{key}] = 0; }}
                    go() {{ run(this.work) }}
                }}"
            );
            let mut inv = inventory(language, &sources(&[(path, &code)]));
            assert!(inv.failures.is_empty(), "{language}: {key:?}");
            assert!(resolved_values(&mut inv).is_empty(), "{language}: {key:?}");
        }
        let code = r#"class A {
            work() {} static ['\work'] = 0; ["\\work"] = 0; ['\worx'] = 0;
            test() {} ['\test'] = 0;
            go() { run(this.work, this.test) }
        }"#;
        assert_eq!(
            value_edges(language, &sources(&[(path, code)])),
            [
                ("A.go".into(), "A.test".into(), 1.0),
                ("A.go".into(), "A.work".into(), 1.0),
            ]
        );
    }
}

#[test]
fn quoted_svelte_values_require_one_unshadowed_name() {
    let code = r#"<script>
        function save() {}
        function close() {}
        function text() {}
        function local() {}
    </script>
    <Child callback="{save}" other = '{ close }' label="prefix{text}" suffix="{text}!"
           pair="{text}{save}" spaced=" {text}" plain="text" call="{text()}" />
    <Child let:item = "{local}"><Cell callback="{local}" /></Child>
    {#each items as local}<Child callback="{local}" />{/each}"#;
    assert_eq!(
        value_edges("Svelte", &sources(&[("Form.svelte", code)])),
        [
            ("Form".into(), "close".into(), 1.0),
            ("Form".into(), "save".into(), 1.0),
        ]
    );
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
                language: language.into(),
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
fn overloaded_methods_are_not_callback_targets() {
    let code = "class Menu {
        open(x: string): void;
        open(x: number): void;
        open(x: string | number) {}
        close() {}
        draw() { return <Item show={this.open} hide={this.@close}/>; }
    }";
    values(
        "TypeScript",
        &[("menu.tsx", code)],
        "menu.tsx",
        "Menu.close",
    );
    values(
        "TypeScript",
        &[("menu.tsx", &code.replace('@', ""))],
        "menu.tsx",
        "Menu.open",
    );
}
