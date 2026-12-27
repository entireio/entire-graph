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
        "astro" => "Astro",
        "svelte" => "Svelte",
        "lua" => "Lua",
        "sh" => "Bash",
        "ts" => "TypeScript",
        "py" => "Python",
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

#[test]
fn php_include_text_in_strings_and_comments_is_not_an_include() {
    let index = "<?php
$s = \";require 'lib/ghost.php';\";
/* setup; require 'lib/commented.php'; */
$t = <<<EOT
x; include 'lib/heredoc.php';
EOT;
require 'lib/real.php';
function page() { ghost(); loaded(); }";
    let files = [
        ("index.php", index),
        ("lib/ghost.php", "<?php\nfunction ghost() {}"),
        ("lib/commented.php", "<?php\nfunction commented() {}"),
        ("lib/heredoc.php", "<?php\nfunction heredoc() {}"),
        ("lib/real.php", "<?php\nfunction loaded() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "index.php"), ["file:lib/real.php"]);
    resolved(
        &rows,
        "CALLS",
        "function:page",
        "lib/real.php:function:loaded",
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:page",
        "lib/ghost.php:function:ghost"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn a_shadowed_require_is_not_the_commonjs_loader() {
    let main = "function run(require) { const { foo } = require('./lib'); return foo(); }
function other() { const require = make(); const { foo } = require('./lib'); return foo(); }
module.exports = { run, other };";
    let lib = "function foo() { return 1; }\nmodule.exports = { foo };";
    for full in [false, true] {
        let rows = snapshot(&[("main.js", main), ("lib.js", lib)], full);
        absent(&rows, "CALLS", "function:run", "lib.js:function:foo");
        absent(&rows, "CALLS", "function:other", "lib.js:function:foo");
    }
}

#[test]
fn a_csharp_alias_does_not_hide_a_method_of_its_spelling() {
    let user = "using W = Acme.Util.Widget;
namespace Acme.App {
  public class User {
    void W() {}
    public void Run() { W(); }
  }
}";
    let rows = snapshot(&[("A.cs", user), ("B.cs", CSHARP_UTIL)], true);
    assert!(
        edge(&rows, "CALLS", "method:User.Run", "A.cs:method:User.W").is_some(),
        "{rows:#?}"
    );
    absent(&rows, "CONSTRUCTS", "method:User.Run", "class:Widget");
}

#[test]
fn csharp_using_static_yields_to_inherited_and_instance_members() {
    // Member lookup finds an inherited member first, and `using static`
    // never exposes an instance member.
    let user = "using static Acme.Util.Logger;
namespace Acme.App {
  public partial class User : BaseUser {
    public void Go() { Log(); }
    public void Other() { Inst(); Write(); }
  }
}";
    let base = "namespace Acme.App { public class BaseUser { protected void Log() {} } }";
    let logger = "namespace Acme.Util {
  public static class Logger { public static void Log() {} public static void Write() {} }
  public class Other { public void Inst() {} }
  public class Logger2 { public void Inst() {} }
}";
    let instance = "namespace Acme.Util { public partial class Logger { public void Inst() {} } }";
    let rows = snapshot(
        &[
            ("A.cs", user),
            ("Base.cs", base),
            ("Logger.cs", logger),
            ("Partial.cs", instance),
        ],
        true,
    );
    absent(
        &rows,
        "CALLS",
        "method:User.Go",
        "Logger.cs:method:Logger.Log",
    );
    absent(
        &rows,
        "CALLS",
        "method:User.Other",
        "Partial.cs:method:Logger.Inst",
    );
    resolved(
        &rows,
        "CALLS",
        "method:User.Other",
        "Logger.cs:method:Logger.Write",
    );
}

#[test]
fn csharp_static_and_alias_targets_are_relative_to_their_namespace() {
    let user = "namespace Acme {
  using static Util.MathX;
  using W = Util.Widget;
  public class User {
    public int Go() { return Twice(2); }
    public void Mk() { var w = new W(); }
  }
}";
    let global = "namespace Util {
  public static class MathX { public static int Twice(int x) { return x; } }
  public class Widget {}
}";
    let local = "namespace Acme.Util {
  public static class MathX { public static int Twice(int x) { return x * 2; } }
  public class Widget {}
}";
    let rows = snapshot(&[("A.cs", user), ("G.cs", global), ("L.cs", local)], true);
    assert_eq!(imports(&rows, "A.cs"), ["file:L.cs"]);
    resolved(&rows, "CALLS", "method:User.Go", "L.cs:method:MathX.Twice");
    resolved(&rows, "CONSTRUCTS", "method:User.Mk", "L.cs:class:Widget");
    absent(&rows, "CALLS", "method:User.Go", "G.cs:method:MathX.Twice");
}

#[test]
fn a_csharp_static_import_prefers_the_type_over_a_namesake_namespace() {
    let user = "using static Acme.Tools;\nnamespace App { class U { void G() { Run(); } } }";
    let tools = "namespace Acme { public static class Tools { public static void Run() {} } }";
    let namespace = "namespace Acme.Tools { public class Helper {} }";
    let rows = snapshot(
        &[("A.cs", user), ("T.cs", tools), ("N.cs", namespace)],
        true,
    );
    assert_eq!(imports(&rows, "A.cs"), ["file:T.cs"]);
}

#[test]
fn rust_path_calls_need_every_module_segment() {
    // cfg.rs is absent: the call must not fall back to the crate root.
    let lib = "mod jobs;\npub fn load() {}\npub fn run() { crate::cfg::load(); jobs::enqueue(); }";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        // A workspace crate with the child module's name.
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(
        edge(&rows, "CALLS", "function:run", "src/lib.rs:function:load")
            .is_none_or(|r| r.resolution != "import_resolved")
    );
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue",
    );
    absent(
        &rows,
        "CALLS",
        "function:run",
        "jobs/src/lib.rs:function:enqueue",
    );
}

