//! Confirm the native provider rows remain unchanged as references are collected.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

#[path = "scip_positions/specialists.rs"]
mod specialists;

fn wire(files: &[(&str, &str, &str)], enabled: bool, workers: usize) -> Vec<u8> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_standalone-graph"))
        .arg("--provider-v2")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut request = json!({"version":2,"key":"test","profile":"full","workers":workers});
    if enabled {
        request["scip_sites"] = json!(true);
    }
    writeln!(input, "{request}").unwrap();
    for &(path, language, text) in files {
        let row = json!({"id":format!("file:{path}"),"path":path,"size":text.len(),"language":language,"skip":false});
        writeln!(input, "{row}").unwrap();
        input.write_all(text.as_bytes()).unwrap();
    }
    writeln!(input, "null").unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    out.stdout
}

fn provider(files: &[(&str, &str, &str)], enabled: bool) -> Vec<Value> {
    serde_json::Deserializer::from_slice(&wire(files, enabled, 1))
        .into_iter()
        .map(Result::unwrap)
        .collect()
}

fn measured(files: &[(&str, &str, &str)]) -> Vec<Value> {
    let native = provider(files, false);
    let rows = provider(files, true);
    assert_eq!(rows[0], json!([2, files.len(), 0, 1]));
    assert_eq!(rows.last().unwrap()["failures"], json!([]));
    let (mut positions, other): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .skip(1)
        .partition(|r| r["record_type"] == "scip_site");
    assert_eq!(other, native[1..]);
    for frame in &mut positions {
        let symbol = other.iter().find(|s| s["symbol"]["id"] == frame["to_id"]);
        if let Some(row) = symbol {
            frame["target"] = row["symbol"]["qualified_name"].clone();
        }
    }
    positions
}

fn check(rows: &[Value], target: &str, expected: &[[usize; 4]]) {
    let result = rows
        .iter()
        .filter(|r| r["target"] == target || r["to_id"] == target)
        .flat_map(|r| r["sites"].as_array().unwrap().iter())
        .collect::<Vec<_>>();
    assert_eq!(json!(result), json!(expected), "{target} {rows:?}");
}

#[test]
fn go_receivers_check_each_binding_before_merging() {
    let source = concat!(
        "package example\n",
        "type Left struct{}\nfunc (Left) Run() {}\n",
        "type Right struct{}\nfunc (Right) Run() {}\n",
        "func call(x Left) {\n x.Run(); x.Run(); /* x.Run() */\n",
        " { x := Right{}; x.Run() }\n",
        " x.Run()\n}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(
        &sites,
        "Left.Run",
        &[[6, 3, 6, 6], [6, 12, 6, 15], [8, 3, 8, 6]],
    );
    check(&sites, "Right.Run", &[[7, 19, 7, 22]]);
}

