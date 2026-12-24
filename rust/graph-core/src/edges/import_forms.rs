// Import forms that name a file or a type: each gives an IMPORTS edge to
// the file and calls resolved through it, never through a name match.
use super::*;

fn language(path: &str) -> &'static str {
    match extension(path) {
        "cs" => "C#",
        "php" => "PHP",
        "rs" => "Rust",
        "dart" => "Dart",
        "js" => "JavaScript",
        "toml" => "TOML",
        "yaml" => "YAML",
        _ => "",
    }
}

fn snapshot(files: &[(&str, &str)], full: bool) -> Vec<Relation> {
    let mut inv = Inventory {
        full,
        key: "local/unit".into(),
        files: files
            .iter()
            .map(|(path, text)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: language(path).into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut rows = Vec::new();
    resolve(&inv, &mut |r| rows.push(r));
    rows
}

// The one resolved edge of this kind between the two ids, if any.
fn edge<'r>(rows: &'r [Relation], kind: &str, from: &str, to: &str) -> Option<&'r Relation> {
    rows.iter()
        .find(|r| r.kind == kind && r.from_id.ends_with(from) && r.to_id.ends_with(to))
}

fn resolved(rows: &[Relation], kind: &str, from: &str, to: &str) {
    let r =
        edge(rows, kind, from, to).unwrap_or_else(|| panic!("{kind} {from} -> {to}: {rows:#?}"));
    assert_eq!(r.resolution, "import_resolved", "{r:?}");
}

fn absent(rows: &[Relation], kind: &str, from: &str, to: &str) {
    assert!(
        edge(rows, kind, from, to).is_none(),
        "unexpected {kind} {from} -> {to}: {rows:#?}"
    );
}

fn imports(rows: &[Relation], from: &str) -> Vec<String> {
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "IMPORTS" && r.from_id == format!("file:{from}"))
        .map(|r| r.to_id.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

const CSHARP_UTIL: &str = "namespace Acme.Util {
  public static class MathX { public static int Twice(int x) { return x * 2; } }
  public class Widget { public void Spin() {} }
}";

#[test]
fn csharp_using_static_and_alias_bind_their_types() {
    let user = "using System;
using static Acme.Util.MathX;
using W = Acme.Util.Widget;
namespace Acme.App {
  public class User {
    public int Go() { return Twice(2); }
    public void Mk() { var w = new W(); w.Spin(); }
  }
}";
    for full in [false, true] {
        let rows = snapshot(&[("A.cs", user), ("B.cs", CSHARP_UTIL)], full);
        assert_eq!(
            imports(&rows, "A.cs"),
            ["external:import:System", "file:B.cs"],
            "full={full}"
        );
        if !full {
            continue;
        }
        resolved(&rows, "CALLS", "method:User.Go", "B.cs:method:MathX.Twice");
        resolved(&rows, "CONSTRUCTS", "method:User.Mk", "B.cs:class:Widget");
        assert!(edge(&rows, "CALLS", "method:User.Mk", "B.cs:method:Widget.Spin").is_some());
    }
}

#[test]
fn csharp_static_and_alias_stay_with_the_named_type() {
    // A namesake in another type or namespace is not the imported one, and
    // an alias to a type outside the inventory binds nothing.
    let user = "using static Acme.Util.MathX;
using W = Vendor.Lib.Widget;
namespace Acme.App {
  public class User {
    public int Go() { return Twice(2); }
    public void Mk() { var w = new W(); }
  }
}";
    let other = "namespace Acme.Other {
  public static class Calc { public static int Twice(int x) { return x; } }
  public class Widget {}
}";
    let rows = snapshot(
        &[("A.cs", user), ("B.cs", CSHARP_UTIL), ("C.cs", other)],
        true,
    );
    resolved(&rows, "CALLS", "method:User.Go", "B.cs:method:MathX.Twice");
    absent(&rows, "CALLS", "method:User.Go", "C.cs:method:Calc.Twice");
    absent(&rows, "CONSTRUCTS", "method:User.Mk", "class:Widget");
    assert!(imports(&rows, "A.cs").contains(&"external:import:Vendor.Lib.Widget".to_owned()));
}

