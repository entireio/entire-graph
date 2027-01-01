use super::*;

fn edges(full: bool, lang: &str, files: &[(&str, &str)]) -> Vec<(String, String)> {
    edges_with_diagnostics(full, lang, files, &[])
}

fn edges_with_diagnostics(
    full: bool,
    lang: &str,
    files: &[(&str, &str)],
    expected: &[&str],
) -> Vec<(String, String)> {
    let mut inv = Inventory {
        full,
        key: "local/unit".into(),
        files: files
            .iter()
            .map(|(path, text)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: lang.into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    // As `resolve_runtime` does.
    let inv = super::python_fields::Detached::new(&mut inv);
    assert_eq!(
        inv.failures
            .iter()
            .map(|d| d.code.as_str())
            .collect::<Vec<_>>(),
        expected,
        "{lang} {:?}",
        inv.failures
    );
    let relation = if lang == "TypeScript" {
        "IMPORTS"
    } else {
        "CALLS"
    };
    let mut rows = Vec::new();
    resolve(&inv, &mut |r| {
        if r.kind == "DATA_FLOWS" {
            assert!(
                !r.to_id.ends_with("fake") && !r.from_id.ends_with("fake"),
                "{lang} {r:?}"
            );
        }
        if r.kind == relation {
            rows.push((r.from_id, r.to_id))
        }
    });
    rows.sort();
    rows.dedup();
    rows
}

fn only_real_calls_target(lang: &str, files: &[(&str, &str)]) {
    // The fast C profile is declaration-only.
    for full in [false, true] {
        if !full && lang == "C" {
            continue;
        }
        let rows = edges(full, lang, files);
        assert!(
            rows.len() == 1 && rows[0].0.ends_with("real") && rows[0].1.ends_with("target"),
            "{lang} full={full} {rows:?}"
        );
    }
}

#[test]
fn sql_comments_and_strings_inside_routine() {
    only_real_calls_target(
        "SQL",
        &[(
            "q.sql",
            r#"CREATE FUNCTION target() RETURNS INT AS $$ SELECT 1 $$ LANGUAGE SQL;
CREATE FUNCTION fake() RETURNS INT AS $body$
-- SELECT target();
SELECT 'target()'; /* target() */
$body$ LANGUAGE SQL;
SELECT $$target()$$;
CREATE FUNCTION real() RETURNS INT AS $$ SELECT target() $$ LANGUAGE SQL;
"#,
        )],
    );
}

#[test]
fn clojure_quoted_commented_and_discarded_forms() {
    only_real_calls_target(
        "Clojure",
        &[(
            "mod.clj",
            r#"(ns sample)
(defn target [] 1)
(defn fake [] '(target) (quote (target)) (comment (target)) #_(do (target)) nil)
(defn real [] (target))
"#,
        )],
    );
}

#[test]
fn csharp_same_line_declarations() {
    only_real_calls_target(
        "C#",
        &[(
            "App.cs",
            "class App { void target() {} void fake() {} void real() { target(); } }\n",
        )],
    );
}

#[test]
fn php_callable_and_argument_unpacking() {
    let code = r#"<?php
function target() {}
function fake() { return target(...); }
function real() { target(...$args); }
"#;
    only_real_calls_target("PHP", &[("code.php", code)]);
    let methods = r#"<?php
class App {
    static function target() {}
    function fake() { return self::target(...); }
    function real() { self::target(); }
}
"#;
    let rows = edges(true, "PHP", &[("App.php", methods)]);
    assert!(
        rows.len() == 1 && rows[0].0.ends_with("real") && rows[0].1.ends_with("target"),
        "{rows:?}"
    );
}

#[test]
fn kotlin_lambda_only_shadows_member_in_its_scope() {
    let code = r#"class App {
    fun target() {}
    fun fake() { list.forEach { target -> target() } }
    fun real() { list.forEach { target -> target() }; target() }
}
"#;
    only_real_calls_target("Kotlin", &[("App.kt", code)]);
}

#[test]
fn c_prototypes_and_unreachable_statements() {
    let code = r#"int target(void) { return 0; }
int fake(void) { return 0; target(); }
int real(int x) { if (x) return x; return target(); }
"#;
    only_real_calls_target("C", &[("lib.h", "int target(void);\n"), ("lib.c", code)]);
}

#[test]
fn c_function_pointer_array_bounds_are_evaluated() {
    let code = r#"int target(void) { return 2; }
int ignored(void) { return 1; }
void fake(void) {
    void prototype(int values[ignored()]);
    void (*callback)(int values[ignored()]);
    return;
    void (*dead[ignored()])(void);
}
void real(void) {
    void (*callbacks[target()])(void);
}
"#;
    for bounds in ["[target()]", "[1][target()]", "[target()][1]"] {
        let src = code.replace("[target()]", bounds);
        only_real_calls_target("C", &[("callbacks.c", &src)]);
    }
}

#[test]
fn python_nested_owner() {
    only_real_calls_target(
        "Python",
        &[(
            "app.py",
            "def target(): pass\ndef fake():\n    def real():\n        target()\n    return real\n",
        )],
    );
}

#[test]
fn python_parameter_shadows_module() {
    let defaults =
        "import lib as mod\ndef real(mod=mod.target()): pass\ndef fake(mod=None): mod.target()\n";
    only_real_calls_target(
        "Python",
        &[("lib.py", "def target(): pass\n"), ("use.py", defaults)],
    );
    let code = r#"import lib
import lib as mod
def fake(lib, mod):
    lib.target()
    mod.target()
def real():
    lib.target()
    mod.target()
"#;
    only_real_calls_target(
        "Python",
        &[("lib.py", "def target(): pass\n"), ("use.py", code)],
    );
}

#[test]
fn dynamic_imports() {
    for full in [false, true] {
        let rows = edges(
            full,
            "TypeScript",
            &[
                (
                    "app.ts",
                    r#"// import('./fake')
const s = "import('./fake')";
/* import('./fake') */ const real = () => import('./real');
"#,
                ),
                ("fake.ts", "export const fake=1;\n"),
                ("real.ts", "export const real=1;\n"),
            ],
        );
        assert_eq!(rows, [("file:app.ts".into(), "file:real.ts".into())]);
    }
}

#[test]
fn clojure_unquotes_run_inside_syntax_quotes() {
    for expression in ["~(target)", "~@(target)", "`(nested ~~(target))"] {
        let code = format!("(ns sample)\n(defn target [] 1)\n(defn fake [] `(target))\n(defn real [] `(items {expression}))\n");
        only_real_calls_target("Clojure", &[("macro.clj", &code)]);
    }
}

#[test]
fn kotlin_lambda_receiver_still_has_callback_type() {
    let code = r#"class Client {
    fun send() {}
}
fun withClient(cb: (Client) -> Unit) {}
fun run() { withClient { client -> client.send() } }
"#;
    let rows = edges(true, "Kotlin", &[("Client.kt", code)]);
    assert!(
        rows.iter()
            .any(|(from, to)| from.ends_with(":run") && to.ends_with(":Client.send")),
        "{rows:?}"
    );
}

#[test]
fn python_nested_definition_headers_belong_to_enclosing_function() {
    for body in [
        "    def inner(arg=target()): pass",
        "    @target()\n    def inner():\n        pass",
        "    def inner(\n        arg=target(),\n    ):\n        pass",
    ] {
        let code = format!("def target(): pass\ndef real():\n{body}\n    return inner\n");
        only_real_calls_target("Python", &[("nested.py", &code)]);
    }
}

#[test]
fn python_method_default_uses_class_binding_without_a_second_owner() {
    let code = "class Service:\n    from lib import compute as helper\n    def run(self, x=helper()): pass\n";
    for full in [false, true] {
        let rows = edges(
            full,
            "Python",
            &[("app.py", code), ("lib.py", "def compute(): pass\n")],
        );
        assert!(
            rows.len() == 1
                && rows[0].0.ends_with(":Service.run")
                && rows[0].1.ends_with(":compute"),
            "{rows:?}"
        );
    }
}

#[test]
fn python_local_class_method_header_is_not_a_global_call() {
    // Both names are imported, so a header read as a call would resolve.
    let code = "from main import build, run\ndef outer():\n    class Local:\n        def run(self, value=build()): pass\n    return Local\n";
    let rows = edges(
        true,
        "Python",
        &[
            ("nested.py", code),
            ("main.py", "def run(): pass\ndef build(): pass\n"),
        ],
    );
    assert!(
        rows.iter()
            .any(|(from, to)| from.ends_with(":outer") && to.ends_with(":build")),
        "{rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|(from, to)| from.ends_with(":outer") && to.ends_with(":run")),
        "{rows:?}"
    );
}

#[test]
fn python_closure_inherits_typed_receiver_unless_shadowed() {
    let code = r#"class Client:
    def send(self): pass
def outer():
    client = Client()
    def inner():
        client.send()
    def shadow(client):
        client.send()
    return inner
def factory(Client):
    client = Client()
    def captured():
        client.send()
    return captured
"#;
    let rows = edges(true, "Python", &[("client.py", code)]);
    assert!(
        rows.len() == 1 && rows[0].0.ends_with(":inner") && rows[0].1.ends_with(":Client.send"),
        "{rows:?}"
    );
}

#[test]
fn sql_do_language_body_calls_are_executable() {
    let code="CREATE FUNCTION target() RETURNS INT AS $$ SELECT 1 $$ LANGUAGE SQL;\nDO LANGUAGE plpgsql $$ BEGIN PERFORM target(); END $$;\n";
    for full in [false, true] {
        let rows = edges(full, "SQL", &[("do.sql", code)]);
        assert!(
            rows.len() == 1 && rows[0].1.ends_with(":target"),
            "{rows:?}"
        );
    }
}

#[test]
fn reachable_calls_in_nested_scopes() {
    only_real_calls_target("C", &[("loop.c", "int target(void) { return 0; }\nvoid real(void) { goto live; return; while (target()) { live: ; } }\nvoid fake(void) { return; while(target()) {} }\n")]);
    only_real_calls_target("C", &[("step.c", "int target(void) { return 0; }\nvoid real(void) { goto live; return; for (; 0; target()) { live: ; } }\nvoid fake(void) { goto live; return; for(target(); 0;) { live: ; } }\n")]);
    only_real_calls_target(
        "Python",
        &[(
            "local_decorator.py",
            "def target(): pass\ndef real():\n    @target()\n    class Local:\n        pass\n",
        )],
    );
    only_real_calls_target("Python", &[("local_nested.py", "def target(): pass\ndef real():\n    class Local:\n        class Nested:\n            field = target()\n")]);
    only_real_calls_target("Python", &[("default.py", "def target(): pass\ndef real():\n    class Local:\n        def inner(self, x=target()): pass\n")]);
    only_real_calls_target("C", &[("live.c", "int target(void) { return 1; }\nint real(void) { goto live; return 0; { live: return target(); } }\n")]);
    only_real_calls_target("Kotlin", &[("App.kt", "class App {\n fun target() {}\n fun real() { val a: (() -> Unit) -> Unit = { target -> target() }; val b: (Int) -> Unit = { n -> target() }; b(1) }\n}\n")]);
    only_real_calls_target("Python", &[("local.py", "def target(): pass\ndef real():\n    class Local:\n        value = target()\ndef fake():\n    class Other:\n        def inner(self): pass\n")]);
}
#[test]
fn escaped_postgres_do_calls() {
    let sql="CREATE FUNCTION target() RETURNS INT AS $$ SELECT 1 $$ LANGUAGE SQL;\nDO E'BEGIN PERFORM target(); END';\n";
    for full in [false, true] {
        let rows = edges(full, "SQL", &[("do.sql", sql)]);
        assert!(
            rows.len() == 1 && rows[0].1.ends_with(":target"),
            "{rows:?}"
        );
    }
}

#[test]
fn python_import_rebinds_parameter_only_after_import() {
    let source = r#"import lib
def real(lib):
    lib.before()
    import lib
    lib.target()
    lib = object()
    lib.after()
def fake(lib):
    lib.target()
    import lib
"#;
    only_real_calls_target(
        "Python",
        &[
            (
                "lib.py",
                "def before(): pass\ndef target(): pass\ndef after(): pass\n",
            ),
            ("use.py", source),
        ],
    );
}

#[test]
fn nested_default_types_are_available_in_the_body() {
    let code = "class Client:\n    def send(self): pass\ndef outer():\n    def inner(client=Client()): client.send()\n    return inner\n";
    let rows = edges(true, "Python", &[("use.py", code)]);
    assert!(
        rows.iter()
            .any(|(from, to)| from.ends_with(":inner") && to.ends_with(":Client.send")),
        "{rows:?}"
    );
}

#[test]
fn python_default_strings_do_not_supply_types() {
    let code = r#"class Client:
    def strip(self): pass
def run(client="(client=Client())"): return client.strip()
def other(client=wrap(client=Client())): return client.strip()
"#;
    let rows = edges(true, "Python", &[("fake.py", code)]);
    assert!(
        !rows.iter().any(|(_, to)| to.ends_with(":Client.strip")),
        "{rows:?}"
    );
}

#[test]
fn python_walrus_and_multiline_keywords_have_distinct_scopes() {
    let code = r#"class Client:
    def send(self): pass
def run():
    if (client := Client()): client.send()
def other():
    consume(
        client=Client()
    )
    client.send()
def normal():
    client = Client()
    client.send()
"#;
    let rows = edges(true, "Python", &[("client.py", code)]);
    for name in [":run", ":normal"] {
        assert!(
            rows.iter()
                .any(|(from, to)| from.ends_with(name) && to.ends_with(":Client.send")),
            "{rows:?}"
        );
    }
    assert!(
        !rows
            .iter()
            .any(|(from, to)| from.ends_with(":other") && to.ends_with(":Client.send")),
        "{rows:?}"
    );
}

#[test]
fn python_complete_assignments_survive_partial_and_repeated_bindings() {
    for suffix in ["", "broken = (\n"] {
        let code = format!(
            r#"class Client:
    def send(self): pass
    def close(self): pass
class Old:
    def before(self): pass
def typed(client: Old):
    client.before()
    client = Client()
    client.send()
def changed(client):
    client = Client()
    client.send()
def class_body():
    class Local:
        client = Client()
        client.send()
def isolated(client):
    class Local:
        client = Client()
        client.send()
    client.close()
def assigned_global():
    global client
    client = Client()
    client.send()
def outer():
    client = None
    def assigned_nonlocal():
        nonlocal client
        client = Client()
        client.send()
def repeated(flag):
    if flag: client = Client(1)
    else: client = Client(2)
    client.send()
def overwritten():
    client = Client()
    client = None
    client.send()
{suffix}"#
        );
        let rows = edges_with_diagnostics(
            true,
            "Python",
            &[("client.py", &code)],
            if suffix.is_empty() {
                &[]
            } else {
                &["E_PARSE_ERROR"]
            },
        );
        assert!(
            rows.iter()
                .any(|(from, to)| from.ends_with(":typed") && to.ends_with(":Old.before")),
            "{rows:?}"
        );
        for name in [
            ":changed",
            ":typed",
            ":repeated",
            ":class_body",
            ":isolated",
            ":assigned_global",
            "assigned_nonlocal",
        ] {
            assert!(
                rows.iter()
                    .any(|(from, to)| from.ends_with(name) && to.ends_with(":Client.send")),
                "{suffix}: {rows:?}"
            );
        }
        assert!(
            !rows
                .iter()
                .any(|(from, to)| from.ends_with(":isolated") && to.ends_with(":Client.close")),
            "{rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|(from, to)| from.ends_with(":overwritten") && to.ends_with(":Client.send")),
            "{rows:?}"
        );
    }
}
