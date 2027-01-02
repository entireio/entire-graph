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
fn python_alternatives() {
    values("Python", &[("app.py", "def work(): pass\ndef a(f): return f or @work\ndef b(f): return run(@work if f else None)\ndef c(f): return 1 if work else f or work()\ndef d(work): return work or 1")], "app.py", "work");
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
fn python_self_is_read_once_for_each_scope() {
    values("Python", &[("app.py", "class A:\n def work(self): pass\n def go(self, a, b):\n  run(self.@work, self.@work); return lambda: run(self.@work, lambda self: run(self.work))\n def no(this, self, a): run(self.work)\nclass B:\n def work(self): pass\n def go(self): run(self.work)")], "app.py", "A.work");
}

#[test]
fn python_value_paths() {
    values(
        "Python",
        &[(
            "pick.py",
            r#"def job(): pass
def pick(ok, send):
    chosen = (@job or None)
    send(ok and (@job if ok else @job))
    send(job and None)
    send(job())
    return None if job else @job
def shadow(job): return job or None
def changed():
    job = None
    return job
"#,
        )],
        "pick.py",
        "job",
    );
    values(
        "Python",
        &[(
            "pick.py",
            r#"class A:
    def job(self): pass
    def choose(self=None):
        a = self.@job
        return self.@job if a else self.@job
    def bad(self, other):
        self = other
        return self.job
    def nested(self):
        def shadow(self):
            self.job = None
            return self.job
        return self.@job
"#,
        )],
        "pick.py",
        "A.job",
    );
}

#[test]
fn python_captured_receiver() {
    values(
        "Python",
        &[(
            "use.py",
            r#"class Task:
    def work(self): pass
    def changed(self, other):
        def update():
            nonlocal self
            self = other
        update()
        return self.work
    def captured(self, other):
        def separate(self):
            def update():
                nonlocal self
                self = other
            update()
            return self.work
        def read():
            nonlocal self
            return self.@work
        return lambda: self.@work
    def shadow(self): return lambda self: self.work
"#,
        )],
        "use.py",
        "Task.work",
    );
}

#[test]
fn python_receiver_attributes_follow_the_first_parameter() {
    values(
        "Python",
        &[(
            "app.py",
            r#"class A:
    def build(self): pass
    def choose(obj: 'A'): return ((obj)).@build
    def nested(obj):
        def reset(obj): obj.build = 0
        return lambda: obj.@build
    def hidden(obj, target):
        def assign():
            nonlocal obj
            obj = target
        assign()
        return obj.build
    def unrelated(self, obj):
        obj.build = 0
        return self.@build
"#,
        )],
        "app.py",
        "A.build",
    );
    for assignment in [
        "def __init__(self): (self).build = 0",
        "def __init__(obj): obj.build = 0",
        "def __init__(obj): ((obj)).build, other = 0, 1",
        "def __init__(obj):\n        def change(): (obj).build = 0\n        change()",
    ] {
        let code = format!("class A:\n    def build(self): pass\n    {assignment}\n    def get(self): return self.build");
        values("Python", &[("app.py", &code)], "app.py", "A.build");
    }
}

#[test]
fn python_receiver_mutation_in_source_order() {
    values(
        "Python",
        &[(
            "use.py",
            r#"class Other: pass
class A:
    def work(self): pass
    def change(self):
        before = self.@work
        self = Other()
        self.work = 0
        return self.work
    def nested(obj):
        obj = Other()
        def replace(): obj.work = 0
        replace()
    def get(self): return self.@work
"#,
        )],
        "use.py",
        "A.work",
    );
    values(
        "Python",
        &[(
            "use.py",
            r#"class Other: pass
class A:
    def work(self): pass
    def change(self):
        self.work = 0
        self = Other()
    def get(self): return self.work
"#,
        )],
        "use.py",
        "A.work",
    );
}

#[test]
fn python_possible_receiver_writes() {
    for body in [
        "if flag: self = Other()\n        self.work = 0",
        "def set_value(): self.work = 0\n        set_value()\n        self = Other()",
        "for self in others: pass\n        self.work = 0",
        "try: self = Other()\n        except Exception: pass\n        self.work = 0",
        "self = self\n        self.work = 0",
    ] {
        let code=format!("class Other: pass\nclass A:\n    def work(self): pass\n    def replace(self, flag, others):\n        {body}\n    def choose(self): return self.work");
        values("Python", &[("use.py", &code)], "use.py", "A.work");
    }
    values(
        "Python",
        &[(
            "use.py",
            r#"class Other: pass
class A:
    def work(self): pass
    def replace(self, flag):
        if flag:
            self = Other()
            self.work = 0
    def choose(self): return self.@work
"#,
        )],
        "use.py",
        "A.work",
    );
}

#[test]
fn python_class_method_receiver() {
    let code = r#"class A:
    @classmethod
    def work(cls): pass
    @classmethod
    def changed(cls): pass
    @classmethod
    def replace(cls): (cls).changed = 0
    @classmethod
    def choose(cls): return (cls.work, cls.changed)
"#;
    assert_eq!(
        value_edges("Python", &sources(&[("use.py", code)])),
        [("A.choose".to_owned(), "A.work".to_owned(), 1.0)]
    );
}

#[test]
fn python_receiver_rebound_to_import() {
    values(
        "Python",
        &[
            ("helpers.py", "def work(): pass"),
            (
                "app.py",
                r#"class A:
    def work(self): pass
    def get(self):
        import helpers as self
        return self.@work
    def wrapped(obj):
        import helpers as obj
        return (obj).@work
    def hidden(self):
        import helpers as self
        self = None
        return self.work
"#,
            ),
        ],
        "helpers.py",
        "work",
    );
}

#[test]
fn python_builtin_method_decorators() {
    let code = r#"import builtins
import builtins as lib
from builtins import staticmethod as static
class A:
    def work(self): pass
    @builtins.staticmethod
    def borrow(self): return self.work
    @lib.staticmethod
    def alias(self): return self.work
    @static
    def short(self): return self.work
    @lib.classmethod
    def owner(cls): return cls
    def choose(self): return (self.borrow, self.alias, self.short, self.owner)
"#;
    let mut edges = value_edges("Python", &sources(&[("use.py", code)]));
    edges.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(
        edges,
        ["A.alias", "A.borrow", "A.owner", "A.short"].map(|to| (
            "A.choose".to_owned(),
            to.to_owned(),
            1.0
        ))
    );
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
    // The `@` here is the source's own.
    let code = "class A:\n def work(self): pass\n @staticmethod\n def f(self): run(self.work)\n def g(self): run(self.work)";
    assert_eq!(
        value_edges("Python", &sources(&[("app.py", code)])),
        [("A.g".to_owned(), "A.work".to_owned(), 1.0)]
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

#[test]
fn java_overloads_whose_parameter_types_only_share_a_name() {
    let code = "class Base {\n static class Arg {}\n void take(Arg v) {}\n void put(Base.Arg v) {}\n void one(Other v) {}\n}\nclass Other {}\nclass Child extends Base {\n static class Arg {}\n void take(Arg v) {}\n @Override void put(Base.Arg v) {}\n void one(Other v) {}\n void go() { run(this::NAME); }\n}";
    for (name, linked) in [("take", false), ("put", true), ("one", true)] {
        let found = value_edges(
            "Java",
            &sources(&[("Child.java", &code.replace("NAME", name))]),
        );
        assert_eq!(!found.is_empty(), linked, "{name}: {found:?}");
    }
}

#[test]
fn java_qualified_parameters_depend_on_the_declaring_package() {
    let types = [
        (
            "p/Outer.java",
            "package p;\npublic class Outer { public static class Arg {} }",
        ),
        (
            "q/Outer.java",
            "package q;\npublic class Outer { public static class Arg {} }",
        ),
    ];
    for (base, child, linked) in [
        ("Outer.Arg", "Outer.Arg", false),
        ("Outer.Arg[]", "Outer.Arg[]", false),
        ("p.Outer.Arg", "q.Outer.Arg", false),
        ("p.Outer.Arg", "p.Outer.Arg", true),
    ] {
        let parent =
            format!("package p;\npublic class Base {{ public void put({base} arg) {{}} }}");
        let source = format!("package q;\nimport p.Base;\nclass Child extends Base {{ public void put({child} arg) {{}} void use() {{ take(this::put); }} void other() {{ take(Child::put); }} }}");
        let found = value_edges(
            "Java",
            &sources(&[
                types[0],
                types[1],
                ("p/Base.java", &parent),
                ("q/Child.java", &source),
            ]),
        );
        assert_eq!(
            found.len(),
            if linked { 2 } else { 0 },
            "{base}, {child}: {found:?}"
        );
    }
    let parent =
        "package b;\nimport p.Outer;\npublic class Base { public void put(Outer.Arg arg) {} }";
    let child = "package r;\nimport b.Base;\nimport p.Outer;\nimport java.util.*;\nclass Child extends Base { @Override public void put(Outer.Arg arg) {} void use() { take(this::put); } }";
    let found = value_edges(
        "Java",
        &sources(&[
            types[0],
            types[1],
            ("b/Base.java", parent),
            ("r/Child.java", child),
        ]),
    );
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn java_qualified_parameters_depend_on_the_enclosing_type() {
    let code = r#"class Parent {
    static class Box { static class Arg {} }
    void run(Box.Arg x) {}
    void keep(Parent.Box.Arg x) {}
    <T extends Box.Arg> void bound(T x) {}
}
class Child extends Parent {
    static class Box { static class Arg {} }
    void run(Box.Arg x) {}
    @Override void keep(Parent.Box.Arg x) {}
    <T extends Box.Arg> void bound(T x) {}
    void use() { take(this::run); take(this::keep); take(this::bound); }
}"#;
    let found = value_edges("Java", &sources(&[("Child.java", code)]));
    assert_eq!(found, [("Child.use".into(), "Child.keep".into(), 1.0)]);
}

#[test]
fn java_override_must_replace_each_inherited_signature() {
    let child = r#"import java.util.function.*;
class Child extends Base {
    @Override public boolean equals(Object o) { return false; }
    Predicate<String> bound() { return this::equals; }
    BiPredicate<Child, String> unbound() { return Child::equals; }
}"#;
    for (base, expected) in [
        ("public boolean equals(String s) { return true; }", 0),
        ("public boolean equals(java.lang.Object o) { return true; }", 2),
        ("private boolean equals(String s) { return true; }", 2),
        ("public boolean equals(Object o) { return true; } public boolean equals(String s) { return false; }", 0),
    ] {
        let parent = format!("class Base {{ {base} }}");
        let edges = value_edges("Java", &sources(&[("Base.java", &parent), ("Child.java",child)]));
        assert_eq!(edges.len(), expected, "{base}: {edges:?}");
        assert!(edges.iter().all(|(_, to, _)| to == "Child.equals"));
    }
}

#[test]
fn java_inheritance_respects_method_access() {
    let child = "package q;\nimport p.Base;\nclass Child extends Base { public void run(int x) {} void use() { take(Child::run); } }";
    for (access, linked) in [
        ("", true),
        ("protected", false),
        ("public", false),
        ("private", true),
    ] {
        let base = format!("package p;\npublic class Base {{ {access} void run(String s) {{}} }}");
        let edges = value_edges(
            "Java",
            &sources(&[("p/Base.java", &base), ("q/Child.java", child)]),
        );
        assert_eq!(edges.len(), usize::from(linked), "{access}: {edges:?}");
    }
    for (modifier, linked) in [("static", true), ("default", false), ("private", true)] {
        let source = format!("interface Base {{ {modifier} void run(String s) {{}} }}\nclass Child implements Base {{ public void run(int x) {{}} void use() {{ take(this::run); }} }}");
        let edges = value_edges("Java", &sources(&[("Child.java", &source)]));
        assert_eq!(edges.len(), usize::from(linked), "{modifier}: {edges:?}");
    }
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

mod java_bindings {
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
}
#[test]
fn java_nested_types_hide_package_types() {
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

#[test]
fn java_field_initializer() {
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
fn java_overloads_beyond_one_declaration_give_no_edge() {
    let edges = |language: &str, files: &[(&str, &str)]| -> Vec<(String, f64)> {
        let mut found = value_edges(language, &sources(files));
        // The uses of one function become one record later.
        found.dedup();
        found.into_iter().map(|(_, to, c)| (to, c)).collect()
    };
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
    // A base outside the repository can add an overload.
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
    assert_eq!(
        edges("Java", &[("A.java", "class A { void go(int x) {} void f() { run(this::go); } Object g() { return new Object() { void go() {} }; } }")]).len(),
        1
    );
}

#[test]
fn java_lexical_shadowing_and_excluded_receivers() {
    values("Java", &[("Tool.java","class Tool { static void work() {} }"), ("Use.java", "class Use extends Tool { void f(){ run(Tool::@work); for (Other Tool: items) run(Tool::work); run(Tool::@work); run(super::work); run(Tool::new); run(make()::work); } }")],"Tool.java","Tool.work");
}

#[test]
fn java_package_identity_and_ambiguous_imports() {
    let left = (
        "left/Tool.java",
        "package left;\npublic class Tool { public static void task() {} }",
    );
    let right = (
        "right/Tool.java",
        "package right;\npublic class Tool { public static void task() {} }",
    );
    let file = (
        "app/A.java",
        "package app;\nimport left.Tool;\nclass A { Runnable r = Tool::@task; }",
    );
    values("Java", &[left, right, file], "left/Tool.java", "Tool.task");
    for imports in [
        "import left.*;\nimport right.*;",
        "import missing.Tool;",
        "import left.Tool;\nimport right.Tool;",
    ] {
        let code = format!("package app;\n{imports}\nclass A {{ Runnable r = Tool::task; }}");
        assert!(
            value_edges("Java", &sources(&[left, right, ("app/A.java", &code)])).is_empty(),
            "{imports}"
        );
    }
}

#[test]
fn java_same_name_in_many_packages() {
    // Repeated names must select the declaration in each reader's package.
    let files:Vec<_>=(0..80).map(|i|(format!("p{i}/A.java"),format!("package p{i};\nclass Helper {{ static void run() {{}} }}\nclass A {{ Runnable use() {{ return Helper::run; }} }}"))).collect();
    let mut inv = inventory("Java", &files);
    let mut count = 0;
    crate::resolve_base_relations(&mut inv, |edge: Relation| {
        if edge.kind == "X-ENTIRE:REFERENCES" {
            count += 1;
            assert_eq!(
                edge.from_id.split(":method:").next(),
                edge.to_id.split(":method:").next()
            );
        }
    });
    assert_eq!(count, files.len());
}

#[test]
fn java_pattern_names_follow_the_matching_paths() {
    values(
        "Java",
        &[(
            "Use.java",
            r#"class Tool { static void ping() {} }
class Use {
    Runnable pick(Object x) {
        if (x instanceof Other Tool) return Tool::ping;
        return Tool::@ping;
    }
    Runnable guard(Object x) {
        if (!(x instanceof Other Tool)) { return Tool::@ping; }
        return Tool::ping;
    }
    Runnable choose(Object x) {
        return x instanceof Other Tool ? Tool::ping : Tool::@ping;
    }
    Runnable repeat(Object x) {
        while (!(x instanceof Other Tool)) { take(Tool::@ping); x = next(); }
        return Tool::ping;
    }
    void condition(Object x) {
        boolean ok = x instanceof Other Tool && ok(Tool::ping);
        take(Tool::@ping);
        if (x instanceof Other Tool && ok(Tool::ping)) take(Tool::ping);
        else take(Tool::@ping);
        if (!(x instanceof Other Tool) || ok(Tool::ping)) take(Tool::@ping);
        else take(Tool::ping);
        take(Tool::@ping);
    }
}"#,
        )],
        "Use.java",
        "Tool.ping",
    );
}

#[test]
fn java_only_visible_names_hide_types() {
    let tool = (
        "p/Tool.java",
        "package p;\npublic class Tool { public static void ping() {} }",
    );
    for imports in [
        "package p;",
        "package q;\nimport p.Tool;",
        "package q;\nimport p.*;",
    ] {
        let code=format!("{imports}\nclass Sibling {{ class Tool {{}} }}\nclass Use {{ Runnable pick() {{ return Tool::@ping; }} }}");
        values("Java", &[tool, ("Use.java", &code)], tool.0, "Tool.ping");
    }
    values("Java",&[("p/Outer.java","package p;\npublic class Outer { public static class Part { public static void ping() {} } }"),("Use.java","import p.*;\nclass Use { Runnable pick() { return Outer.Part::@ping; } }")],"p/Outer.java","Outer.Part.ping");
    let hidden = |files: &[(&str, &str)]| {
        assert!(value_edges("Java", &sources(files)).is_empty(), "{files:?}")
    };
    hidden(&[
        tool,
        (
            "p/Use.java",
            "package p;\nclass Use extends Unknown { Runnable pick() { return Tool::ping; } }",
        ),
    ]);
    hidden(&[("Outer.java","class Outer { static class Part { static void ping() {} } static Other Part; }\nclass Use { Runnable pick() { return Outer.Part::ping; } }")]);
    for spec in ["*", "Tool"] {
        hidden(&[tool,("s/Holders.java","package s;\npublic class Holders { public static Other Tool; }"),("p/Use.java",&format!("package p;\nimport static s.Holders.{spec};\nclass Use {{ Runnable pick() {{ return Tool::ping; }} }}"))]);
    }
}

#[test]
fn java_inherited_parameter_identity() {
    for (parameter, linked) in [("T", false), ("String", true)] {
        let code=format!("class Child extends Base<String> {{ static class T {{}} void load({parameter} x) {{}} void use() {{ take(this::load); }} }}");
        let files = [
            ("Base.java", "class Base<T> { void load(T x) {} }"),
            ("Child.java", code.as_str()),
        ];
        assert_eq!(
            value_edges("Java", &sources(&files)).len(),
            usize::from(linked),
            "{code}"
        );
    }
    for (package, linked) in [("sql", false), ("util", true)] {
        let code=format!("import java.{package}.Date;\nclass Child extends Base {{ void load(Date x) {{}} void use() {{ take(this::load); }} }}");
        let files = [
            (
                "Base.java",
                "import java.util.Date;\nclass Base { void load(Date x) {} }",
            ),
            ("Child.java", code.as_str()),
        ];
        assert_eq!(
            value_edges("Java", &sources(&files)).len(),
            usize::from(linked),
            "{code}"
        );
    }
    let wildcard = [
        ("Base.java", "import java.util.*;\nclass Base { void load(Date x) {} }"),
        ("Child.java", "import java.sql.*;\nclass Child extends Base { void load(Date x) {} void use() { take(this::load); } }"),
    ];
    assert!(value_edges("Java", &sources(&wildcard)).is_empty());
    for (method, args, linked) in [
        ("equals", "Child x", false),
        ("equals", "Object x", true),
        ("toString", "int x", false),
        ("toString", "", true),
        ("wait", "String x", false),
    ] {
        let result = if method == "equals" {
            "boolean"
        } else {
            "String"
        };
        let code=format!("abstract class Child {{ public abstract {result} {method}({args}); void use() {{ take(this::{method}); }} }}");
        assert_eq!(
            value_edges("Java", &sources(&[("Child.java", &code)])).len(),
            usize::from(linked),
            "{code}"
        );
    }
}

#[test]
fn java_method_reference_uses_nearest_member_type() {
    let code = r#"class Tool { static void work() {} }
class Use {
    static class Tool { static void work() {} }
    Runnable outer() { return Tool::work; }
    class Child {
        Runnable inheritedScope() { return Tool::work; }
    }
    class Inner {
        class Tool { static void work() {} }
        Runnable inner() { return Tool::work; }
    }
}
class Peer { Runnable top() { return Tool::work; } }"#;
    let mut targets: Vec<_> = value_edges("Java", &sources(&[("Use.java", code)]))
        .into_iter()
        .map(|(from, to, _)| (from, to))
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [
            ("Peer.top".to_owned(), "Tool.work".to_owned()),
            (
                "Use.Child.inheritedScope".to_owned(),
                "Use.Tool.work".to_owned()
            ),
            (
                "Use.Inner.inner".to_owned(),
                "Use.Inner.Tool.work".to_owned()
            ),
            ("Use.outer".to_owned(), "Use.Tool.work".to_owned()),
        ]
    );
}

#[test]
fn java_loop_bindings_follow_evaluation_order() {
    values(
        "Java",
        &[(
            "Scope.java",
            r#"class Tool { static void work() {} }
class Other { void work() {} }
class Scope {
    void enhanced(Object x) {
        for (final Other Tool : values(Tool::@work)) {
            take(Tool::work);
            for (Other item : values(Tool::work)) take(Tool::work);
        }
        for (var Tool : values(Tool::@work)) take(Tool::work);
        if (x instanceof Other Tool) {
            for (Other item : values(Tool::work)) take(Tool::work);
        }
        for (Other item : x instanceof Other Tool ? values(Tool::work) : values(Tool::@work))
            take(Tool::@work);
        take(Tool::@work);
    }
    void basic(Other initial) {
        for (Other Tool = initial; test(Tool::work); take(Tool::work)) take(Tool::work);
        take(Tool::@work);
    }
    void positive(Object x) {
        for (; x instanceof Other Tool; take(Tool::work)) take(Tool::work);
        take(Tool::@work);
    }
    void negative(Object x) {
        for (; !(x instanceof Other Tool); take(Tool::@work)) take(Tool::@work);
        take(Tool::work);
    }
    void exits(Object x) {
        while (!(x instanceof Other Tool)) { break; }
        take(Tool::@work);
        do { take(Tool::@work); } while (!(x instanceof Other Tool));
        take(Tool::work);
    }
}"#,
        )],
        "Scope.java",
        "Tool.work",
    );
}

#[test]
fn java_resource_names_end_at_the_try_body() {
    values(
        "Java",
        &[(
            "Use.java",
            r#"class Tool { static void work() {} }
class Use {
    void resources() {
        try (R first = open(Tool::@work);
             R Tool = open();
             var last = open(Tool::work)) {
            take(Tool::work);
            try (R nested = open(Tool::work)) {}
            catch (E ex) { take(Tool::work); }
            finally { take(Tool::work); }
        } catch (E Tool) { take(Tool::work); }
          catch (F ex) { take(Tool::@work); }
          finally { take(Tool::@work); }
        take(Tool::@work);
    }
    void declaration() {
        try (R Tool = open(Tool::work)) { take(Tool::work); }
    }
    void existing(R Tool) {
        try (Tool) {} finally { take(Tool::work); }
    }
    void separate(Object x) {
        try (R Tool = open()) {}
        catch (E ex) {
            if (x instanceof Other Tool) take(Tool::work);
            else take(Tool::@work);
        } finally { take(Tool::@work); }
    }
}"#,
        )],
        "Use.java",
        "Tool.work",
    );
}

#[test]
fn java_pattern_continuations_respect_the_break_target() {
    let check = |statement: &str, receiver: &str| {
        let src=format!("class Tool {{ static void work() {{}} }}\nclass Use {{ void pick(Object x) {{ {statement} take(Tool::{receiver}work); }} }}");
        values("Java", &[("Use.java", &src)], "Use.java", "Tool.work");
    };
    for statement in [
        "a: b: while (!(x instanceof Item Tool)) { x = next(); }",
        "a: for (; !(x instanceof Item Tool); x = next()) { while (active()) break; }",
        "a: do { x = next(); } while (!(x instanceof Item Tool));",
        "a: while (!(x instanceof Item Tool)) { switch (n) { default: break; } }",
        "a: while (!(x instanceof Item Tool)) { inner: { break inner; } continue a; }",
        "a: if (!(x instanceof Item Tool)) return;",
        "a: if (x instanceof Item Tool) take(Tool::work); else throw error();",
        "if (!(x instanceof Item Tool)) try (R r = open()) { return; } catch (E e) { throw e; }",
        "if (!(x instanceof Item Tool)) try {} finally { return; }",
        "if (!(x instanceof Item Tool)) synchronized (this) { return; }",
        "if (!(x instanceof Item Tool)) for (;;) {}",
    ] {
        check(statement, "");
    }
    for statement in [
        "a: b: while (!(x instanceof Item Tool)) { for (;;) break a; }",
        "a: b: while (!(x instanceof Item Tool)) { switch (n) { default: break b; } }",
        "a: for (; !(x instanceof Item Tool); ) { if (done()) break; }",
        "a: do { break a; } while (!(x instanceof Item Tool));",
        "a: if (!(x instanceof Item Tool)) break a;",
        "a: { while (!(x instanceof Item Tool)) {} }",
        "if (flag) while (!(x instanceof Item Tool)) {}",
        "if (flag) if (!(x instanceof Item Tool)) return;",
        "if (!(x instanceof Item Tool)) try { return; } catch (E ex) {}",
        "while (x instanceof Item Tool) { take(Tool::work); }",
    ] {
        check(statement, "@");
    }
}

#[test]
fn java_method_type_parameters_shadow_class_parameters() {
    let parent = "class Base<T> { public <T> void work(T x) {} }";
    for (declaration, linked) in [
        ("public void work(String x)", false),
        ("@Override public <T> void work(T x)", true),
        ("@Override public <U> void work(U x)", true),
    ] {
        let child = format!("class Child extends Base<String> {{ {declaration} {{}} void use() {{ take(this::work); }} }}");
        let edges = value_edges(
            "Java",
            &sources(&[("Base.java", parent), ("Child.java", &child)]),
        );
        assert_eq!(edges.len(), usize::from(linked), "{declaration}: {edges:?}");
    }
}