#[test]
fn php_includes_link_files_and_their_functions() {
    let index = "<?php
require_once __DIR__ . '/lib/db.php';
include 'lib/helpers.php';
require(dirname(__FILE__) . \"/lib/more.php\");
// require 'lib/commented.php';
$x->include('lib/method.php');
require $dynamic . '/lib/other.php';
$db = db_connect();
function page() { more(); return render_title('x'); }";
    let files = [
        ("index.php", index),
        ("lib/db.php", "<?php\nfunction db_connect() { return 1; }"),
        (
            "lib/helpers.php",
            "<?php\nfunction render_title($t) { return $t; }",
        ),
        ("lib/more.php", "<?php\nfunction more() { return 1; }"),
        ("lib/commented.php", "<?php\nfunction commented() {}"),
        ("lib/method.php", "<?php\nfunction method() {}"),
        ("lib/other.php", "<?php\nfunction other() {}"),
        (
            "vendor/helpers.php",
            "<?php\nfunction render_title($t) { return $t; }",
        ),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        [
            "file:lib/db.php",
            "file:lib/helpers.php",
            "file:lib/more.php"
        ]
    );
    resolved(
        &rows,
        "CALLS",
        "file:index.php",
        "lib/db.php:function:db_connect",
    );
    resolved(
        &rows,
        "CALLS",
        "function:page",
        "lib/helpers.php:function:render_title",
    );
    resolved(
        &rows,
        "CALLS",
        "function:page",
        "lib/more.php:function:more",
    );
    absent(
        &rows,
        "CALLS",
        "function:page",
        "vendor/helpers.php:function:render_title",
    );
}

#[test]
fn php_include_paths_resolve_near_the_including_file_first() {
    let files = [
        (
            "app/page.php",
            "<?php\ninclude 'parts/nav.php';\ninclude './missing.php';\nfunction page() { nav(); }",
        ),
        ("app/parts/nav.php", "<?php\nfunction nav() {}"),
        ("parts/nav.php", "<?php\nfunction nav() {}"),
        ("missing.php", "<?php\nfunction gone() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "app/page.php"),
        ["external:import:./missing.php", "file:app/parts/nav.php"]
    );
    resolved(
        &rows,
        "CALLS",
        "function:page",
        "app/parts/nav.php:function:nav",
    );
}

const CARGO: &str = "[package]\nname = \"app\"\nversion = \"0.1.0\"\n";

#[test]
fn rust_child_module_paths_resolve_to_their_files() {
    let main = "mod jobs;
mod wrap;
use wrap::Wrapper;
fn main() {
    crate::jobs::enqueue(1);
    jobs::enqueue(2);
    let w = Wrapper::new();
    w.save();
}";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/main.rs", main),
        ("src/jobs.rs", "pub fn enqueue(_n: u32) {}"),
        (
            "src/wrap.rs",
            "pub struct Wrapper;\nimpl Wrapper {\n    pub fn new() -> Self { Wrapper }\n    pub fn save(&self) {}\n}",
        ),
        ("src/other.rs", "pub fn enqueue(_n: u32) {}\npub struct Wrapper;\nimpl Wrapper { pub fn new() -> Self { Wrapper } }"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "src/main.rs"), ["file:src/wrap.rs"]);
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/jobs.rs:function:enqueue",
    );
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/wrap.rs:method:Wrapper.new",
    );
    absent(
        &rows,
        "CALLS",
        "function:main",
        "src/other.rs:function:enqueue",
    );
    absent(
        &rows,
        "CALLS",
        "function:main",
        "src/other.rs:method:Wrapper.new",
    );
}

#[test]
fn rust_use_needs_the_child_module_declaration() {
    // Without `mod wrap;` the file is not part of this module tree.
    let files = [
        ("Cargo.toml", CARGO),
        ("src/main.rs", "use wrap::Wrapper;\nfn main() {}"),
        ("src/wrap.rs", "pub struct Wrapper;"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "src/main.rs"),
        ["external:import:wrap::Wrapper"]
    );
}