#[test]
fn go_interface_dispatch_tracks_both_projected_edges() {
    let source = concat!(
        "package example\n",
        "type Runner interface { Run() }\n",
        "type Task struct{}\nfunc (Task) Run() {}\n",
        "func call(x Runner, y Task) {\n x.Run(); x.Run(); y.Run()\n}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(&sites, "Runner.Run", &[[5, 3, 5, 6], [5, 12, 5, 15]]);
    check(
        &sites,
        "Task.Run",
        &[[5, 3, 5, 6], [5, 12, 5, 15], [5, 21, 5, 24]],
    );
}

#[test]
fn go_qualified_external_calls_skip_shadowed_alias_and_strings() {
    let source = concat!(
        "package example\nimport log \"fmt\"\n",
        "func report() {\n log.Print(1); log.Print(2)\n",
        " { log := makeLocal(); log.Print(3) }\n",
        " log.Print(\"log.Print()\")\n}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(
        &sites,
        "external:symbol:fmt.Print",
        &[[3, 5, 3, 10], [3, 19, 3, 24], [5, 5, 5, 10]],
    );
}

#[test]
fn go_unicode_async_and_qualified_calls_keep_byte_positions() {
    let source = concat!(
        "package example\nimport 例 \"remote\"\n",
        "func 合计() {}\nfunc run() {\n",
        " go 合计()\n",
        " 例.Écrire()\n",
        " { 例 := makeLocal(); 例.Écrire() }\n",
        "}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(&for_kind(&sites, "CALLS"), "合计", &[[4, 4, 4, 10]]);
    check(&for_kind(&sites, "ASYNC_CALLS"), "合计", &[[4, 4, 4, 10]]);
    check(&sites, "external:symbol:remote.Écrire", &[[5, 5, 5, 12]]);
}

#[test]
fn kotlin_identifier_mask_keeps_the_original_utf8_columns() {
    let source = concat!(
        "fun 合计(): Int = 1\n",
        "fun run() {\n",
        " 合计(); 合计()\n",
        " listOf({ 1 }).map { 合计 -> 合计() }\n",
        "}\n",
    );
    let sites = measured(&[("Main.kt", "Kotlin", source)]);
    check(
        &for_kind(&sites, "CALLS"),
        "合计",
        &[[2, 1, 2, 7], [2, 11, 2, 17]],
    );
}

#[test]
fn jsx_merges_repeated_opening_tags_and_script_calls() {
    let src = "function Icon() { return null; }\nfunction View() {\n Icon();\n return <div><Icon/><Icon/></div>;\n}\n";
    let sites = measured(&[("app.jsx", "JavaScript", src)]);
    check(
        &sites,
        "Icon",
        &[[2, 1, 2, 5], [3, 14, 3, 18], [3, 21, 3, 25]],
    );
}

#[test]
fn template_identifiers_use_the_original_markup_offsets() {
    for (path, language, src) in [
        (
            "app.svelte",
            "Svelte",
            "<script>\nfunction Icon() {}\n</script>\n<Icon/><Icon/>\n",
        ),
        (
            "app.astro",
            "Astro",
            "---\nfunction Icon() {}\n---\n<Icon/><Icon/>\n",
        ),
        (
            "app.vue",
            "Vue",
            "<script setup>\nfunction Icon() {}\n</script>\n<template><Icon/><Icon/></template>\n",
        ),
    ] {
        let sites = measured(&[(path, language, src)]);
        let col = if language == "Vue" { 11 } else { 1 };
        check(
            &sites,
            "Icon",
            &[[3, col, 3, col + 4], [3, col + 7, 3, col + 11]],
        );
    }
}

fn for_kind(sites: &[Value], kind: &str) -> Vec<Value> {
    sites
        .iter()
        .filter(|r| r["type"] == kind)
        .cloned()
        .collect()
}

#[test]
fn go_field_writes_reads_and_address_tokens_keep_their_roles() {
    let source = concat!(
        "package sample\n",
        "type State struct { Count int }\n",
        "type Other struct { Count int }\n",
        "func (s *State) update() {\n",
        " s.Count = 1; s.Count++\n",
        " _ = s.Count + s.Count\n",
        " _ = &s.Count\n",
        " { s := Other{}; _ = s.Count }\n",
        " _ = \"s.Count\" // s.Count\n}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(
        &for_kind(&sites, "WRITES_FIELD"),
        "State.Count",
        &[[4, 3, 4, 8], [4, 16, 4, 21]],
    );
    check(
        &for_kind(&sites, "READS_FIELD"),
        "State.Count",
        &[[5, 7, 5, 12], [5, 17, 5, 22]],
    );
    check(
        &for_kind(&sites, "ACCESSES"),
        "State.Count",
        &[[6, 8, 6, 13]],
    );
}

#[test]
fn signature_sites_stay_next_to_their_relation_across_worker_counts() {
    // More signatures than fit in one worker queue. Include a file with
    // no type relations and one that reuses the same spelling elsewhere.
    let mut many = String::from("package p\ntype Item struct{}\n");
    for n in 0..70 {
        many.push_str(&format!("func wrap{n}(x Item) Item {{ return x }}\n"));
    }
    let files = [
        ("a/a.go", "Go", many.as_str()),
        ("b/b.go", "Go", "package b\nfunc empty() {}\n"),
        (
            "c/c.go",
            "Go",
            "package c\ntype Item struct{}\nfunc use(x Item) Item { return x }\n",
        ),
    ];
    let native = wire(&files, false, 1);
    let measured = wire(&files, true, 1);
    assert!(wire(&files, false, 3) == native, "native order changed");
    assert!(wire(&files, true, 3) == measured, "measured order changed");

    let mut rows = measured.split_inclusive(|&b| b == b'\n').skip(1).peekable();
    let mut relations = Vec::new();
    let mut signatures = 0;
    while let Some(row) = rows.next() {
        let frame: Value = serde_json::from_slice(row).unwrap();
        if frame["record_type"] != "scip_site" {
            relations.extend_from_slice(row);
            continue;
        }
        let next: Value = serde_json::from_slice(rows.peek().unwrap()).unwrap();
        for key in ["type", "from_id", "to_id"] {
            assert_eq!(frame[key], next[key], "{frame}");
        }
        signatures += 1;
    }
    assert_eq!(signatures, 71 * 3);
    let after_header = native.splitn(2, |&b| b == b'\n').nth(1).unwrap();
    assert!(
        after_header == relations,
        "private rows changed native output"
    );
}

#[test]
fn go_embedded_types_and_signature_annotations_exclude_names_and_comments() {
    let source = concat!(
        "package sample\n",
        "type Base struct{}\n",
        "type Wrapper struct { *Base; Named Base }\n",
        "func convert(Base int, a *Base, b []Base) *Base {\n",
        " // Base\n return a\n}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    for kind in ["EXTENDS", "INHERITS"] {
        check(&for_kind(&sites, kind), "Base", &[[2, 23, 2, 27]]);
    }
    check(
        &for_kind(&sites, "PARAM_TYPE"),
        "Base",
        &[[3, 26, 3, 30], [3, 36, 3, 40]],
    );
    check(&for_kind(&sites, "RETURNS_TYPE"), "Base", &[[3, 43, 3, 47]]);
    check(
        &for_kind(&sites, "USES_TYPE"),
        "Base",
        &[[3, 26, 3, 30], [3, 36, 3, 40], [3, 43, 3, 47]],
    );
}

#[test]
fn vue_listener_and_template_calls_use_the_markup_view() {
    let source = concat!(
        "<script setup>\nfunction handle() {}\n</script>\n",
        "<template>\n <button @click=\"handle\"/>\n <button @click=\"handle(); handle()\"/>\n",
        " <!-- <button @click=\"handle\"/> -->\n",
        " <button v-pre @click=\"handle\"/>\n</template>\n",
    );
    let sites = measured(&[("app.vue", "Vue", source)]);
    check(
        &sites,
        "handle",
        &[[4, 17, 4, 23], [5, 17, 5, 23], [5, 27, 5, 33]],
    );
}

#[test]
fn go_redefined_builtin_calls_exclude_interface_specs_and_locals() {
    let source = concat!(
        "package sample\n",
        "func len() {}\n",
        "func run() {\n",
        " len(); len()\n",
        " var _ interface { len() }\n",
        " { len := func() {}; len() }\n",
        " go len()\n",
        "}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    check(
        &for_kind(&sites, "CALLS"),
        "len",
        &[[3, 1, 3, 4], [3, 8, 3, 11], [6, 4, 6, 7]],
    );
    check(&for_kind(&sites, "ASYNC_CALLS"), "len", &[[6, 4, 6, 7]]);
}

#[test]
fn go_initializers_and_method_values_keep_the_member_token_only() {
    let source = concat!(
        "package sample\n",
        "type Base struct{}\n",
        "func work() {}\n",
        "var f = work\n",
        "var b = Base{}\n",
        "func collect(x ...func()){}\n",
        "func (b Base) Execute() {}\n",
        "func run(b Base) {collect(b.Execute, b./* . */Execute)}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    let values = for_kind(&sites, "X-ENTIRE:REFERENCES");
    check(&values, "work", &[[3, 8, 3, 12]]);
    check(&values, "Base.Execute", &[[7, 28, 7, 35], [7, 46, 7, 53]]);
    let package = sites
        .into_iter()
        .filter(|r| r["from_id"] == "file:app.go")
        .collect::<Vec<_>>();
    check(&for_kind(&package, "USES_TYPE"), "Base", &[[4, 8, 4, 12]]);
}

#[test]
fn go_interface_bases_and_method_annotations_belong_to_separate_declarations() {
    let source = concat!(
        "package sample\n",
        "type Base interface { Run() }\n",
        "type Derived interface { Base; Another(b *Base) Base }\n",
        "func convert[Base any](a *Base) *Base {return a}\n",
    );
    let sites = measured(&[("app.go", "Go", source)]);
    for kind in ["EXTENDS", "INHERITS"] {
        check(&for_kind(&sites, kind), "Base", &[[2, 25, 2, 29]]);
    }
    check(&for_kind(&sites, "PARAM_TYPE"), "Base", &[[2, 42, 2, 46]]);
    check(&for_kind(&sites, "RETURNS_TYPE"), "Base", &[[2, 48, 2, 52]]);
}

#[test]
fn explicit_bases_and_signature_types_only_use_annotation_identifiers() {
    for (file, language, source, base_line, base_col, param_col, ret_col) in [
        ("app.ts","TypeScript",concat!(
            "class Base {}\ninterface Shape {}\nclass Child extends Base implements Shape {\n",
            "  run(a: Base): Base { return a }\n}\n",
            "function generic<Base>(Base: Base): Base { return Base }\n"
        ),2,20,9,16),
        ("app.java","Java",concat!(
            "class Base {}\ninterface Shape {}\nclass Child extends Base implements Shape {\n",
            "  Base run(Base Base) { return Base; }\n}\n"
        ),2,20,11,2),
        ("App.cs","C#",concat!(
            "class Base {}\ninterface Shape {}\nclass Child : Base, Shape {\n",
            "  Base Run(Base Base) { return Base; }\n}\n"
        ),2,14,11,2),
        ("app.py","Python",concat!(
            "class Base: pass\nclass Child(Base):\n",
            "  def run(self, a: Base) -> Base: return a\n",
            "  # class Fake(Base): pass\n"
        ),1,12,19,28),
        ("app.php","PHP",concat!(
            "<?php\nclass Base {}\ninterface Shape {}\nclass Child extends Base implements Shape {\n",
            "  function run(Base $a): Base { return $a; }\n}\n"
        ),3,20,15,25),
    ] {
        let sites = measured(&[(file, language, source)]);
        let method = base_line + 1;
        for kind in ["EXTENDS", "INHERITS"] {
            check(&for_kind(&sites, kind), "Base", &[[base_line, base_col, base_line, base_col + 4]]);
        }
        if matches!(language, "TypeScript" | "Java" | "PHP") {
            check(&for_kind(&sites,"IMPLEMENTS"), "Shape", &[[base_line,36,base_line,41]]);
        }
        let parameter = [method, param_col, method, param_col+4];
        let ret = [method, ret_col, method, ret_col+4];
        check(&for_kind(&sites,"PARAM_TYPE"),"Base",&[parameter]);
        check(&for_kind(&sites,"RETURNS_TYPE"),"Base",&[ret]);
        check(&for_kind(&sites,"USES_TYPE"),"Base",&[parameter.min(ret), parameter.max(ret)]);
    }
}

#[test]
fn rust_explicit_implementation_excludes_comments_and_shadowing() {
    let src = concat!(
        "struct Base;\ntrait Shape {}\nimpl Shape for Base {}\n",
        "fn run(x: &Base) -> &Base { x }\n",
        "// impl Shape for Base {}\n",
        "fn generic<Base>(x: Base) -> Base { x }\n",
    );
    let sites = measured(&[("app.rs", "Rust", src)]);
    check(&for_kind(&sites, "IMPLEMENTS"), "Shape", &[[2, 5, 2, 10]]);
    check(&for_kind(&sites, "PARAM_TYPE"), "Base", &[[3, 11, 3, 15]]);
    check(&for_kind(&sites, "RETURNS_TYPE"), "Base", &[[3, 21, 3, 25]]);
}

#[test]
fn javascript_bases_exclude_class_body_strings() {
    let sites = measured(&[(
        "app.js",
        "JavaScript",
        "class Base {}\nclass Child extends Base { text = 'extends Base'; }\n",
    )]);
    for kind in ["EXTENDS", "INHERITS"] {
        check(&for_kind(&sites, kind), "Base", &[[1, 20, 1, 24]]);
    }
}

#[test]
fn svelte_both_script_scopes_share_one_site_budget() {
    let src = format!(
        "<script context=\"module\">\nfunction work() {{}}\n{}\n</script>\n<script>\nwork()\nwork()\n</script>\n",
        "work();".repeat(4095)
    );
    let sites = measured(&[("app.svelte", "Svelte", &src)]);
    let calls = for_kind(&sites, "CALLS");
    assert_eq!(calls.len(), 1);
    let positions = calls[0]["sites"].as_array().unwrap();
    assert_eq!(positions.len(), 4096);
    assert_eq!(positions[0], json!([2, 0, 2, 4]));
    assert_eq!(positions[4095], json!([5, 0, 5, 4]));
    assert_eq!(calls[0]["sites_dropped"], 1);
}

#[test]
fn masked_script_calls_respect_arrow_parameters_in_each_scope() {
    let body = "function work() {}\nfunction run(){ work(); [1,2].map(work => work()); work() }";
    for (file, lang, start, end) in [
        ("App.vue", "Vue", "<script>", "</script>"),
        ("App.svelte", "Svelte", "<script>", "</script>"),
        ("App.astro", "Astro", "---", "---"),
        (
            "App.svelte",
            "Svelte",
            "<script context=\"module\">",
            "</script><script>const value = 1;</script>",
        ),
        (
            "App.svelte",
            "Svelte",
            "<script context=\"module\">const value = 1;</script><script lang=\"ts\">",
            "</script>",
        ),
    ] {
        let source = format!("{start}\n{body}\n{end}\n");
        let sites = for_kind(&measured(&[(file, lang, &source)]), "CALLS");
        let line = body.lines().nth(1).unwrap();
        let first = line.find("work()").unwrap();
        let last = line.rfind("work()").unwrap();
        check(
            &sites,
            "work",
            &[[2, first, 2, first + 4], [2, last, 2, last + 4]],
        );
    }
}

#[test]
fn rust_conditional_bindings_leave_the_initializer_and_else_visible() {
    for (keyword, suffix) in [("if", " else { work() }"), ("while", "")] {
        let line = format!("fn run() {{ work(); {keyword} let Some(work) = get(work()) {{work()}}{suffix}; work() }}");
        let source = format!("fn work() {{}}\n{line}\n");
        let sites = for_kind(&measured(&[("app.rs", "Rust", &source)]), "CALLS");
        let expected: Vec<_> = line
            .match_indices("work()")
            .enumerate()
            .filter(|(i, _)| *i != 2)
            .map(|(_, (pos, _))| [1, pos, 1, pos + 4])
            .collect();
        check(&sites, "work", &expected);
    }
}

#[test]
fn typescript_coalesced_receiver_does_not_borrow_a_shadowed_binding() {
    let src = concat!(
        "class A { work(){} }\nclass B { work(){} }\n",
        "function run(a: A){ a.work(); {const a = new B(); a.work()}; a.work() }\n",
        "function ok(a: A){ a.work(); a.work() }\n",
    );
    let sites = for_kind(&measured(&[("app.ts", "TypeScript", src)]), "CALLS");
    // Each occurrence keeps the binding visible at that call: the parameter
    // `a: A` outside the inner block, and `const a = new B()` inside it.
    check(
        &sites,
        "A.work",
        &[
            [3, 21, 3, 25],
            [3, 31, 3, 35],
            [2, 22, 2, 26],
            [2, 63, 2, 67],
        ],
    );
    check(&sites, "B.work", &[[2, 52, 2, 56]]);
    assert_eq!(
        sites
            .iter()
            .filter(|r| r["target"] == "B.work")
            .map(|r| r["sites_omitted"].as_u64().unwrap())
            .sum::<u64>(),
        0
    );
}

#[test]
fn async_sites_are_validated_before_the_direct_call_budget() {
    // The last await is shadowed by the callback parameter. Neither the
    // direct cap nor the shadowed call may consume the valid async budget.
    let source = format!(
        "function work() {{}}\nasync function run() {{\n{}\nawait work();\n[1].map(async (work) => await work());\n}}\n",
        "work();".repeat(4096)
    );
    let rows = measured(&[("main.ts", "TypeScript", &source)]);
    let calls = for_kind(&rows, "CALLS");
    let direct = calls.iter().find(|r| r["target"] == "work").unwrap();
    assert_eq!(direct["sites"].as_array().unwrap().len(), 4096);
    assert_eq!(direct["sites_dropped"], 1);
    let awaited = for_kind(&rows, "ASYNC_CALLS");
    check(&awaited, "work", &[[3, 6, 3, 10]]);
    assert_eq!(awaited[0]["sites_dropped"], 0);
}

#[test]
fn async_overflow_uses_its_own_earliest_4096_sites() {
    let source = format!(
        "function work() {{}}\nasync function run() {{ work();\n{}\n}}\n",
        "await work();".repeat(4097)
    );
    let rows = measured(&[("main.ts", "TypeScript", &source)]);
    let calls = for_kind(&rows, "CALLS");
    assert_eq!(calls[0]["sites_dropped"], 2);
    let awaited = for_kind(&rows, "ASYNC_CALLS");
    assert_eq!(awaited[0]["sites_dropped"], 1);
    let retained = awaited[0]["sites"].as_array().unwrap();
    assert_eq!(retained.len(), 4096);
    assert_eq!(retained[0], json!([2, 6, 2, 10]));
    let last = 4095 * "await work();".len() + 6;
    assert_eq!(retained[4095], json!([2, last, 2, last + 4]));
}

#[test]
fn dart_awaited_module_tokens_keep_their_independent_budget() {
    let source = format!(
        "import 'api.dart' as api;\nFuture<void> run() async {{\n{}\nawait api.work();\n}}\n",
        "api.work();".repeat(4096)
    );
    let rows = measured(&[
        ("main.dart", "Dart", &source),
        ("api.dart", "Dart", "void work() {}\n"),
    ]);
    let direct = for_kind(&rows, "CALLS");
    assert_eq!(direct[0]["sites_dropped"], 1);
    check(&for_kind(&rows, "ASYNC_CALLS"), "work", &[[3, 10, 3, 14]]);
}