#[test]
fn a_rename_to_an_absent_package_binds_no_other_crate() {
    let manifest = "[package]\nname = \"app\"\n[dependencies]\nnick = { package = \"absent\", version = \"1\" }\n";
    let files = [
        ("Cargo.toml", manifest),
        ("src/main.rs", "use nick::assist;\nfn main() { assist(); }"),
        ("nick/Cargo.toml", "[package]\nname = \"nick\"\n"),
        ("nick/src/lib.rs", "pub fn assist() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "src/main.rs"),
        ["external:import:nick::assist"]
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:main",
        "nick/src/lib.rs:function:assist"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn a_php_include_after_a_comment_line_is_a_statement() {
    let index = "<?php\n// bootstrap\nrequire 'lib.php';\n# more\ninclude 'more.php';\nfunction page() { loaded(); more(); }";
    let files = [
        ("index.php", index),
        ("lib.php", "<?php\nfunction loaded() {}"),
        ("more.php", "<?php\nfunction more() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        ["file:lib.php", "file:more.php"]
    );
    resolved(&rows, "CALLS", "function:page", "lib.php:function:loaded");
}

#[test]
fn rust_child_names_an_inline_module_redeclares_stay_unresolved() {
    // `use wrap::Wrapper` inside `mod inner` names src/inner/wrap.rs, but the
    // line scan has no lexical module, so neither file may be claimed.
    let lib = "mod wrap;\nmod inner {\n    mod wrap;\n    use wrap::Wrapper;\n}\nmod jobs;\nuse jobs::run;";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/wrap.rs", "pub struct Wrapper;"),
        ("src/inner/wrap.rs", "pub struct Wrapper;"),
        ("src/jobs.rs", "pub fn run() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "src/lib.rs"),
        ["external:import:wrap::Wrapper", "file:src/jobs.rs"]
    );
}

#[test]
fn breakable_python_imports_use_the_function_body_or_positive_guard() {
    let source = r#"import typing
if (typing.TYPE_CHECKING):
    from guarded import (
        Item as Other,
    )
else:
    import fallback
if not TYPE_CHECKING:
    import negative
if flags.TYPE_CHECKING:
    import unrelated
class Eager:
    import immediate
    async def load(self, value=__import__("default")):
        import local as renamed, mixed
        return renamed
import mixed
"#;
    let mut files = vec![("source.py", source)];
    for path in [
        "guarded.py",
        "fallback.py",
        "negative.py",
        "unrelated.py",
        "immediate.py",
        "default.py",
        "local.py",
        "mixed.py",
    ] {
        files.push((path, "class Item: pass\n"));
    }
    let rows = snapshot(&files, true);
    for (path, _) in &files[1..] {
        let import = edge(&rows, "IMPORTS", "file:source.py", path)
            .unwrap_or_else(|| panic!("lost {path}: {rows:?}"));
        assert_eq!(import.resolution, "import_resolved");
        assert_eq!(import.evidence[0].kind, "python_module_import");
        let markers: Vec<_> = import
            .evidence
            .iter()
            .filter(|e| e.kind == "breakable_import")
            .map(|e| (e.detail.as_str(), e.start_line))
            .collect();
        match *path {
            "guarded.py" => assert_eq!(markers, [("TYPE_CHECKING", 3)]),
            "local.py" => assert_eq!(markers, [("function", 15)]),
            _ => assert!(markers.is_empty(), "{import:?}"),
        }
    }
}

#[test]
fn breakable_guards_follow_typing_bindings_at_the_condition() {
    let source = r#"from typing import TYPE_CHECKING as check
import typing_extensions as hints
if check:
    import first
if hints.TYPE_CHECKING:
    import second
check = True
if check:
    import rebound
TYPE_CHECKING = True
if TYPE_CHECKING:
    import local
import other as typing
if typing.TYPE_CHECKING:
    import unrelated
"#;
    let rows = snapshot(
        &[
            ("source.py", source),
            ("first.py", "value = 1"),
            ("second.py", "value = 2"),
            ("rebound.py", "value = 3"),
            ("local.py", "value = 4"),
            ("unrelated.py", "value = 5"),
        ],
        true,
    );
    for (target, line) in [
        ("first.py", Some(4)),
        ("second.py", Some(6)),
        ("rebound.py", None),
        ("local.py", None),
        ("unrelated.py", None),
    ] {
        let import = edge(&rows, "IMPORTS", "source.py", target)
            .unwrap_or_else(|| panic!("lost import of {target}"));
        let site = import
            .evidence
            .iter()
            .find(|e| e.kind == "breakable_import");
        assert_eq!(
            site.map(|e| (e.detail.as_str(), e.start_line)),
            line.map(|n| ("TYPE_CHECKING", n)),
            "{import:?}"
        );
    }
}

#[test]
fn breakable_javascript_defaults_run_when_called() {
    let rows = snapshot(
        &[
            (
                "load.js",
                "function load(value = require('./a.js')) { return value; }",
            ),
            ("read.ts", "const read = (value = import('./b')) => value;"),
            ("a.js", "export const a = 1;"),
            ("b.ts", "export const b = 2;"),
        ],
        true,
    );
    for (source, target) in [("load.js", "a.js"), ("read.ts", "b.ts")] {
        let import = edge(&rows, "IMPORTS", source, target)
            .unwrap_or_else(|| panic!("lost {source} -> {target}"));
        assert!(
            import.evidence.iter().any(|e| e.kind == "breakable_import"
                && e.detail == "function"
                && e.start_line == 1),
            "{import:?}"
        );
    }
}

#[test]
fn breakable_loaders_keep_eager_aliases_and_ignore_lookalikes() {
    let files = [
        (
            "app.js",
            r#"import './both.js'; import './eager.js';
const text = "require('./quoted.js')";
function load() {
    require('./both'); require('./eager.js');
    obj.require('./method.js');
    return import('./late.js');
}
const open = () => require('./arrow.js');
// import('./comment.js')
"#,
        ),
        ("late.js", "export const late = 1;"),
        ("arrow.js", "export const arrow = 1;"),
        ("both.js", "export const both = 1;"),
        ("eager.js", "export const eager = 1;"),
        ("method.js", "export const method = 1;"),
        ("quoted.js", "export const quoted = 1;"),
        ("comment.js", "export const comment = 1;"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "app.js"),
        [
            "file:arrow.js",
            "file:both.js",
            "file:eager.js",
            "file:late.js"
        ]
    );
    for import in rows.iter().filter(|r| r.kind == "IMPORTS") {
        let site = import
            .evidence
            .iter()
            .find(|e| e.kind == "breakable_import");
        let line = match import.to_id.as_str() {
            "file:late.js" => Some(6),
            "file:arrow.js" => Some(8),
            _ => None,
        };
        assert_eq!(site.map(|e| e.start_line), line, "{import:?}");
    }
}

#[test]
fn breakable_imports_use_resolved_expressions_and_lexical_loader_scope() {
    let rows = snapshot(&[
        ("main.ts", r#"const early = './early';
const late = './late';
import(early);
function load() {
    import('./early');
    return import(late);
}
function wrap(require) { return require('./local'); }
function chain() { return import('./more').then(m => m.value); }
"#),
        ("early.ts", "export const early = 1;"),
        ("late.ts", "export const late = 1;"),
        ("local.ts", "export const local = 1;"),
        ("more.ts", "export const value = 1;"),
        ("source.py", "from importlib import import_module as load\n\ndef fetch():\n    return load('lazy')\n"),
        ("lazy.py", "item = 1\n"),
    ], true);
    for (from, to, line) in [
        ("main.ts", "early.ts", None),
        ("main.ts", "late.ts", Some(6)),
        ("main.ts", "more.ts", Some(9)),
        ("source.py", "lazy.py", Some(4)),
    ] {
        let import = edge(&rows, "IMPORTS", from, to)
            .unwrap_or_else(|| panic!("lost {from} -> {to}: {rows:?}"));
        let site = import
            .evidence
            .iter()
            .find(|e| e.kind == "breakable_import");
        assert_eq!(site.map(|e| e.start_line), line, "{import:?}");
    }
    absent(&rows, "IMPORTS", "main.ts", "local.ts");
}

#[test]
fn breakable_inline_imports_use_real_statements_and_unshadowed_calls() {
    let future = snapshot(
        &[("source.py", "from __future__ import annotations\n")],
        true,
    );
    assert_eq!(
        imports(&future, "source.py"),
        [
            "external:import:__future__",
            "external:import:__future__.annotations"
        ]
    );
    let source = r#""""
import doc
from example import ghost
"""
from typing import TYPE_CHECKING as TC
from importlib import import_module as load
import importlib as lib
def go(): import body; from sibling import item
if TC: import guarded
def shadow(load): return load("parameter")
def shadow_module(lib): return lib.import_module("receiver")
def shadow_builtin(__import__): return __import__("named")
def import_local(): return lib.import_module("real")
def local():
    load("reassigned")
    load = own_loader
"#;
    let mut files = vec![("source.py", source)];
    for name in [
        "body.py",
        "sibling.py",
        "guarded.py",
        "real.py",
        "doc.py",
        "example.py",
        "parameter.py",
        "receiver.py",
        "named.py",
        "reassigned.py",
    ] {
        files.push((name, "item = 1\n"));
    }
    let rows = snapshot(&files, true);
    for (to, line, reason) in [
        ("body.py", 8, "function"),
        ("sibling.py", 8, "function"),
        ("guarded.py", 9, "TYPE_CHECKING"),
        ("real.py", 13, "function"),
    ] {
        let import = edge(&rows, "IMPORTS", "source.py", to)
            .unwrap_or_else(|| panic!("lost import to {to}"));
        assert!(
            import.evidence.iter().any(|e| e.kind == "breakable_import"
                && e.start_line == line
                && e.detail == reason),
            "{import:?}"
        );
    }
    for target in [
        "doc.py",
        "example.py",
        "parameter.py",
        "receiver.py",
        "named.py",
        "reassigned.py",
    ] {
        absent(&rows, "IMPORTS", "source.py", target);
    }
}

#[test]
fn breakable_component_scripts_and_module_loaders_keep_file_lines() {
    let rows = snapshot(&[
        ("first.svelte", "<script context=\"module\">\nexport function load() { return import('./part.js'); }\n</script>\n<script>\nconst f = () => import('./next.js');\n</script>"),
        ("second.astro", "---\nconst g = () => import('./part.js');\n---\n"),
        ("both.svelte", "<script context=\"module\">\nconst f = () => import('./part');\n</script>\n<script>\nimport './part.js';\n</script>"),
        ("part.js", "export const p = 1;"), ("next.js", "export const q = 1;"),
        ("index.php", "<?php\nfunction visit() { return require_once __DIR__ . '/page.php'; }\nclass Client { function get() { include 'other.php'; } }\nrequire 'other.php';"),
        ("page.php", "<?php function run() {}"), ("other.php", "<?php function get() {}"),
        ("read.lua", "local function read()\n    return require('root')\nend\nreturn read"),
        ("root.lua", "return {}"),
        ("main.sh", "read_item() {\n  source './helper.sh'\n}"),
        ("helper.sh", "item() { echo item; }"),
    ], true);
    for (source, target, line) in [
        ("first.svelte", "part.js", Some(2)),
        ("first.svelte", "next.js", Some(5)),
        ("second.astro", "part.js", Some(2)),
        ("both.svelte", "part.js", None),
        ("index.php", "page.php", Some(2)),
        ("index.php", "other.php", None),
        ("read.lua", "root.lua", Some(2)),
        ("main.sh", "helper.sh", Some(2)),
    ] {
        let import = edge(&rows, "IMPORTS", source, target)
            .unwrap_or_else(|| panic!("lost {source} -> {target}: {:?}", imports(&rows, source)));
        let mark = import
            .evidence
            .iter()
            .find(|e| e.kind == "breakable_import");
        assert_eq!(
            mark.map(|e| (e.detail.as_str(), e.start_line)),
            line.map(|n| ("function", n)),
            "{import:?}"
        );
    }
}

// The binding itself is delivered by trail #3459 (star imports bound
// through `__all__`, or public names without it); this is the fixture.
#[test]
fn python_star_import_calls_resolve_through_the_module() {
    let files = [
        ("pkg/__init__.py", ""),
        ("pkg/util.py", "def helper():\n    return 1\n"),
        (
            "main.py",
            "from pkg.util import *\n\ndef run():\n    return helper()\n",
        ),
        ("other/util.py", "def unrelated():\n    return 2\n"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "main.py"), ["file:pkg/util.py"]);
    // #3459 labels a star-import binding by how it was found, not as
    // import_resolved; the edge must reach the module's function.
    let call = edge(
        &rows,
        "CALLS",
        "function:run",
        "pkg/util.py:function:helper",
    )
    .unwrap_or_else(|| panic!("{rows:#?}"));
    assert!(call.reason.contains("star"), "{call:?}");
}

#[test]
fn php_include_operands_and_multiline_strings() {
    let index = "<?php\n$sql = \"SELECT 1\nrequire 'lib/ghost.php';\n\";\nrequire './lib/real.php' or die('unavailable');\ninclude('lib/more.php') || exit(1);\nrequire 'lib/' . $name . '.php';\nfunction page() { loaded(); more(); }\n?>\nrequire 'lib/html.php';";
    let files = [
        ("index.php", index),
        ("lib/ghost.php", "<?php\nfunction ghost() {}"),
        ("lib/real.php", "<?php\nfunction loaded() {}"),
        ("lib/more.php", "<?php\nfunction more() {}"),
        ("lib/html.php", "<?php\nfunction html() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        ["file:lib/more.php", "file:lib/real.php"]
    );
    resolved(
        &rows,
        "CALLS",
        "function:page",
        "lib/real.php:function:loaded",
    );
}

#[test]
fn a_dart_library_declaration_hides_a_reexported_namesake() {
    let files = [
        ("pubspec.yaml", "name: app\n"),
        ("lib/api.dart", "export 'impl.dart';\nvoid ping() {}"),
        ("lib/impl.dart", "void ping() {}\nvoid pong() {}"),
        (
            "lib/main.dart",
            "import 'api.dart';\nvoid run() { ping(); pong(); }",
        ),
    ];
    let rows = snapshot(&files, true);
    resolved(&rows, "CALLS", "function:run", "lib/api.dart:function:ping");
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "lib/impl.dart:function:pong",
    );
    absent(
        &rows,
        "CALLS",
        "function:run",
        "lib/impl.dart:function:ping",
    );
}

#[test]
fn a_php_method_named_require_on_the_next_line_is_not_an_include() {
    let index = "<?php\n$loader->\nrequire('lib/ghost.php');\nFactory::\n    include('lib/ghost.php');\n// a comment\nrequire 'lib/real.php';\n$t = <<<EOT\nbody\nEOT;\ninclude 'lib/more.php';";
    let files = [
        ("index.php", index),
        ("lib/ghost.php", "<?php\nfunction ghost() {}"),
        ("lib/real.php", "<?php\nfunction loaded() {}"),
        ("lib/more.php", "<?php\nfunction more() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        ["file:lib/more.php", "file:lib/real.php"]
    );
}

#[test]
fn php_includes_in_expression_position() {
    let index = "<?php\n$config =\n    require './config.php';\nreturn require 'routes.php';\n$all = ['db' => require 'db.php', 'x' => (include 'more.php')];\nclass Loader { public function include($p) {} }\n$l->include('ghost.php');";
    let files = [
        ("index.php", index),
        ("config.php", "<?php\nreturn [];"),
        ("routes.php", "<?php\nreturn [];"),
        ("db.php", "<?php\nreturn [];"),
        ("more.php", "<?php\nreturn [];"),
        ("ghost.php", "<?php\nreturn [];"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        [
            "file:config.php",
            "file:db.php",
            "file:more.php",
            "file:routes.php"
        ]
    );
}

#[test]
fn an_absolute_rust_path_is_an_extern_crate_not_a_child() {
    let lib =
        "mod jobs;\nuse ::jobs::enqueue;\nuse jobs::local;\npub fn run() { enqueue(); local(); }";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn local() {}\npub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "src/lib.rs"),
        ["file:jobs/src/lib.rs", "file:src/jobs.rs"]
    );
    // The call binding keeps the root too.
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "jobs/src/lib.rs:function:enqueue",
    );
    resolved(&rows, "CALLS", "function:run", "src/jobs.rs:function:local");
    absent(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn a_library_child_module_is_not_in_the_binary_scope() {
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        (
            "src/lib.rs",
            "mod jobs;\nuse jobs::enqueue;\npub fn lib_run() { enqueue(); }",
        ),
        (
            "src/main.rs",
            "use jobs::enqueue;\nfn main() { enqueue(); }",
        ),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "src/lib.rs"), ["file:src/jobs.rs"]);
    assert_eq!(imports(&rows, "src/main.rs"), ["file:jobs/src/lib.rs"]);
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "jobs/src/lib.rs:function:enqueue",
    );
    absent(
        &rows,
        "CALLS",
        "function:main",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn crate_in_a_binary_names_the_binary_root() {
    let files = [
        ("Cargo.toml", CARGO),
        (
            "src/lib.rs",
            "pub fn start() {}\npub fn lib_run() { crate::start(); }",
        ),
        (
            "src/main.rs",
            "fn start() {}\nfn main() { crate::start(); }\nfn lib() { app::start(); }",
        ),
    ];
    let rows = snapshot(&files, true);
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/main.rs:function:start",
    );
    absent(&rows, "CALLS", "function:main", "src/lib.rs:function:start");
    // The package name in a binary is the library crate.
    resolved(&rows, "CALLS", "function:lib", "src/lib.rs:function:start");
    assert!(
        edge(&rows, "CALLS", "function:lib", "src/main.rs:function:start")
            .is_none_or(|r| r.resolution != "import_resolved")
    );
    resolved(
        &rows,
        "CALLS",
        "function:lib_run",
        "src/lib.rs:function:start",
    );
}

#[test]
fn crate_in_a_separate_target_names_that_target() {
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", "pub fn start() {}\npub fn helper() {}"),
        (
            "src/bin/tool.rs",
            "fn start() {}\nfn main() { crate::start(); crate::helper(); }",
        ),
        (
            "tests/it.rs",
            "fn helper() {}\n#[test]\nfn works() { crate::helper(); crate::start(); }",
        ),
    ];
    let rows = snapshot(&files, true);
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "src/bin/tool.rs:function:start",
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:main",
        "src/lib.rs:function:helper"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:works",
        "tests/it.rs:function:helper",
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:works",
        "src/lib.rs:function:start"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn crate_paths_resolve_without_a_manifest() {
    let files = [
        (
            "src/lib.rs",
            "mod jobs;\npub fn run() { crate::jobs::enqueue(); }",
        ),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("src/other.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn a_php_include_does_not_import_its_namespace() {
    let page =
        "<?php\nrequire 'vendor.php';\nrequire 'mine.php';\nfunction page() { work(); own(); }";
    let scoped = "<?php\nnamespace App;\nrequire 'app_fns.php';\nfunction handler() { helper(); }";
    let files = [
        ("page.php", page),
        ("global.php", "<?php\nfunction work() {}"),
        ("vendor.php", "<?php\nnamespace Vendor;\nfunction work() {}"),
        ("mine.php", "<?php\nfunction own() {}"),
        ("scoped.php", scoped),
        ("app_fns.php", "<?php\nnamespace App;\nfunction helper() {}"),
        ("other_fns.php", "<?php\nfunction helper() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "function:page",
        "vendor.php:function:Vendor.work"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(&rows, "CALLS", "function:page", "mine.php:function:own");
    resolved(
        &rows,
        "CALLS",
        "function:App.handler",
        "app_fns.php:function:App.helper",
    );
}

#[test]
fn a_part_parameter_shadows_an_inherited_import_prefix() {
    // The library's import sits at a larger offset than the part's
    // parameter; offsets from different files must not be compared.
    let files = [
        ("pubspec.yaml", "name: app\n"),
        ("lib/util.dart", "void ping() {}"),
        ("lib/main.dart", "// a long leading comment that pushes the import to a larger offset\nimport 'util.dart' as util;\npart 'part.dart';\nvoid top() { util.ping(); }"),
        ("lib/part.dart", "part of 'main.dart';\nvoid run(dynamic util) { util.ping(); }\nvoid go() { util.ping(); }"),
    ];
    let rows = snapshot(&files, true);
    absent(
        &rows,
        "CALLS",
        "function:run",
        "lib/util.dart:function:ping",
    );
    resolved(&rows, "CALLS", "function:go", "lib/util.dart:function:ping");
    resolved(
        &rows,
        "CALLS",
        "function:top",
        "lib/util.dart:function:ping",
    );
}

#[test]
fn a_csharp_local_hides_a_static_import() {
    let user = "using static N.Logger;
namespace App {
  public class User {
    public void Go(System.Action Write) { Write(); }
    public void Run() { System.Action Write = () => {}; Write(); }
    public void Each() { foreach (var Write in items) { Write(); } }
    public void Lambda() { Apply(Write => Write()); }
    public void Plain() { Write(); }
  }
}";
    let logger = "namespace N { public static class Logger { public static void Write() {} } }";
    let rows = snapshot(&[("A.cs", user), ("L.cs", logger)], true);
    for from in [
        "method:User.Go",
        "method:User.Run",
        "method:User.Each",
        "method:User.Lambda",
    ] {
        // The unique-name fallback is unchanged; only the import binding is
        // withheld.
        assert!(edge(&rows, "CALLS", from, "L.cs:method:Logger.Write")
            .is_none_or(|r| r.resolution != "import_resolved"));
    }
    resolved(
        &rows,
        "CALLS",
        "method:User.Plain",
        "L.cs:method:Logger.Write",
    );
}

#[test]
fn a_csharp_local_hides_an_alias() {
    let user = "using W = Acme.Util.Widget;
namespace Acme.App {
  public class User {
    public void Run() { System.Action W = () => {}; W(); }
    public void Make() { var w = new W(); }
  }
}";
    let rows = snapshot(&[("A.cs", user), ("B.cs", CSHARP_UTIL)], true);
    absent(&rows, "CONSTRUCTS", "method:User.Run", "class:Widget");
    resolved(&rows, "CONSTRUCTS", "method:User.Make", "B.cs:class:Widget");
}

#[test]
fn a_csharp_nested_type_hides_an_alias() {
    let user = "using W = Acme.Util.Widget;
namespace Acme.App {
  public class User {
    class W {}
    public void Run() { var w = new W(); }
  }
}";
    let rows = snapshot(&[("A.cs", user), ("B.cs", CSHARP_UTIL)], true);
    absent(&rows, "CONSTRUCTS", "method:User.Run", "B.cs:class:Widget");
}

#[test]
fn a_php_include_followed_by_a_comment() {
    let index = "<?php\ninclude 'lib.php' /* bootstrap */;\nrequire 'more.php' // why\n;\nrequire 'part' /* x */ . '.php';";
    let files = [
        ("index.php", index),
        ("lib.php", "<?php\nreturn 1;"),
        ("more.php", "<?php\nreturn 1;"),
        ("part", "x"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "index.php"),
        ["file:lib.php", "file:more.php"]
    );
}

#[test]
fn a_csharp_alias_holds_beside_an_unrelated_namesake_and_yields_to_a_partial_nested_type() {
    let user = "using W = Acme.Util.Widget;
namespace Acme.App {
  public partial class User {
    public void Run() { var w = new W(); }
  }
  public class Other { class W {} }
}";
    let part = "namespace Acme.App { public partial class User { } }";
    let nested_part = "namespace Acme.App { public partial class Owner { class W {} } }";
    let owner = "using W = Acme.Util.Widget;
namespace Acme.App {
  public partial class Owner {
    public void Make() { var w = new W(); }
  }
}";
    let rows = snapshot(
        &[
            ("A.cs", user),
            ("B.cs", CSHARP_UTIL),
            ("P.cs", part),
            ("N.cs", nested_part),
            ("O.cs", owner),
        ],
        true,
    );
    // Other.W does not enclose Run, so the alias still applies there.
    resolved(&rows, "CONSTRUCTS", "method:User.Run", "B.cs:class:Widget");
    // Owner.W, declared in another part of Owner, hides the alias in Make.
    absent(
        &rows,
        "CONSTRUCTS",
        "method:Owner.Make",
        "B.cs:class:Widget",
    );
}

#[test]
fn a_csharp_namespace_member_hides_a_compilation_unit_alias() {
    let user = "using W = Acme.Util.Widget;
namespace Acme.App {
  class User { void Run() { var w = new W(); } }
}";
    let member = "namespace Acme { class W {} }";
    let rows = snapshot(
        &[("A.cs", user), ("B.cs", CSHARP_UTIL), ("M.cs", member)],
        true,
    );
    absent(&rows, "CONSTRUCTS", "method:User.Run", "B.cs:class:Widget");
}

#[test]
fn a_rust_path_call_skips_function_local_items() {
    let files = [
        ("Cargo.toml", CARGO),
        (
            "src/main.rs",
            "mod jobs;\nfn main() { crate::jobs::enqueue(); }",
        ),
        (
            "src/jobs.rs",
            "fn helper() {\n    fn enqueue() {}\n    enqueue();\n}",
        ),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(&rows, "CALLS", "function:main", "function:enqueue")
        .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn csharp_alias_precedence_by_namespace_declaration() {
    // An alias in an inner namespace block wins over an outer member.
    let inner = "namespace Acme.App {
  using W = Acme.Util.Widget;
  class User { void Run() { var w = new W(); } }
}";
    // A type parameter hides an alias.
    let generic = "using T = Acme.Util.Widget;
namespace Acme.Gen {
  class C<T> where T : new() { void Make() { var t = new T(); } }
}";
    let outer = "namespace Acme { class W {} }";
    let rows = snapshot(
        &[
            ("A.cs", inner),
            ("G.cs", generic),
            ("B.cs", CSHARP_UTIL),
            ("O.cs", outer),
        ],
        true,
    );
    resolved(&rows, "CONSTRUCTS", "method:User.Run", "B.cs:class:Widget");
    absent(&rows, "CONSTRUCTS", "method:C.Make", "B.cs:class:Widget");
}

#[test]
fn a_csharp_method_type_parameter_hides_an_alias_despite_its_return_type() {
    let user = "using T = Acme.Util.Widget;
namespace Acme.Gen {
  class MakeResult {}
  class C {
    MakeResult Make<T>() where T : new() { var t = new T(); return null; }
    void Plain() { var t = new T(); }
  }
}";
    let rows = snapshot(&[("A.cs", user), ("B.cs", CSHARP_UTIL)], true);
    absent(&rows, "CONSTRUCTS", "method:C.Make", "B.cs:class:Widget");
    resolved(&rows, "CONSTRUCTS", "method:C.Plain", "B.cs:class:Widget");
}

#[test]
fn a_rust_path_call_skips_inline_module_items() {
    let files = [
        ("Cargo.toml", CARGO),
        (
            "src/main.rs",
            "mod jobs;\nfn main() { crate::jobs::enqueue(); crate::jobs::internal::enqueue(); }",
        ),
        ("src/jobs.rs", "mod internal {\n    pub fn enqueue() {}\n}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(&rows, "CALLS", "function:main", "enqueue")
        .is_none_or(|r| r.reason != "Rust path call resolved through module files"));
}

#[test]
fn a_csharp_field_hides_a_static_import() {
    let user = "using static N.Logger;
namespace App {
  public class User {
    System.Action Write;
    System.Action Log { get; set; }
    void Go() { Write(); Log(); }
  }
}";
    let logger = "namespace N { public static class Logger { public static void Write() {} public static void Log() {} } }";
    let rows = snapshot(&[("A.cs", user), ("L.cs", logger)], true);
    for to in ["L.cs:method:Logger.Write", "L.cs:method:Logger.Log"] {
        assert!(
            edge(&rows, "CALLS", "method:User.Go", to)
                .is_none_or(|r| r.resolution != "import_resolved"),
            "{to}"
        );
    }
}

#[test]
fn a_rust_relative_path_inside_an_inline_module_stays_unresolved() {
    let lib = "mod jobs;\nmod inner {\n    mod jobs;\n    fn run() { self::jobs::enqueue(); jobs::enqueue(); }\n}\nfn top() { self::jobs::enqueue(); }";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("src/inner/jobs.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:top",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn php_namespace_lookup_follows_transitive_includes() {
    let page = "<?php\nnamespace App;\nrequire 'global.php';\nrequire 'loader.php';\nfunction page() { work(); }";
    let files = [
        ("page.php", page),
        ("global.php", "<?php\nfunction work() {}"),
        ("loader.php", "<?php\nrequire 'app_fns.php';"),
        ("app_fns.php", "<?php\nnamespace App;\nfunction work() {}"),
    ];
    let rows = snapshot(&files, true);
    resolved(
        &rows,
        "CALLS",
        "function:App.page",
        "app_fns.php:function:App.work",
    );
    absent(
        &rows,
        "CALLS",
        "function:App.page",
        "global.php:function:work",
    );
}

#[test]
fn rust_paths_from_a_tests_module_and_function_local_mods() {
    let lib = "pub fn parse() {}\nfn helper() {\n    #[path = \"jobs.rs\"]\n    mod jobs;\n}\nuse jobs::enqueue;\n#[cfg(test)]\nmod tests {\n    fn t() { super::parse(); jobs::enqueue(); }\n}";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    // The function-local mod is not a file-level child.
    assert_eq!(imports(&rows, "src/lib.rs"), ["file:jobs/src/lib.rs"]);
    // super:: from `mod tests` is the file's module; an external crate
    // resolves from any module.
    resolved(&rows, "CALLS", "function:t", "src/lib.rs:function:parse");
    resolved(
        &rows,
        "CALLS",
        "function:t",
        "jobs/src/lib.rs:function:enqueue",
    );
}

#[test]
fn csharp_local_declaration_forms() {
    let user = "using static N.Logger;
namespace App {
  public class User {
    void A() { System.Action<int> f = Log => Log(1); }
    System.Func<int, int> B() { return Log => Log(1); }
    void C() { Apply((x, Log) => Log(x)); }
    void D() { if (Log == null) {} Log(1); }
  }
}";
    let logger = "namespace N { public static class Logger { public static void Log(int x) {} } }";
    let rows = snapshot(&[("A.cs", user), ("L.cs", logger)], true);
    for from in ["method:User.A", "method:User.B", "method:User.C"] {
        assert!(
            edge(&rows, "CALLS", from, "L.cs:method:Logger.Log")
                .is_none_or(|r| r.resolution != "import_resolved"),
            "{from}"
        );
    }
    // A comparison is not a declaration.
    resolved(&rows, "CALLS", "method:User.D", "L.cs:method:Logger.Log");
}

#[test]
fn rust_workspace_inherited_renames_resolve() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"storage\", \"app\"]\n[workspace.dependencies]\nwsdb = { path = \"storage\", package = \"internal-storage\" }\n"),
        ("app/Cargo.toml", "[package]\nname = \"app\"\n[dependencies]\nwsdb.workspace = true\n"),
        ("app/src/main.rs", "use wsdb::connect;\nfn inherited() { connect(); }\nfn main() {}"),
        ("storage/Cargo.toml", "[package]\nname = \"internal-storage\"\n"),
        ("storage/src/lib.rs", "pub fn connect() -> u32 { 1 }"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(
        imports(&rows, "app/src/main.rs"),
        ["file:storage/src/lib.rs"]
    );
    resolved(
        &rows,
        "CALLS",
        "function:inherited",
        "storage/src/lib.rs:function:connect",
    );
}

#[test]
fn rust_inline_module_children_and_table_form_workspace_renames() {
    let lib = "mod inner {\n    mod jobs;\n    fn run() { jobs::enqueue(); }\n}";
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"jobs\", \"app\", \"storage\"]\n[workspace.dependencies]\nwsdb = { path = \"storage\", package = \"internal-storage\" }\n[package]\nname = \"root\"\n[dependencies]\njobs = { path = \"jobs\" }\n"),
        ("src/lib.rs", lib),
        ("src/inner/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
        ("app/Cargo.toml", "[package]\nname = \"app\"\n[dependencies.wsdb]\nworkspace = true\n"),
        ("app/src/main.rs", "use wsdb::connect;\nfn main() { connect(); }"),
        ("storage/Cargo.toml", "[package]\nname = \"internal-storage\"\n"),
        ("storage/src/lib.rs", "pub fn connect() {}"),
    ];
    let rows = snapshot(&files, true);
    // The inline module's own `mod jobs;` shadows the dependency.
    assert!(edge(
        &rows,
        "CALLS",
        "function:run",
        "jobs/src/lib.rs:function:enqueue"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:main",
        "storage/src/lib.rs:function:connect",
    );
}

#[test]
fn rust_generic_parameters_and_scoped_inline_children() {
    let lib = "mod wrap;\nuse crate::wrap::Wrapper;\nfn make<Wrapper: Default>() { Wrapper::build(); }\nfn real() { Wrapper::build(); }\nmod inner {\n    mod jobs;\n}\nmod other {\n    fn run() { jobs::enqueue(); }\n}\nfn top() { jobs::enqueue(); }";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        (
            "src/wrap.rs",
            "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }",
        ),
        ("src/inner/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "function:make",
        "src/wrap.rs:method:Wrapper.build"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:real",
        "src/wrap.rs:method:Wrapper.build",
    );
    // inner's `mod jobs;` does not hide the crate in `other` or at file level.
    resolved(
        &rows,
        "CALLS",
        "function:run",
        "jobs/src/lib.rs:function:enqueue",
    );
    resolved(
        &rows,
        "CALLS",
        "function:top",
        "jobs/src/lib.rs:function:enqueue",
    );
}

#[test]
fn shadowing_round_rust_php_js() {
    // A function-local mod inside an inline module, and a name that is both
    // a file-level and an inline child, both keep the crate out.
    let lib = "mod jobs;\nmod outer {\n    fn f() {\n        mod jobs;\n        jobs::enqueue();\n    }\n    mod jobs2 {}\n}\nmod inner {\n    mod jobs;\n}\nfn top() { jobs::enqueue(); }";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    for from in ["function:f", "function:top"] {
        assert!(
            edge(&rows, "CALLS", from, "jobs/src/lib.rs:function:enqueue")
                .is_none_or(|r| r.resolution != "import_resolved"),
            "{from}"
        );
    }
    // With both App\work and a global work included, no include-based guess.
    let page =
        "<?php\nnamespace App;\nrequire 'g.php';\nrequire 'a.php';\nfunction page() { \\work(); }";
    let rows = snapshot(
        &[
            ("page.php", page),
            ("g.php", "<?php\nfunction work() {}"),
            ("a.php", "<?php\nnamespace App;\nfunction work() {}"),
        ],
        true,
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:App.page",
        "a.php:function:App.work"
    )
    .is_none_or(|r| r.reason != "PHP function call resolved through included file"));
    // A file's own `function require` is not the CommonJS loader.
    let main = "const { foo } = require('./lib');\nfunction run() { return foo(); }\nfunction require(p) { return mocks[p]; }";
    let rows = snapshot(
        &[
            ("main.js", main),
            ("lib.js", "function foo() {}\nmodule.exports = { foo };"),
        ],
        true,
    );
    absent(&rows, "CALLS", "function:run", "lib.js:function:foo");
}

#[test]
fn a_rust_type_parameter_of_the_enclosing_type_hides_an_import() {
    let lib = "mod wrap;\nuse crate::wrap::Wrapper;\npub struct Holder<Wrapper> { w: Wrapper }\nimpl<Wrapper: Default> Holder<Wrapper> {\n    fn make() { Wrapper::build(); }\n}";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        (
            "src/wrap.rs",
            "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }",
        ),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "method:Holder.make",
        "src/wrap.rs:method:Wrapper.build"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn a_function_local_inline_module_shadows_a_file_level_child() {
    let lib = "mod jobs;\nfn run() {\n    mod jobs { pub fn enqueue() {} }\n    jobs::enqueue();\n}\nfn top() { jobs::enqueue(); }";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:top",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn a_use_inside_an_inline_module_does_not_name_a_file_level_child() {
    let lib = "mod jobs;\nmod inner {\n    use jobs::enqueue;\n    fn run() { enqueue(); }\n}";
    let files = [
        (
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"jobs\"]\n",
        ),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
        ("jobs/Cargo.toml", "[package]\nname = \"jobs\"\n"),
        ("jobs/src/lib.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(!imports(&rows, "src/lib.rs").contains(&"file:src/jobs.rs".to_owned()));
    assert!(edge(
        &rows,
        "CALLS",
        "function:run",
        "src/jobs.rs:function:enqueue"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
}

#[test]
fn a_rust_module_declared_in_a_nested_block_shadows_only_there() {
    // In the inner block `jobs` is the local inline module; after it, the
    // file-level child again.
    let lib = "mod jobs;\nfn inner_only() {\n    {\n        mod jobs { pub fn enqueue() {} }\n        jobs::enqueue();\n    }\n}\nfn after() {\n    { mod other {} }\n    jobs::enqueue();\n}";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn enqueue() {}"),
    ];
    let rows = snapshot(&files, true);
    assert!(edge(
        &rows,
        "CALLS",
        "function:inner_only",
        "src/jobs.rs:function:enqueue"
    )
    .is_none_or(|r| r.resolution != "import_resolved"));
    resolved(
        &rows,
        "CALLS",
        "function:after",
        "src/jobs.rs:function:enqueue",
    );
}

#[test]
fn a_qualified_php_call_is_not_bound_to_an_included_namesake() {
    let page = "<?php\nnamespace App;\nrequire 'app.php';\nrequire 'other.php';\nfunction page() { \\Other\\work(); }";
    let rows = snapshot(
        &[
            ("page.php", page),
            ("app.php", "<?php\nnamespace App;\nfunction work() {}"),
            ("other.php", "<?php\nnamespace Other;\nfunction work() {}"),
        ],
        true,
    );
    assert!(edge(
        &rows,
        "CALLS",
        "function:App.page",
        "app.php:function:App.work"
    )
    .is_none_or(|r| r.reason != "PHP function call resolved through included file"));
}

// The scope chain: every nearer declaration hides a `using static` member.
#[test]
fn csharp_scope_chain_shadows_a_static_import() {
    let logger = "namespace N { public static class Logger { public static void Write() {} } }";
    let base = "namespace App { public class Base { protected void Write() {} } }";
    let outer_part = "namespace App { public partial class Outer { void Write() {} } }";
    let user = "using static N.Logger;
namespace App {
  public partial class Outer {
    class Inner { void Run() { Write(); } }
  }
  public class C : Base {
    void Inherited() { Write(); }
  }
  public class D {
    void Write(int x) {}
    void Member() { Write(); }
    void Local() { System.Action Write = () => {}; Write(); }
    void Parameter(System.Action Write) { Write(); }
    void Nested() { void Write() {} Write(); }
    void Control() { Write(); }
  }
}";
    let control =
        "using static N.Logger;\nnamespace App { public class E { void Control() { Write(); } } }";
    let rows = snapshot(
        &[
            ("A.cs", user),
            ("E.cs", control),
            ("L.cs", logger),
            ("B.cs", base),
            ("P.cs", outer_part),
        ],
        true,
    );
    // The reproduction: partial Outer declares Write in another file.
    for from in [
        "method:Outer.Inner.Run",
        "method:Inner.Run",
        "method:C.Inherited",
        "method:D.Member",
        "method:D.Local",
        "method:D.Parameter",
        "method:D.Nested",
        "method:D.Control",
    ] {
        assert!(
            edge(&rows, "CALLS", from, "L.cs:method:Logger.Write")
                .is_none_or(|r| r.resolution != "import_resolved"),
            "{from}"
        );
    }
    // The unshadowed control keeps its edge.
    resolved(
        &rows,
        "CALLS",
        "method:E.Control",
        "L.cs:method:Logger.Write",
    );
}

// The scope chain: every nearer declaration hides a `use`d path head.
#[test]
fn rust_scope_chain_shadows_an_imported_head() {
    let lib = "mod wrap;
use crate::wrap::Wrapper;
fn nested_item() {
    struct Wrapper;
    impl Wrapper { fn build() -> Self { Wrapper } }
    Wrapper::build();
}
fn generic<Wrapper: Default>() { Wrapper::build(); }
pub struct Holder<T>(T);
impl<Wrapper> Holder<Wrapper> { fn impl_generic() { Wrapper::build(); } }
mod inner {
    struct Wrapper;
    fn in_module() { Wrapper::build(); }
}
";
    // The control sits in its own module, beside the same import.
    let control = "use crate::wrap::Wrapper;\nfn control() { Wrapper::build(); }";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/control.rs", control),
        (
            "src/wrap.rs",
            "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }",
        ),
        (
            "src/other.rs",
            "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }",
        ),
    ];
    let rows = snapshot(&files, true);
    for from in [
        "function:nested_item",
        "function:generic",
        "method:Holder.impl_generic",
        "function:in_module",
    ] {
        assert!(
            edge(&rows, "CALLS", from, "src/wrap.rs:method:Wrapper.build")
                .is_none_or(|r| r.resolution != "import_resolved"),
            "{from}: {rows:#?}"
        );
    }
    resolved(
        &rows,
        "CALLS",
        "function:control",
        "src/wrap.rs:method:Wrapper.build",
    );
}

// A path head resolves in the type and module namespace: a local or a
// parameter of the same name does not hide the module, and a block-level
// `use` is the binding itself.
#[test]
fn rust_locals_parameters_and_block_uses_keep_a_module_head() {
    let lib = "mod jobs;
mod wrap;
use crate::jobs as j;
fn local() { let j = 1; j::start(); }
fn parameter(j: u32) { j::start(); }
fn block_use() {
    use crate::wrap::Wrapper;
    Wrapper::build();
}
fn control() { j::start(); }";
    let files = [
        ("Cargo.toml", CARGO),
        ("src/lib.rs", lib),
        ("src/jobs.rs", "pub fn start() {}"),
        (
            "src/wrap.rs",
            "pub struct Wrapper;\nimpl Wrapper { pub fn build() -> Self { Wrapper } }",
        ),
        ("src/other.rs", "pub fn start() {}"),
    ];
    let rows = snapshot(&files, true);
    for from in ["function:local", "function:parameter", "function:control"] {
        resolved(&rows, "CALLS", from, "src/jobs.rs:function:start");
    }
    resolved(
        &rows,
        "CALLS",
        "function:block_use",
        "src/wrap.rs:method:Wrapper.build",
    );
}

// Reproduction of 01MAMYG856ST: the enclosing type's partial part declares
// the name, in another file.
#[test]
fn csharp_enclosing_partial_member_hides_a_static_import() {
    let logger = "namespace N { public static class Logger { public static void Write() {} } }";
    let outer = "using static N.Logger;\nnamespace App { public partial class Outer { class Inner { void Run() { Write(); } } } }";
    let part = "namespace App { public partial class Outer { static void Write() {} } }";
    let rows = snapshot(&[("A.cs", outer), ("P.cs", part), ("L.cs", logger)], true);
    for r in rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id.ends_with("Run"))
    {
        assert!(!r.to_id.ends_with("L.cs:method:Logger.Write"), "{r:?}");
    }
}

// Only a top-level `function require` replaces the loader; one nested in
// another function, or mentioned in a comment, does not.
#[test]
fn a_nested_or_commented_require_function_keeps_the_loader() {
    let main = "const { foo } = require('./lib');\n// function require(p) {}\nfunction run() { return foo(); }\nfunction other() { function require(p) { return p; } return require('x'); }";
    let lib = "function foo() {}\nmodule.exports = { foo };";
    let rows = snapshot(&[("main.js", main), ("lib.js", lib)], true);
    resolved(&rows, "CALLS", "function:run", "lib.js:function:foo");
}

// A `function require` declared in a function shadows the loader inside it.
#[test]
fn a_nested_require_function_shadows_the_loader_in_its_function() {
    let main = "function inner() { function require(p) { return p; } const { foo } = require('./lib'); return foo(); }\nconst { foo: outerFoo } = require('./lib');\nfunction outer() { return outerFoo(); }";
    let lib = "function foo() {}\nmodule.exports = { foo };";
    let rows = snapshot(&[("main.js", main), ("lib.js", lib)], true);
    assert!(
        edge(&rows, "CALLS", "function:inner", "lib.js:function:foo")
            .is_none_or(|r| r.resolution != "import_resolved")
    );
    resolved(&rows, "CALLS", "function:outer", "lib.js:function:foo");
}

#[test]
fn a_php_dir_concatenation_without_a_slash_links_no_file() {
    let index = "<?php\nrequire __DIR__ . '_bootstrap.php';\nrequire __DIR__ . '/real.php';";
    let files = [
        ("app/index.php", index),
        ("app/_bootstrap.php", "<?php\nreturn 1;"),
        ("app/real.php", "<?php\nreturn 1;"),
    ];
    let rows = snapshot(&files, true);
    assert_eq!(imports(&rows, "app/index.php"), ["file:app/real.php"]);
}

// Check every spelling of a file pair: one unmarked edge cannot hide a
// second, incorrectly marked one before the host coalesces the two.
fn import_marker(rows: &[Relation], from: &str, to: &str, marker: Option<(&str, usize)>) {
    let mut found = false;
    for row in rows.iter().filter(|r| {
        r.kind == "IMPORTS"
            && r.from_id == format!("file:{from}")
            && r.to_id == format!("file:{to}")
    }) {
        found = true;
        let markers = row
            .evidence
            .iter()
            .filter(|e| e.kind == "breakable_import")
            .map(|e| (e.detail.as_str(), e.start_line))
            .collect::<Vec<_>>();
        assert_eq!(markers, marker.as_slice(), "{row:?}");
    }
    assert!(found, "lost {from} -> {to}: {:?}", imports(rows, from));
}

#[test]
fn breakable_shell_imports_share_eager_targets_across_path_forms() {
    let files = [
        ("scripts/lib.sh", "ping() { :; }"),
        (
            "scripts/lazy.sh",
            r#"here=$(dirname "$0")
load() { source "$here/lib.sh"; }"#,
        ),
        (
            "scripts/eager.sh",
            r#"here=$(dirname "$0")
load() { source "$here/lib.sh"; }
source ./lib.sh"#,
        ),
        (
            "scripts/reverse.sh",
            r#"here=$(dirname "$0")
load() { source ./lib.sh; }
source "$here/lib.sh""#,
        ),
        (
            "scripts/hidden.sh",
            r#"here=$(dirname "$0")
source() { :; }
load() { source ./lib.sh; source "$here/lib.sh"; }"#,
        ),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        let lib = "scripts/lib.sh";
        import_marker(&rows, "scripts/lazy.sh", lib, Some(("function", 2)));
        import_marker(&rows, "scripts/eager.sh", lib, None);
        import_marker(&rows, "scripts/reverse.sh", lib, None);
        assert!(imports(&rows, "scripts/hidden.sh").is_empty());
    }
}

#[test]
fn breakable_python_loaders_preserve_decorators_defaults_and_nested_calls() {
    let files = [
        (
            "use.py",
            r#"from importlib import import_module as load
import importlib as lib
@__import__("decorated").track
class Top: pass
@load("aliased").track
class Other: pass
def choose(default=__import__("early")):
    import early
    import decorated
    @load("inside").track
    class Nested: pass
    return wrap(__import__("wrapped"))
value = str(lib.import_module("outer"))
def again(): import outer
def shadow(__import__):
    @__import__("masked").mark
    class Local: pass
def continued():
    import os, \
        continued_target
"#,
        ),
        ("decorated.py", "import use"),
        ("aliased.py", "import use"),
        ("early.py", "import use"),
        ("inside.py", "import use"),
        ("wrapped.py", "import use"),
        ("outer.py", "import use"),
        ("masked.py", "import use"),
        ("continued_target.py", "import use"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for to in ["decorated.py", "aliased.py", "early.py", "outer.py"] {
            import_marker(&rows, "use.py", to, None);
        }
        for (to, line) in [
            ("inside.py", 10),
            ("wrapped.py", 12),
            ("continued_target.py", 19),
        ] {
            resolved(&rows, "IMPORTS", "use.py", to);
            if full {
                import_marker(&rows, "use.py", to, Some(("function", line)));
            }
        }
        absent(&rows, "IMPORTS", "use.py", "masked.py");
    }
}

#[test]
fn breakable_python_paths_use_the_complete_argument_and_lexical_value() {
    let rows = snapshot(
        &[
            (
                "paths.py",
                r#"from importlib import import_module as read
from typing import TYPE_CHECKING
path = "prefix"
def load(path):
    read("prefix" + "_full")
    __import__("prefix" "_adjacent")
    __import__(path)
    __import__("prefix" + unknown)
if TYPE_CHECKING: read("prefix" + "_guarded")
def local():
    path = "prefix_local"
    return read(path)
"#,
            ),
            ("prefix.py", "import paths"),
            ("prefix_full.py", "import paths"),
            ("prefix_adjacent.py", "import paths"),
            ("prefix_guarded.py", "import paths"),
            ("prefix_local.py", "import paths"),
        ],
        true,
    );
    absent(&rows, "IMPORTS", "paths.py", "prefix.py");
    for (to, reason, line) in [
        ("prefix_full.py", "function", 5),
        ("prefix_adjacent.py", "function", 6),
        ("prefix_guarded.py", "TYPE_CHECKING", 9),
        ("prefix_local.py", "function", 12),
    ] {
        import_marker(&rows, "paths.py", to, Some((reason, line)));
    }
}

#[test]
fn breakable_python_loaders_see_later_outer_bindings_only() {
    let files = [
        (
            "use.py",
            r#"def load(): return lib.import_module("late")
def outer():
    def nested(): return read(path)
    from importlib import import_module as read
    path = "captured"
    return nested()
def masked(lib): return lib.import_module("shadow")
def local():
    lib.import_module("shadow")
    import importlib as lib
import importlib as lib
load()
outer()
"#,
        ),
        (
            "eager.py",
            "def f(x=lib.import_module('early')): pass\nimport importlib as lib",
        ),
        ("late.py", "import use"),
        ("captured.py", "import use"),
        ("shadow.py", "import use"),
        ("early.py", "import eager"),
    ];
    // These are resolver rows, before the fast writer strips evidence.
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (to, line) in [("late.py", 1), ("captured.py", 3)] {
            resolved(&rows, "IMPORTS", "use.py", to);
            import_marker(&rows, "use.py", to, Some(("function", line)));
        }
        absent(&rows, "IMPORTS", "use.py", "shadow.py");
        absent(&rows, "IMPORTS", "eager.py", "early.py");
    }
}

#[test]
fn breakable_guards_require_a_positive_unmodified_typing_flag() {
    let rows = snapshot(
        &[
            (
                "use.py",
                r#"from typing import TYPE_CHECKING as tc
import typing as hints
if tc and ok: import first
if ok and (hints.TYPE_CHECKING and ready): import second
if tc or ok: import either
if not tc: import negative
hints.TYPE_CHECKING = True
if hints.TYPE_CHECKING: import changed
from typing import TYPE_CHECKING as later
if later: import after
if tc: import original
"#,
            ),
            ("first.py", "import use"),
            ("second.py", "import use"),
            ("either.py", "import use"),
            ("negative.py", "import use"),
            ("changed.py", "import use"),
            ("after.py", "import use"),
            ("original.py", "import use"),
        ],
        true,
    );
    for (to, line) in [("first.py", 3), ("second.py", 4), ("original.py", 11)] {
        import_marker(&rows, "use.py", to, Some(("TYPE_CHECKING", line)));
    }
    for to in ["either.py", "negative.py", "changed.py", "after.py"] {
        import_marker(&rows, "use.py", to, None);
    }
}

#[test]
fn breakable_script_defaults_see_parameters_but_not_body_declarations() {
    let files = [
        (
            "load.js",
            r#"function load(x = require("./dep")) {
    require("./hidden");
    var require;
}
function masked(require, x = require("./hidden")) {}
function outer() {
    function inner(x = require("./hidden")) {}
    var require;
}
"#,
        ),
        (
            "read.ts",
            r#"const path = "./dep";
const read = (x: unknown = require(path)) => {
    var path = "./hidden";
    function require() {}
};
const masked = (x = require("./hidden"), require = other) => x;
"#,
        ),
        ("dep.js", "require('./load'); require('./read');"),
        ("hidden.js", "export const hidden = true;"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (from, line) in [("load.js", 1), ("read.ts", 2)] {
            resolved(&rows, "IMPORTS", from, "dep.js");
            absent(&rows, "IMPORTS", from, "hidden.js");
            if full {
                import_marker(&rows, from, "dep.js", Some(("function", line)));
            }
        }
    }
}

#[test]
fn breakable_script_loaders_distinguish_runtime_bindings_and_ambient_types() {
    let files = [
        ("ambient.ts","declare const require: (path: string) => unknown;\nconst get = () => require('./part');"),
        ("factory.js",r#"import { createRequire as make } from "node:module";
const require = make(import.meta.url);
function load() { return require("./part"); }
function local(require) { return require("./masked"); }
"#),
        ("fake.js", "function createRequire() {} const require = createRequire(); require('./masked');"),
        ("local.js", "function require(x) { return x; } require('./masked');"),
        ("part.js","export const ok = 1;"), ("masked.js","export const ok = 0;"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (from, line) in [("ambient.ts", 2), ("factory.js", 3)] {
            resolved(&rows, "IMPORTS", from, "part.js");
            if full {
                import_marker(&rows, from, "part.js", Some(("function", line)));
            }
        }
        for from in ["factory.js", "fake.js", "local.js"] {
            absent(&rows, "IMPORTS", from, "masked.js");
        }
    }
}

#[test]
fn breakable_script_loaders_verify_create_require_receivers() {
    let files = [
        (
            "namespace.js",
            r#"import * as Module from "node:module";
const require = Module.createRequire(import.meta.url);
require("./part");
function read() { return require("./part"); }
function shadow(Module) {
    const require = Module.createRequire(import.meta.url);
    return require("./masked");
}"#,
        ),
        (
            "default.ts",
            r#"import Mod, { builtinModules } from "module";
const require = Mod /* receiver */ .createRequire(import.meta.url);
export const read = () => require("./part");"#,
        ),
        (
            "alias.js",
            r#"import { default as Kit } from "node:module";
const require = Kit.createRequire(import.meta.url);
require("./part");"#,
        ),
        (
            "negative.ts",
            r#"import * as Other from "./other";
import Mod, { createRequire as make } from "module";
import type * as Types from "node:module";
import { type default as Alias } from "module";
{ const require = Other.createRequire(import.meta.url); require("./masked"); }
{ const require = Types.createRequire(import.meta.url); require("./masked"); }
{ const require = Alias.createRequire(import.meta.url); require("./masked"); }
{ const require = Mod.other(import.meta.url); require("./masked"); }
{ const require = make.createRequire(import.meta.url); require("./masked"); }
{ const require = Mod(import.meta.url); require("./masked"); }
{ const Mod = local; const require = Mod.createRequire(import.meta.url); require("./masked"); }"#,
        ),
        (
            "part.js",
            "import './namespace'; import './default'; import './alias';",
        ),
        ("masked.js", "import './negative'; import './namespace';"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (from, marker) in [
            ("namespace.js", None),
            ("default.ts", Some(("function", 3))),
            ("alias.js", None),
        ] {
            resolved(&rows, "IMPORTS", "part.js", from);
            import_marker(&rows, from, "part.js", marker);
        }
        for from in ["namespace.js", "negative.ts"] {
            resolved(&rows, "IMPORTS", "masked.js", from);
            absent(&rows, "IMPORTS", from, "masked.js");
        }
    }
}

#[test]
fn breakable_script_loaders_see_later_outer_bindings_only() {
    let files = [
        (
            "use.js",
            r#"const load = () => import(path);
function outer() {
    const nested = () => require(local);
    const local = "./captured";
    return nested();
}
const masked = (other) => import(other);
function local() { import(other); const other = "./local"; }
const path = "./late", other = "./shadow";
load();
outer();
"#,
        ),
        (
            "factory.ts",
            r#"import { createRequire as make } from "node:module";
const load = () => require("./late");
const require = make(import.meta.url);
const changed = () => import(path);
let path = "./shadow";
path = unknown();
"#,
        ),
        (
            "eager.js",
            "const get = () => import(p); const p = q; import(q); const q = './early';",
        ),
        ("late.js", "import './use';"),
        ("captured.js", "import './use';"),
        ("shadow.js", "import './use';"),
        ("local.js", "import './use';"),
        ("early.js", "import './eager';"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (from, to, line) in [
            ("use.js", "late.js", 1),
            ("use.js", "captured.js", 3),
            ("factory.ts", "late.js", 2),
        ] {
            resolved(&rows, "IMPORTS", from, to);
            import_marker(&rows, from, to, Some(("function", line)));
        }
        absent(&rows, "IMPORTS", "factory.ts", "shadow.js");
        absent(&rows, "IMPORTS", "eager.js", "early.js");
        for to in ["shadow.js", "local.js"] {
            absent(&rows, "IMPORTS", "use.js", to);
        }
    }
}

#[test]
fn breakable_script_imports_follow_known_assignments() {
    let files = [
        ("start.js", "let target; target = './dep'; import(target);"),
        ("dep.js", "import './start';"),
        (
            "use.ts",
            r#"const base = './local';
let target = './wrong';
function load() {
    let target: string;
    target = base;
    return import(target);
}
target = './dep';
{ let target; target = './wrong'; }
for (let target of paths) { target = './wrong'; }
require(target);
let shared;
function setAndLoad() { shared = './inside'; return import(shared); }
let once; once = './stable';
const lazy = () => import(once);
let prefix = './'; prefix = prefix + 'joined'; import(prefix);
"#,
        ),
        ("local.ts", "import './use';"),
        ("inside.ts", "import './use';"),
        ("stable.ts", "import './use';"),
        ("joined.ts", "import './use';"),
        ("wrong.ts", "import './use';"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        for (from, to) in [
            ("start.js", "dep.js"),
            ("dep.js", "start.js"),
            ("use.ts", "dep.js"),
            ("use.ts", "joined.ts"),
        ] {
            resolved(&rows, "IMPORTS", from, to);
            import_marker(&rows, from, to, None);
        }
        import_marker(&rows, "use.ts", "local.ts", Some(("function", 6)));
        import_marker(&rows, "use.ts", "inside.ts", Some(("function", 13)));
        import_marker(&rows, "use.ts", "stable.ts", Some(("function", 15)));
        absent(&rows, "IMPORTS", "use.ts", "wrong.ts");
    }
}

#[test]
fn breakable_script_imports_reject_uncertain_writes() {
    let files = [
        (
            "use.js",
            r#"let a; if (flag) a = './wrong'; import(a);
let b; b = './wrong'; b = choose(); import(b);
let c; c = './wrong'; c += suffix; import(c);
let d; d = './wrong'; if (flag) d = choose(); import(d);
let e; e = './wrong'; function change() { e = choose(); } import(e);
let f; f = './wrong'; const load = () => import(f); f = choose();
let g; g = './wrong'; [g] = values; import(g);
let h; h = './wrong'; h++; import(h);
let i; import(i); i = './wrong';
let j; flag && (j = './wrong'); import(j);
let k; k = './wrong'; k = './right'; import(k); k = choose();
let l; l = './wrong'; for (l of paths) {} import(l);
let m; if (flag) { m = './wrong'; } import(m);
let n; n = './wrong'; ({path: n} = data); import(n);
let p; p = './wrong'; const nested = () => import(p); function update() { p = other; }
function shadow() { let require; require = custom; require('./wrong'); }
"#,
        ),
        ("wrong.js", "import './use';"),
        ("right.js", "import './use';"),
    ];
    for full in [false, true] {
        let rows = snapshot(&files, full);
        absent(&rows, "IMPORTS", "use.js", "wrong.js");
        import_marker(&rows, "use.js", "right.js", None);
    }
}

#[test]
fn breakable_script_loaders_use_parsed_arguments_and_visible_paths() {
    let rows = snapshot(
        &[
            (
                "use.js",
                r#"// const commented = './wrong.js';
const path = './wrong.js';
const later = () => import('./early');
require /* eager */ ('./early.js');
const next = () => require('./other');
require('./other.js' /* eager */);
const load = () => require/* delayed */('./real');
function masked(path) { import(path); import(commented); }
function nested() { const path = './right.js'; return import(path); }
"#,
            ),
            ("wrong.js", "import './use.js'"),
            ("early.js", "import './use.js'"),
            ("other.js", "import './use.js'"),
            ("real.js", "import './use.js'"),
            ("right.js", "import './use.js'"),
        ],
        true,
    );
    absent(&rows, "IMPORTS", "use.js", "wrong.js");
    for to in ["early.js", "other.js"] {
        import_marker(&rows, "use.js", to, None);
    }
    import_marker(&rows, "use.js", "real.js", Some(("function", 7)));
    import_marker(&rows, "use.js", "right.js", Some(("function", 9)));
}