#[test]
fn rust_renamed_dependencies_resolve_to_the_real_crate() {
    let manifest = "[package]\nname = \"app\"\n\n[dependencies]\nnick = { package = \"real-dep\", path = \"crates/real_dep\" }\nserde_json = \"1\"\n\n[dev-dependencies.other]\npackage = \"third\"\npath = \"crates/third\"\n";
    let main = "use nick::assist;\nuse other::help;\nuse gone::thing;\nfn main() { assist(); nick::assist(); help(); }";
    let files = [
        ("Cargo.toml", manifest),
        ("src/main.rs", main),
        (
            "crates/real_dep/Cargo.toml",
            "[package]\nname = \"real-dep\"\n",
        ),
        ("crates/real_dep/src/lib.rs", "pub fn assist() -> u32 { 1 }"),
        ("crates/third/Cargo.toml", "[package]\nname = \"third\"\n"),
        ("crates/third/src/lib.rs", "pub fn help() {}"),
        ("src/nick.rs", "pub fn assist() -> u32 { 2 }"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "src/main.rs"),
        [
            "external:import:gone::thing",
            "file:crates/real_dep/src/lib.rs",
            "file:crates/third/src/lib.rs"
        ]
    );
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "crates/real_dep/src/lib.rs:function:assist",
    );
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "crates/third/src/lib.rs:function:help",
    );
    absent(
        &rows,
        "CALLS",
        "function:main",
        "src/nick.rs:function:assist",
    );
}

#[test]
fn dart_exports_and_parts_link_files_and_calls() {
    let files = [
        ("pubspec.yaml", "name: app\n"),
        ("lib/util.dart", "int twice(int x) => x * 2;\nint hidden() => 0;"),
        ("lib/reexp.dart", "export 'util.dart' hide hidden;\nexport 'missing.dart';"),
        (
            "lib/main.dart",
            "import 'reexp.dart';\npart 'main_part.dart';\nint run() => twice(2) + partHelper() + hidden();",
        ),
        (
            "lib/main_part.dart",
            "part of 'main.dart';\nint partHelper() => twice(1);",
        ),
        ("lib/other/util.dart", "int hidden() => 1;\nint partHelper() => 1;"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "lib/reexp.dart")[1], "file:lib/util.dart");
    assert_eq!(
        imports(&rows, "lib/main.dart"),
        ["file:lib/main_part.dart", "file:lib/reexp.dart"]
    );
    assert_eq!(imports(&rows, "lib/main_part.dart"), ["file:lib/main.dart"]);
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "lib/util.dart:function:twice",
    );
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "lib/main_part.dart:function:partHelper",
    );
    // A part sees its library's imports.
    resolved(
        &rows,
        "CALLS",
        "function:partHelper",
        "lib/util.dart:function:twice",
    );
    // The export hides it: only the same-directory heuristic may link it.
    assert!(edge(
        &rows,
        "CALLS",
        "function:run",
        "lib/util.dart:function:hidden"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    absent(
        &rows,
        "CALLS",
        "function:run",
        "lib/other/util.dart:function:partHelper",
    );
}

#[test]
fn destructured_require_binds_calls_to_the_required_module() {
    let main = "const { makeThing, other: renamed } = require('./lib');
function run() { return makeThing() + renamed(); }
function shadow(makeThing) { return makeThing(); }
function nested() { const { makeThing } = require('./alt'); return makeThing(); }
module.exports = { run, shadow, nested };";
    let lib = "function makeThing() { return 1; }\nfunction other() { return 2; }\nmodule.exports = { makeThing, other };";
    let alt = "function makeThing() { return 3; }\nmodule.exports = { makeThing };";
    for full in [false, true] {
        let rows = snapshot(&[("main.js", main), ("lib.js", lib), ("alt.js", alt)], full);
        assert_eq!(
            imports(&rows, "main.js"),
            ["file:alt.js", "file:lib.js"],
            "full={full}"
        );
        resolved(&rows, "CALLS", "function:run", "lib.js:function:makeThing");
        resolved(&rows, "CALLS", "function:run", "lib.js:function:other");
        resolved(
            &rows,
            "CALLS",
            "function:nested",
            "alt.js:function:makeThing",
        );
        absent(
            &rows,
            "CALLS",
            "function:nested",
            "lib.js:function:makeThing",
        );
        absent(&rows, "CALLS", "function:shadow", "function:makeThing");
    }
}

#[test]
fn rust_path_calls_precede_unique_name_matches() {
    // The first edge to a target is the one a consumer keeps, so a path call
    // must not be shadowed by the globally-unique-name fallback.
    let main = "mod jobs;\nuse crate::jobs as j;\nfn main() {\n    crate::jobs::enqueue(1);\n    j::start();\n}";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/main.rs", main),
        (
            "src/jobs.rs",
            "pub fn enqueue(_n: u32) {}\npub fn start() {}",
        ),
    ];
    let rows = snapshot(&files, true);
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/jobs.rs:function:enqueue",
    );
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/jobs.rs:function:start",
    );
}
