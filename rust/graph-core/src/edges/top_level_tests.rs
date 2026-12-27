// Calls outside every declaration belong to the file; calls in a named
// test or task block belong to that block's symbol (trail #3480).
use super::*;

fn language(path: &str) -> &'static str {
    match extension(path) {
        "py" => "Python",
        "rb" => "Ruby",
        "ts" => "TypeScript",
        "js" => "JavaScript",
        "zig" => "Zig",
        "zsh" => "Zsh",
        "sh" => "Bash",
        "swift" => "Swift",
        "php" => "PHP",
        "lisp" => "Common Lisp",
        "sol" => "Solidity",
        "ml" => "OCaml",
        "kts" | "kt" => "Kotlin",
        "sc" | "scala" => "Scala",
        "jl" => "Julia",
        "groovy" => "Groovy",
        "rake" => "Ruby",
        _ if path.rsplit('/').next() == Some("Rakefile") => "Ruby",
        _ => "",
    }
}

fn snapshot(files: &[(&str, &str)]) -> (Inventory, Vec<Relation>) {
    let mut inv = Inventory {
        full: true,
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
    (inv, rows)
}

fn calls(rows: &[Relation], from: &str, to: &str) -> bool {
    rows.iter()
        .any(|r| r.kind == "CALLS" && r.from_id == from && r.to_id.ends_with(to))
}

#[test]
fn python_module_selector_at_top_level() {
    let (_, rows) = snapshot(&[
        ("widget.py", "def tally():\n    return 42\n"),
        ("main.py", "import widget\nwidget.tally()\n"),
    ]);
    assert!(
        calls(&rows, "file:main.py", "widget.py:function:tally"),
        "{rows:#?}"
    );
}

fn symbol<'i>(inv: &'i Inventory, id: &str) -> Option<&'i Symbol> {
    inv.files
        .iter()
        .flat_map(|f| &f.symbols)
        .find(|s| s.id == id)
}

const WIDGET_RB: (&str, &str) = (
    "widget.rb",
    "class Widget\n  def self.tally\n    42\n  end\nend\n",
);

#[test]
fn python_module_selector_needs_an_import() {
    // A local object that shares the module's name is not the module.
    let (_, rows) = snapshot(&[
        ("widget.py", "def tally():\n    return 42\n"),
        ("main.py", "widget = object()\nwidget.tally()\n"),
    ]);
    assert!(
        !calls(&rows, "file:main.py", "widget.py:function:tally"),
        "{rows:#?}"
    );
}

#[test]
fn ruby_receiver_call_at_top_level_belongs_to_the_file() {
    let (_, rows) = snapshot(&[
        WIDGET_RB,
        ("toplevel.rb", "Widget.tally\n"),
        // Control: the same call inside a method stays with the method.
        (
            "incontext.rb",
            "class Runner\n  def self.go\n    Widget.tally\n  end\nend\n",
        ),
    ]);
    let edge = rows
        .iter()
        .find(|r| r.from_id == "file:toplevel.rb" && r.to_id.ends_with("method:Widget.tally"))
        .unwrap_or_else(|| panic!("{rows:#?}"));
    assert_eq!(edge.kind, "CALLS");
    assert_eq!(edge.evidence[0].kind, "top_level_call_site", "{edge:?}");
    assert!(calls(
        &rows,
        "local/unit:Ruby:incontext.rb:method:Runner.go",
        "method:Widget.tally"
    ));
    assert!(
        !calls(&rows, "file:incontext.rb", "method:Widget.tally"),
        "{rows:#?}"
    );
}

#[test]
fn rake_task_block_is_a_task_symbol_and_the_caller() {
    let (inv, rows) = snapshot(&[
        WIDGET_RB,
        (
            "blockcall.rb",
            "namespace :ops do\n  task fix: :environment do\n    Widget.tally\n  end\nend\n",
        ),
        ("plain.rb", "task :build do\n  Widget.tally\nend\n"),
    ]);
    let task = symbol(&inv, "local/unit:Ruby:blockcall.rb:task:ops:fix")
        .unwrap_or_else(|| panic!("{:#?}", inv.files));
    assert_eq!((task.start_line, task.end_line), (2, 4));
    assert!(calls(&rows, &task.id, "method:Widget.tally"), "{rows:#?}");
    assert!(
        !calls(&rows, "file:blockcall.rb", "method:Widget.tally"),
        "{rows:#?}"
    );
    assert!(calls(
        &rows,
        "local/unit:Ruby:plain.rb:task:build",
        "method:Widget.tally"
    ));
}

#[test]
fn ruby_block_without_a_literal_name_stays_with_the_file() {
    // An interpolated name and a receiver call are not Rake task blocks.
    let (inv, rows) = snapshot(&[
        WIDGET_RB,
        (
            "dynamic.rb",
            "task \"build-#{ENV['X']}\" do\n  Widget.tally\nend\nRake.task :x do\n  1\nend\n",
        ),
    ]);
    let file = inv.files.iter().find(|f| f.path == "dynamic.rb").unwrap();
    assert!(
        file.symbols.iter().all(|s| s.kind != "task"),
        "{:#?}",
        file.symbols
    );
    assert!(
        calls(&rows, "file:dynamic.rb", "method:Widget.tally"),
        "{rows:#?}"
    );
}

#[test]
fn ruby_declarative_test_block_keeps_dots_in_its_name() {
    let (inv, rows) = snapshot(&[
        WIDGET_RB,
        (
            "widget_test.rb",
            "class WidgetTest\n  test \"tallies 1.5 widgets\" do\n    Widget.tally\n  end\nend\n",
        ),
    ]);
    let test = symbol(
        &inv,
        "local/unit:Ruby:widget_test.rb:test:tallies 1.5 widgets",
    )
    .unwrap_or_else(|| panic!("{:#?}", inv.files));
    assert_eq!(test.name, "tallies 1.5 widgets");
    assert_eq!(
        &*test.container_id,
        "local/unit:Ruby:widget_test.rb:class:WidgetTest"
    );
    assert!(calls(&rows, &test.id, "method:Widget.tally"), "{rows:#?}");
}

#[test]
fn zig_named_test_is_the_caller_and_an_unnamed_test_is_the_file() {
    let (inv, rows) = snapshot(&[
        (
            "named.zig",
            "fn localZig() i32 {\n    return 2;\n}\ntest \"local works\" {\n    _ = localZig();\n}\n",
        ),
        (
            "unnamed.zig",
            "fn other() i32 {\n    return 2;\n}\ntest {\n    _ = other();\n}\n",
        ),
    ]);
    let test = symbol(&inv, "local/unit:Zig:named.zig:test:local works")
        .unwrap_or_else(|| panic!("{:#?}", inv.files));
    assert!(calls(&rows, &test.id, "function:localZig"), "{rows:#?}");
    assert!(
        !calls(&rows, "file:named.zig", "function:localZig"),
        "{rows:#?}"
    );
    assert!(
        calls(&rows, "file:unnamed.zig", "function:other"),
        "{rows:#?}"
    );
    // A test is never a call target.
    let file = inv.files.iter().find(|f| f.path == "unnamed.zig").unwrap();
    assert!(file.symbols.iter().all(|s| s.kind != "test"));
}

#[test]
fn class_static_block_is_a_member_of_its_class() {
    let (inv, rows) = snapshot(&[
        (
            "h.ts",
            "export function mk(): number { return 1; }\nexport function boot(): void {}\n",
        ),
        (
            "c.ts",
            "import { mk, boot } from './h';\nexport class C {\n  x = mk();\n  static { boot(); }\n}\n",
        ),
        ("d.js", "function start() {}\nclass D {\n  static {\n    start();\n  }\n}\n"),
    ]);
    let block = symbol(&inv, "local/unit:TypeScript:c.ts:block:C.static")
        .unwrap_or_else(|| panic!("{:#?}", inv.files));
    assert_eq!(&*block.container_id, "local/unit:TypeScript:c.ts:class:C");
    assert!(calls(&rows, &block.id, "h.ts:function:boot"), "{rows:#?}");
    // Control: the field initializer keeps its own caller.
    assert!(calls(
        &rows,
        "local/unit:TypeScript:c.ts:field:C.x",
        "h.ts:function:mk"
    ));
    assert!(calls(
        &rows,
        "local/unit:JavaScript:d.js:block:D.static",
        "d.js:function:start"
    ));
}

#[test]
fn shell_commands_at_top_level_belong_to_the_file() {
    let (_, rows) = snapshot(&[
        ("lib.zsh", "helper_zsh() {\n  echo 1\n}\n"),
        (
            "main.zsh",
            "local_zsh() { echo 2; }\nlocal_zsh\nhelper_zsh\n",
        ),
    ]);
    assert!(
        calls(&rows, "file:main.zsh", "function:local_zsh"),
        "{rows:#?}"
    );
    assert!(
        calls(&rows, "file:main.zsh", "lib.zsh:function:helper_zsh"),
        "{rows:#?}"
    );
}

#[test]
fn lisp_top_level_forms_call_from_the_file() {
    let (_, rows) = snapshot(&[(
        "main.lisp",
        "(defun local-lisp () 2)\n(defun other () (local-lisp))\n(local-lisp)\n(defvar *x* (other))\n'(local-lisp-data)\n",
    )]);
    let top: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:main.lisp")
        .collect();
    assert!(
        top.iter().any(|r| r.to_id.ends_with("function:local-lisp")),
        "{rows:#?}"
    );
    assert!(
        top.iter().any(|r| r.to_id.ends_with("function:other")),
        "{rows:#?}"
    );
    for r in &top {
        assert_eq!(r.evidence[0].kind, "top_level_call_site", "{r:?}");
        assert!(r.confidence <= 0.8, "{r:?}");
    }
    // Control: the call inside a function stays with the function.
    assert!(calls(
        &rows,
        "local/unit:Common Lisp:main.lisp:function:other",
        "function:local-lisp"
    ));
}

#[test]
fn solidity_file_constant_initializer_belongs_to_the_constant() {
    let (_, rows) = snapshot(&[(
        "C.sol",
        "pragma solidity ^0.8.0;\nfunction free() pure returns (uint) { return 1; }\nuint constant X = free();\ncontract C {\n    uint y = free();\n}\n",
    )]);
    assert!(
        calls(
            &rows,
            "local/unit:Solidity:C.sol:variable:X",
            "function:free"
        ),
        "{rows:#?}"
    );
    // Control: a state variable keeps its own caller.
    assert!(calls(
        &rows,
        "local/unit:Solidity:C.sol:field:C.y",
        "function:free"
    ));
}

#[test]
fn zig_test_names_decode_only_quote_and_backslash_escapes() {
    let (inv, rows) = snapshot(&[(
        "a.zig",
        "fn helper() i32 {\n    return 1;\n}\ntest \"adds \\\"one\\\" ok\" {\n    _ = helper();\n}\ntest \"line\\nbreak\" {\n    _ = helper();\n}\n",
    )]);
    let test = symbol(&inv, "local/unit:Zig:a.zig:test:adds \"one\" ok")
        .unwrap_or_else(|| panic!("{:#?}", inv.files));
    assert!(calls(&rows, &test.id, "function:helper"), "{rows:#?}");
    // A name with another escape is not read: that test's call stays with
    // the file.
    let file = inv.files.iter().find(|f| f.path == "a.zig").unwrap();
    assert_eq!(file.symbols.iter().filter(|s| s.kind == "test").count(), 1);
    assert!(calls(&rows, "file:a.zig", "function:helper"), "{rows:#?}");
}

#[test]
fn ocaml_unit_binding_is_top_level_code() {
    let (inv, rows) = snapshot(&[(
        "a.ml",
        "let helper () = 1\nlet main () = ignore (helper ())\nlet () = main ()\nlet _ = helper ()\n",
    )]);
    let file = inv.files.iter().find(|f| f.path == "a.ml").unwrap();
    let names: Vec<_> = file.symbols.iter().map(|s| s.id.as_str()).collect();
    // No phantom `main` or `_`: the real `main` keeps its plain ID.
    assert_eq!(
        names,
        [
            "local/unit:OCaml:a.ml:function:helper",
            "local/unit:OCaml:a.ml:function:main"
        ]
    );
    assert!(calls(&rows, "file:a.ml", "function:main"), "{rows:#?}");
    assert!(calls(&rows, "file:a.ml", "function:helper"), "{rows:#?}");
    // Control: the call inside main stays with main.
    assert!(calls(
        &rows,
        "local/unit:OCaml:a.ml:function:main",
        "function:helper"
    ));
}

#[test]
fn class_static_block_is_never_a_call_target() {
    // A member named `static`, inherited or declared, keeps its ID and stays
    // the target of `X.static()`; the block is only a caller.
    let (inv, rows) = snapshot(&[(
        "e.js",
        "function start() {}\nclass Base { static static() { return 1; } }\nclass E extends Base {\n  static { start(); }\n}\nclass F {\n  static() { return 2; }\n  static { start(); }\n}\nfunction run() { E.static(); }\n",
    )]);
    assert!(symbol(&inv, "local/unit:JavaScript:e.js:method:F.static").is_some());
    assert!(symbol(&inv, "local/unit:JavaScript:e.js:block:F.static").is_some());
    assert!(
        calls(
            &rows,
            "local/unit:JavaScript:e.js:block:E.static",
            "function:start"
        ),
        "{rows:#?}"
    );
    assert!(
        !rows
            .iter()
            .any(|r| r.kind == "CALLS" && r.to_id.contains(":block:")),
        "{rows:#?}"
    );
}

#[test]
fn javascript_top_level_keeps_its_scope_rules() {
    // A callback parameter shadows the namespace import. The file's own
    // top-level scan decides (TestVueSpecCoverage replays it end to end);
    // the receiver pass adds nothing.
    let (_, rows) = snapshot(&[
        ("models.ts", "export function used() {}\nexport function unused() {}\n"),
        (
            "a.spec.ts",
            "import * as models from './models'\nmodels.used()\nit('x', (models) => models.unused())\n",
        ),
    ]);
    assert!(
        !calls(&rows, "file:a.spec.ts", "function:unused"),
        "{rows:#?}"
    );
}

#[test]
fn lisp_definition_forms_are_not_top_level_calls() {
    // Slot and type lists in a definition the scanner does not declare are
    // data, not calls; a global's initial value is a call.
    let (_, rows) = snapshot(&[(
        "defs.lisp",
        "(defun msg (c) c)\n(defun make () 1)\n(define-condition oops (error) ((msg :reader msg)))\n(deftype small () '(integer 0 9))\n(declaim (inline msg))\n(defparameter *made* (make))\n",
    )]);
    let top: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:defs.lisp")
        .map(|r| r.to_id.as_str())
        .collect();
    assert_eq!(
        top,
        ["local/unit:Common Lisp:defs.lisp:function:make"],
        "{rows:#?}"
    );
}

#[test]
fn block_named_like_its_callee_still_calls_it() {
    // A test or task is never the target, so a same-named call is not
    // recursion.
    let (_, rows) = snapshot(&[
        (
            "a.zig",
            "fn helper() i32 {\n    return 1;\n}\ntest \"helper\" {\n    _ = helper();\n}\n",
        ),
        (
            "tasks.rb",
            "def build\n  1\nend\ntask :build do\n  build()\nend\n",
        ),
    ]);
    assert!(
        calls(&rows, "local/unit:Zig:a.zig:test:helper", "function:helper"),
        "{rows:#?}"
    );
    assert!(
        calls(
            &rows,
            "local/unit:Ruby:tasks.rb:task:build",
            "function:build"
        ),
        "{rows:#?}"
    );
}

#[test]
fn php_top_level_receiver_never_uses_the_wrong_namespace() {
    // The `use` in force at the call is not known to a whole-file caller,
    // so the global class is not guessed.
    let (_, rows) = snapshot(&[
        (
            "Widget.php",
            "<?php\nclass Widget { public static function run() {} }\n",
        ),
        (
            "Other.php",
            "<?php\nnamespace Other;\nclass Widget { public static function run() {} }\n",
        ),
        (
            "main.php",
            "<?php\nnamespace App;\nuse Other\\Widget;\nWidget::run();\n",
        ),
    ]);
    assert!(
        !calls(&rows, "file:main.php", "Widget.php:method:Widget.run"),
        "{rows:#?}"
    );
}

#[test]
fn lisp_top_level_call_resolves_in_the_current_package() {
    let (_, rows) = snapshot(&[
        ("app.lisp", "(in-package :app)\n(defun main () 1)\n"),
        ("other.lisp", "(in-package :other)\n(defun main () 2)\n"),
        (
            "run.lisp",
            "(in-package :app)\n(defun default-config (&optional e) e)\n(defun deferred-init (a) a)\n(main)\n(default-config)\n(deferred-init *app*)\n",
        ),
    ]);
    let top: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:run.lisp")
        .map(|r| r.to_id.as_str())
        .collect();
    assert!(
        top.iter()
            .any(|t| t.ends_with("app.lisp:function:app.main")),
        "{rows:#?}"
    );
    assert!(!top.iter().any(|t| t.contains("other.lisp")), "{rows:#?}");
    // A name that merely starts with `def` is an ordinary call.
    assert!(
        top.iter().any(|t| t.ends_with("default-config")),
        "{rows:#?}"
    );
    // So is one with a symbol argument: no list follows the name.
    assert!(
        top.iter().any(|t| t.ends_with("deferred-init")),
        "{rows:#?}"
    );
}

#[test]
fn one_line_block_leaves_the_rest_of_its_line_to_the_file() {
    let (_, rows) = snapshot(&[(
        "inline.rb",
        "def helper\n  1\nend\ntask :x do end; helper()\n",
    )]);
    assert!(
        calls(&rows, "file:inline.rb", "function:helper"),
        "{rows:#?}"
    );
    assert!(
        !calls(&rows, "local/unit:Ruby:inline.rb:task:x", "function:helper"),
        "{rows:#?}"
    );
}

#[test]
fn lisp_binding_forms_and_unknown_definers_give_no_file_calls() {
    // A local macro shadows the global function, and an unknown definer's
    // lists may be options: no edge rather than a guess.
    let (_, rows) = snapshot(&[(
        "wrap.lisp",
        "(defun helper (x) x)\n(defun msg (c) c)\n(macrolet ((helper (x) x)) (helper 1))\n(deftest checks ((msg :reader msg)))\n(helper 2)\n",
    )]);
    let top: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:wrap.lisp")
        .map(|r| (r.to_id.as_str(), r.evidence[0].detail.as_str()))
        .collect();
    // Control: the plain top-level call still counts, once.
    assert_eq!(
        top,
        [("local/unit:Common Lisp:wrap.lisp:function:helper", "helper")],
        "{rows:#?}"
    );
    assert!(!rows
        .iter()
        .any(|r| r.from_id == "file:wrap.lisp" && r.to_id.ends_with("function:msg")));
}

#[test]
fn rake_prerequisite_arguments_run_with_the_file() {
    let (_, rows) = snapshot(&[(
        "deps.rb",
        "def deps\n  []\nend\ndef helper\n  1\nend\ntask build: deps() do\n  helper()\nend\n",
    )]);
    assert!(calls(&rows, "file:deps.rb", "function:deps"), "{rows:#?}");
    assert!(
        calls(
            &rows,
            "local/unit:Ruby:deps.rb:task:build",
            "function:helper"
        ),
        "{rows:#?}"
    );
    assert!(
        !calls(&rows, "local/unit:Ruby:deps.rb:task:build", "function:deps"),
        "{rows:#?}"
    );
}

#[test]
fn ocaml_top_level_call_sees_only_earlier_bindings() {
    let (_, rows) = snapshot(&[
        ("other.ml", "let helper () = 1\n"),
        (
            "main.ml",
            "open Other\nlet () = ignore (helper ())\nlet helper () = 2\n",
        ),
        (
            "after.ml",
            "open Other\nlet helper () = 2\nlet () = ignore (helper ())\n",
        ),
    ]);
    assert!(
        calls(&rows, "file:main.ml", "other.ml:function:helper"),
        "{rows:#?}"
    );
    assert!(
        !calls(&rows, "file:main.ml", "main.ml:function:helper"),
        "{rows:#?}"
    );
    // Control: once the local binding precedes the call, it shadows.
    assert!(
        calls(&rows, "file:after.ml", "after.ml:function:helper"),
        "{rows:#?}"
    );
    assert!(
        !calls(&rows, "file:after.ml", "other.ml:function:helper"),
        "{rows:#?}"
    );
}

#[test]
fn ocaml_top_level_body_respects_local_bindings() {
    let (_, rows) = snapshot(&[
        (
            "shadow.ml",
            "let helper x = x
let () = let helper y = y + 1 in ignore (helper 2)
",
        ),
        (
            "plain.ml",
            "let helper x = x
let () = ignore (helper 2)
",
        ),
        (
            "wild.ml",
            "let helper x = x
let _ = List.map (fun helper -> helper 3) []
let _ = helper 4
",
        ),
    ]);
    // A local binding in a `let () =` body shadows the outer function.
    assert!(
        !calls(&rows, "file:shadow.ml", "shadow.ml:function:helper"),
        "{rows:#?}"
    );
    // Control: the unshadowed call reaches it from the file.
    assert!(
        calls(&rows, "file:plain.ml", "plain.ml:function:helper"),
        "{rows:#?}"
    );
    // In `let _ =` bodies, only the call outside the parameter's scope does.
    let wild: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:wild.ml")
        .collect();
    assert_eq!(wild.len(), 1, "{rows:#?}");
    assert!(
        wild[0].to_id.ends_with("wild.ml:function:helper"),
        "{rows:#?}"
    );
}

// The calls from the file of one OCaml file, by target name.
fn ocaml_file_calls(files: &[(&str, &str)], path: &str) -> Vec<String> {
    let (_, rows) = snapshot(files);
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == format!("file:{path}"))
        .map(|r| r.to_id.rsplit(':').next().unwrap().to_owned())
        .collect();
    out.sort();
    out
}

const OCAML_LIB: (&str, &str) = (
    "lib.ml",
    "let run x = x\nlet config () = 1\nlet helper () = 2\nlet start x = x\n",
);

#[test]
fn ocaml_top_level_items_span_lines() {
    // Applications split over lines, a pipeline, a begin ... end body, a
    // comment between lines and CRLF endings: each item is one syntax node.
    let cases = [
        "open Lib\nlet () =\n  run\n    (config ())\n",
        "open Lib\nlet () =\n  config ()\n  |> run\n  |> ignore\n",
        "open Lib\nlet () =\n  begin\n    ignore (helper ());\n    ignore (start 1)\n  end\n",
        "open Lib\nlet () =\n  run\n    (* the settings *)\n    (config ())\n",
        "open Lib\r\nlet () =\r\n  run\r\n    (config ())\r\n",
    ];
    let want = [
        vec!["lib.run", "lib.config"],
        vec!["lib.run", "lib.config"],
        vec!["lib.helper", "lib.start"],
        vec!["lib.run", "lib.config"],
        vec!["lib.run", "lib.config"],
    ];
    for (text, want) in cases.iter().zip(want) {
        let got = ocaml_file_calls(&[OCAML_LIB, ("main.ml", text)], "main.ml");
        for name in want {
            let short = name.rsplit('.').next().unwrap();
            assert!(
                got.iter().any(|g| g.ends_with(short)),
                "{text:?}: {got:?} lacks {short}"
            );
        }
    }
}

#[test]
fn ocaml_top_level_reads_nothing_from_a_broken_tree() {
    // Control first: the same call in a well-formed file is found.
    let good = ocaml_file_calls(
        &[
            OCAML_LIB,
            ("ok.ml", "open Lib\nlet () = ignore (helper ())\n"),
        ],
        "ok.ml",
    );
    assert!(good.iter().any(|g| g.ends_with("helper")), "{good:?}");
    // A syntax error anywhere leaves the file's top level unread.
    let broken = ocaml_file_calls(
        &[
            OCAML_LIB,
            (
                "bad.ml",
                "open Lib\nlet () = ignore (helper ())\nlet x = (\n",
            ),
        ],
        "bad.ml",
    );
    assert!(broken.is_empty(), "{broken:?}");
}

#[test]
fn ocaml_comment_mentions_are_not_calls() {
    let got = ocaml_file_calls(
        &[
            OCAML_LIB,
            (
                "c.ml",
                "open Lib\n(* run (config ()) *)\nlet () = ignore (helper ())\n",
            ),
        ],
        "c.ml",
    );
    assert!(got.iter().any(|g| g.ends_with("helper")), "{got:?}");
    assert!(
        !got.iter()
            .any(|g| g.ends_with("run") || g.ends_with("config")),
        "{got:?}"
    );
}

// The targets the file calls, by their last ID segment.
fn file_targets(rows: &[Relation], path: &str) -> Vec<String> {
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == format!("file:{path}"))
        .map(|r| r.to_id.rsplit(':').next().unwrap().to_owned())
        .collect();
    out.sort();
    out.dedup();
    out
}

fn widget_methods(def: &str) -> String {
    (1..=8)
        .map(|i| def.replace("NN", &format!("{i:02}")))
        .collect()
}

// m01 in an interpolation is a call and m02 a plain call (the control); in
// Ruby m07 is called with `&.`. m03, m04, m05, m06 and m08 sit in a string,
// regular expression, %q or comment.
#[test]
fn top_level_receiver_calls_come_from_the_tree() {
    let ruby = widget_methods("  def self.mNN; end\n");
    let kotlin = widget_methods("    fun mNN() {}\n");
    let scala = widget_methods("  def mNN(): Unit = ()\n");
    let julia = widget_methods("mNN() = 1\n");
    let cases: Vec<(Vec<(&str, String)>, &str)> = vec![
        (
            vec![
                ("w.rb", format!("class Widget\n{ruby}end\n")),
                (
                    "main.rb",
                    "x = /Widget.m05()/\r\ny = %q(Widget.m08())\n\t\"#{Widget.m01}\"\n# Widget.m04()\nWidget.m02\nWidget&.m07\n".into(),
                ),
            ],
            "main.rb",
        ),
        (
            vec![
                ("W.kt", format!("object Widget {{\n{kotlin}}}\n")),
                (
                    "main.kts",
                    "val s = \"\"\"Widget.m03()\"\"\"\nval t = \"${Widget.m01()}\"\n// Widget.m04()\nWidget.m02()\n".into(),
                ),
            ],
            "main.kts",
        ),
        (
            vec![
                ("W.scala", format!("object Widget {{\n{scala}}}\n")),
                (
                    "main.sc",
                    "val s = \"\"\"Widget.m03()\"\"\"\nval t = s\"${Widget.m01()}\"\n/* Widget.m04() */\nWidget.m02()\n".into(),
                ),
            ],
            "main.sc",
        ),
        (
            vec![
                ("w.jl", format!("module Widget\n{julia}end\n")),
                (
                    "main.jl",
                    "s = \"\"\"Widget.m03()\"\"\"\nt = \"$(Widget.m01())\"\nd = 1 # Widget.m04()\n#= Widget.m06() =#\nWidget.m02()\n".into(),
                ),
            ],
            "main.jl",
        ),
    ];
    for (files, main) in cases {
        let refs: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        let (_, rows) = snapshot(&refs);
        let got = file_targets(&rows, main);
        assert!(got.iter().any(|t| t.ends_with("m01")), "{main}: {got:?}");
        assert!(got.iter().any(|t| t.ends_with("m02")), "{main}: {got:?}");
        if main == "main.rb" {
            assert!(got.iter().any(|t| t.ends_with("m07")), "{main}: {got:?}");
        }
        for none in ["m03", "m04", "m05", "m06", "m08"] {
            assert!(
                !got.iter().any(|t| t.ends_with(none)),
                "{main} {none}: {got:?}"
            );
        }
    }
}

#[test]
fn python_and_swift_top_level_receivers_from_the_tree() {
    let (_, rows) = snapshot(&[
        (
            "widget.py",
            "def m01():\n    pass\ndef m02():\n    pass\ndef m03():\n    pass\n",
        ),
        (
            "main.py",
            "import widget\nprint(f\"{widget.m01()}\")\nwidget.m02()\ns = \"widget.m03()\"\n",
        ),
        (
            "Widget.swift",
            "struct Widget { static func m01() -> Int { 1 }\n static func m02() -> Int { 2 }\n static func m03() -> Int { 3 } }\nstruct Box<T> { static func make() -> Int { 0 } }\n",
        ),
        (
            "main.swift",
            "print(\"\\(Widget.m01())\")\nWidget.m02()\nlet s = \"Widget.m03()\"\nBox<Int>.make()\n",
        ),
    ]);
    let py = file_targets(&rows, "main.py");
    assert!(
        py.iter().any(|t| t == "m01") && py.iter().any(|t| t == "m02"),
        "{py:?}"
    );
    assert!(!py.iter().any(|t| t == "m03"), "{py:?}");
    let swift = file_targets(&rows, "main.swift");
    for want in ["Widget.m01", "Widget.m02"] {
        assert!(swift.iter().any(|t| t == want), "{want}: {swift:?}");
    }
    assert!(!swift.iter().any(|t| t == "Widget.m03"), "{swift:?}");
    // The grammar reads `Box<Int>.make()` as two comparisons; that exact
    // shape is a call on the generic type.
    assert!(swift.iter().any(|t| t == "Box.make"), "{swift:?}");
}

#[test]
fn top_level_receiver_prefers_the_local_type() {
    let (_, rows) = snapshot(&[
        (
            "Other.swift",
            "struct Widget { static func spin() -> Int { 1 } }\n",
        ),
        (
            "main.swift",
            "struct Widget { static func spin() -> Int { 2 } }\nWidget.spin()\n",
        ),
    ]);
    let ids: Vec<_> = rows
        .iter()
        .filter(|r| r.from_id == "file:main.swift" && r.kind == "CALLS")
        .map(|r| r.to_id.as_str())
        .collect();
    assert!(
        ids.iter()
            .any(|t| t.contains("main.swift:method:Widget.spin")),
        "{ids:?}"
    );
    assert!(!ids.iter().any(|t| t.contains("Other.swift")), "{ids:?}");
}

#[test]
fn php_top_level_receivers_use_the_scope_at_the_call() {
    let (_, rows) = snapshot(&[
        (
            "Widget.php",
            "<?php\nclass Widget { public static function tally() {} public function run() {} }\n",
        ),
        (
            "Gadget.php",
            "<?php\nclass Gadget { public static function spin() {} }\n",
        ),
        (
            "AppGadget.php",
            "<?php\nnamespace App;\nclass Gadget { public static function spin() {} }\n",
        ),
        (
            "main.php",
            "<?php\nWidget::tally();\n$w = new Widget();\n$w->run();\necho \"Widget::nope()\";\n",
        ),
        (
            "app.php",
            "<?php\nnamespace App;\nuse App\\Gadget;\nGadget::spin();\n",
        ),
    ]);
    let main = file_targets(&rows, "main.php");
    assert!(main.iter().any(|t| t == "Widget.tally"), "{main:?}");
    assert!(main.iter().any(|t| t == "Widget.run"), "{main:?}");
    let app: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS" && r.from_id == "file:app.php")
        .map(|r| r.to_id.as_str())
        .collect();
    assert!(app.iter().any(|t| t.contains("AppGadget.php")), "{rows:#?}");
    assert!(!app.iter().any(|t| t.contains(":Gadget.php")), "{app:?}");
}

#[test]
fn lisp_function_designator_at_top_level_is_a_reference() {
    let (_, rows) = snapshot(&[(
        "m.lisp",
        "(defun qb (x) x)\n(defun qc (x) x)\n(defun qd (x) x)\n(mapcar #'qb (list 1 2))\n(print '(#'qc))\n#| (qd) #'qd |#\n",
    )]);
    let got = file_targets(&rows, "m.lisp");
    assert!(got.iter().any(|t| t == "qb"), "{got:?}");
    assert!(!got.iter().any(|t| t == "qc" || t == "qd"), "{got:?}");
}

#[test]
fn rakefile_and_rake_files_have_task_symbols() {
    for path in ["Rakefile", "lib/tasks/ops.rake"] {
        let (inv, rows) = snapshot(&[
            WIDGET_RB,
            (
                path,
                "namespace :ops do\n  task :fix do\n    Widget.tally\n  end\nend\n",
            ),
        ]);
        let id = format!("local/unit:Ruby:{path}:task:ops:fix");
        assert!(symbol(&inv, &id).is_some(), "{path}: {:#?}", inv.files);
        assert!(
            calls(&rows, &id, "method:Widget.tally"),
            "{path}: {rows:#?}"
        );
    }
}

#[test]
fn top_level_statement_with_a_syntax_error_gives_no_receiver_edge() {
    let (_, rows) = snapshot(&[
        (
            "w.rb",
            "class Widget\n  def self.ok; end\n  def self.bad; end\nend\n",
        ),
        ("good.rb", "Widget.ok\n"),
        ("bad.rb", "Widget.ok\nif (Widget.bad(\n"),
    ]);
    // Control: the well-formed file gives the edge.
    assert!(calls(&rows, "file:good.rb", "Widget.ok"), "{rows:#?}");
    // The statement the parser could not read is not guessed at.
    assert!(!calls(&rows, "file:bad.rb", "Widget.bad"), "{rows:#?}");
}

#[test]
fn php_receiver_survives_later_imports() {
    let (_, rows) = snapshot(&[
        (
            "vendor.php",
            r"<?php namespace Vendor; class Client { function send() {} } class Other {}",
        ),
        (
            "local.php",
            r"<?php namespace App; class Client { function send() {} }",
        ),
        (
            "main.php",
            r"<?php
use Vendor\Client;
$client = new Client();
use Vendor\Other;
$client->send();",
        ),
        (
            "alias.php",
            r"<?php
use Vendor\Client as Service;
$outbox = new Service;
use Vendor\Other;
$outbox->send();",
        ),
        (
            "app.php",
            r"<?php
namespace App {
    $before = new Client();
    use Vendor\Client;
    $after = new Client();
    use Vendor\Other;
    $before->send();
    $after?->send();
}",
        ),
        (
            "late.php",
            r"<?php
namespace App;
$client = new Client();
use Vendor\Client;
$client->send();",
        ),
    ]);
    assert_eq!(file_targets(&rows, "main.php"), ["Vendor.Client.send"]);
    assert_eq!(file_targets(&rows, "alias.php"), ["Vendor.Client.send"]);
    assert_eq!(file_targets(&rows, "late.php"), ["App.Client.send"]);
    assert_eq!(
        file_targets(&rows, "app.php"),
        ["App.Client.send", "Vendor.Client.send"]
    );
}

#[test]
fn php_imports_do_not_rebind_unknown_or_overwritten_receivers() {
    let (_, rows) = snapshot(&[
        (
            "vendor.php",
            r"<?php namespace Vendor; class Client { function send() {} } class Other {}",
        ),
        (
            "main.php",
            r"<?php
namespace A;
$late = new Client();
use Vendor\Client;
$late->send();
$overwritten = new Client();
$overwritten = unknown();
$removed = new Client();
unset($removed);
$maybe = new Client();
if ($flag) { $maybe = unknown(); }
$outside = new Client();
use Vendor\Other;
$overwritten->send();
$removed->send();
$maybe->send();
namespace B;
use Vendor\Client;
$outside->send();",
        ),
    ]);
    assert!(file_targets(&rows, "main.php").is_empty(), "{rows:#?}");
}

fn php_send_targets(rows: &[Relation], path: &str) -> Vec<String> {
    file_targets(rows, path)
        .into_iter()
        .filter(|name| name.ends_with(".send"))
        .collect()
}

#[test]
fn php_factory_receivers_use_the_last_write_and_the_declared_return_scope() {
    let (_, rows) = snapshot(&[
        (
            "types.php",
            r"<?php
namespace A; class Client { function send() {} }
namespace B; class Other { function send() {} }
namespace Factory; use B\Other as Client;
function create(): Client { return new Client(); }",
        ),
        (
            "same.php",
            r"<?php
use A\Client; $c = new Client(); use B\Other;
$c = build(); $c->send();
function build(): Client { return new Client(); }",
        ),
        (
            "different.php",
            r"<?php
use A\Client; $c = new Client(); use B\Other;
$c = change(); $c->send();
function change(): Other { return new Other(); }",
        ),
        (
            "import.php",
            r"<?php
namespace App;
use A\Client; use function Factory\create as build;
$c = build(); use B\Other; $c->send();",
        ),
        (
            "prefix.php",
            r"<?php
namespace App;
use Factory as Maker;
$c = Maker\create(); $c->send();",
        ),
        (
            "times.php",
            r"<?php
use A\Client;
$c = new Client(); $c->send();
$c = change(); $c->send();
$c = unknown(); $c->send();",
        ),
    ]);
    let sends = |path| php_send_targets(&rows, path);
    assert_eq!(sends("same.php"), ["A.Client.send"]);
    assert_eq!(sends("different.php"), ["B.Other.send"]);
    assert_eq!(sends("import.php"), ["B.Other.send"]);
    assert_eq!(sends("prefix.php"), ["B.Other.send"]);
    assert_eq!(sends("times.php"), ["A.Client.send", "B.Other.send"]);
}

#[test]
fn php_top_level_writes_reach_calls_in_their_block() {
    let types = r"<?php
namespace Real; class Client { function send() {} } class Db { function connect() {} }
namespace Other; class Client { function send() {} } class Db { function connect() {} }";
    for (body, target) in [
        (
            "if ($x) { $c = new Client(); $c->send(); }",
            Some("Real.Client.send"),
        ),
        (
            "try { $db = new Db(); $db->connect(); } catch (Exception $e) {}",
            Some("Real.Db.connect"),
        ),
        (
            "foreach ($xs as $x) { $c = new Client(); $c->send(); }",
            Some("Real.Client.send"),
        ),
        (
            "if ($x): $c = new Client(); if ($y) { $c->send(); } endif;",
            Some("Real.Client.send"),
        ),
        (
            "$c = new Client(); if ($x) { $c = unknown(); } else { $c->send(); }",
            Some("Real.Client.send"),
        ),
        ("if ($x) { $c = new Client(); } $c->send();", None),
        (
            "$c = new Client(); foreach ($xs as $x) { $c->send(); $c = unknown(); }",
            None,
        ),
        (
            "$c = new Client(); while ($x) { $c->send(); while ($y) { $c = unknown(); } }",
            None,
        ),
        (
            "$c = new Client(); foreach ($xs as $x) { $c->send(); $other = unknown(); }",
            Some("Real.Client.send"),
        ),
        (
            "$c = new Client(); foreach ($c->send() as $x) { $c = unknown(); }",
            Some("Real.Client.send"),
        ),
        ("if ($x) { $c = new Client(); } else { $c->send(); }", None),
        (
            "try { $c = new Client(); } catch (Exception $e) {} $c->send();",
            None,
        ),
        (
            "foreach ($xs as $x) { $c = new Client(); } $c->send();",
            None,
        ),
        (
            "if ($x) { $c = new Client(); if ($y) { $c = unknown(); } $c->send(); }",
            None,
        ),
        ("if ($x) { $y && ($c = new Client()); $c->send(); }", None),
        ("if ($x) { $c->send(); $c = new Client(); }", None),
    ] {
        let main = format!(r"<?php use Real\Client; use Real\Db; {body}");
        let (_, rows) = snapshot(&[("types.php", types), ("main.php", &main)]);
        assert_eq!(
            file_targets(&rows, "main.php"),
            target.into_iter().collect::<Vec<_>>(),
            "{body}"
        );
    }
}

#[test]
fn php_top_level_factories_require_one_attached_return_type() {
    for (declaration, expected) in [
        ("function build(): ?Client {}", true),
        ("function build(): Client|null {}", true),
        ("function build(): null|Client {}", true),
        ("/** @return Client */ function build() {}", true),
        ("/** @return Client|null */ function build() {}", true),
        ("/** @return Client | Other */ function build() {}", false),
        (
            "/**\n * @return Client result\n */ function build() {}",
            true,
        ),
        (r"/** @return \Real\Client */ function build() {}", true),
        (r"/** @return \\Real\Client */ function build() {}", false),
        (
            r"/** @return \Other\Client */ function build(): ?Client {}",
            true,
        ),
        ("/** @return Client */ function build(): mixed {}", false),
        (r"function build(): Client|\Other\Client {}", false),
        (
            r"/** @return Client|\Other\Client */ function build() {}",
            false,
        ),
        ("/** @return Client[] */ function build() {}", false),
        (
            "/** @return Client\n * @return Client */ function build() {}",
            false,
        ),
        ("/* @return Client */ function build() {}", false),
        (
            "/** @return Client */ function unrelated() {} function build() {}",
            false,
        ),
        (
            "$text = '/** @return Client */'; function build() {}",
            false,
        ),
    ] {
        let factory = format!(r"<?php namespace Maker; use Real\Client; {declaration}");
        let (_, rows) = snapshot(&[
            (
                "types.php",
                r"<?php namespace Real; class Client { function send() {} }
                namespace Other; class Client { function send() {} }",
            ),
            ("factory.php", &factory),
            (
                "main.php",
                r"<?php namespace App; use Other\Client; use function Maker\build;
                $c = build(); $c->send();",
            ),
        ]);
        let sends = php_send_targets(&rows, "main.php");
        assert_eq!(
            sends,
            if expected {
                vec!["Real.Client.send"]
            } else {
                vec![]
            },
            "{declaration}"
        );
    }
}

#[test]
fn php_guarded_factories_require_a_matching_unique_declaration() {
    let check = "!function_exists('build')";
    let shadow = r"use function Other\check as function_exists;";
    let call = "$c = build(); $c->send();";
    for (guard, prefix, duplicate, expected) in [
        (r#"!function_exists("build")"#, "", false, true),
        (check, "", false, true),
        ("!function_exists('other')", "", false, false),
        ("!function_exists($name)", "", false, false),
        ("$flag", "", false, false),
        (check, call, false, false),
        (check, "", true, false),
        (check, shadow, false, false),
        (r"!\function_exists('build')", shadow, false, true),
    ] {
        let after = if prefix == call { "" } else { call };
        let main = format!("<?php class Client {{ function send() {{}} }}
            {prefix} if ({guard}) {{ function build(): Client {{ return new Client(); }} }} {after}");
        let duplicate = if duplicate {
            r"function build(): \Other\Client {}"
        } else {
            ""
        };
        let other = format!("<?php namespace {{ {duplicate} }} namespace Other {{ class Client {{ function send() {{}} }} }}");
        let (_, rows) = snapshot(&[("main.php", &main), ("other.php", &other)]);
        let sends = php_send_targets(&rows, "main.php");
        let want = expected.then_some("Client.send");
        assert_eq!(
            sends,
            want.into_iter().collect::<Vec<_>>(),
            "{main} {duplicate}"
        );
    }
}

#[test]
fn php_bare_factory_falls_back_to_a_global_declaration() {
    let (_, rows) = snapshot(&[(
        "main.php",
        r"<?php
namespace {
    class Client { function send() {} }
    function build(): Client { return new Client(); }
}
namespace App { $c = build(); $c->send(); }",
    )]);
    assert_eq!(php_send_targets(&rows, "main.php"), ["Client.send"]);
}

#[test]
fn php_global_factory_fallback_respects_qualification_and_imports_at_the_write() {
    let (_, rows) = snapshot(&[
        (
            "global.php",
            r"<?php class Client { function send() {} } function build(): Client {}",
        ),
        (
            "vendor.php",
            r"<?php namespace Vendor; class Client { function send() {} }
            function create(): Client {}",
        ),
        (
            "bare.php",
            r"<?php namespace App\Ui; use Vendor\Client; $c = BuIlD(); $c->send();",
        ),
        (
            "type.php",
            r"<?php namespace App\Ui; use Vendor\Client as Build; $c = build(); $c->send();",
        ),
        (
            "late.php",
            r"<?php namespace App\Ui; $c = build(); use function Vendor\create as build; $c->send();",
        ),
        (
            "alias.php",
            r"<?php namespace App\Ui; use function Vendor\create as build; $c = build(); $c->send();",
        ),
        (
            "missing.php",
            r"<?php namespace App\Ui; use function Missing\build; $c = build(); $c->send();",
        ),
        (
            "relative.php",
            r"<?php namespace App\Ui; $c = namespace\build(); $c->send();",
        ),
        (
            "qualified.php",
            r"<?php namespace App\Ui; $c = Vendor\create(); $c->send();",
        ),
    ]);
    for path in ["bare.php", "type.php", "late.php"] {
        assert_eq!(php_send_targets(&rows, path), ["Client.send"], "{path}");
    }
    assert_eq!(php_send_targets(&rows, "alias.php"), ["Vendor.Client.send"]);
    for path in ["missing.php", "relative.php", "qualified.php"] {
        assert!(php_send_targets(&rows, path).is_empty(), "{path} {rows:?}");
    }
}

#[test]
fn php_local_factory_shadows_global_even_when_its_owner_is_unknown() {
    let global = r"<?php class Client { function send() {} } function build(): Client {}";
    let local =
        r"<?php namespace App\Ui; class Client { function send() {} } function BUILD(): Client {}";
    let call = r"<?php namespace App\Ui; $c = build(); $c->send();";
    let (_, rows) = snapshot(&[
        ("global.php", global),
        ("local.php", local),
        ("bare.php", call),
        (
            "absolute.php",
            r"<?php namespace App\Ui; $c = \build(); $c->send();",
        ),
    ]);
    assert_eq!(php_send_targets(&rows, "bare.php"), ["App.Ui.Client.send"]);
    assert_eq!(php_send_targets(&rows, "absolute.php"), ["Client.send"]);

    for (first, second) in [
        (
            local,
            r"<?php namespace App\Ui; function build(): \Client {}",
        ),
        ("", r"<?php namespace App\Ui; function build() {}"),
        (
            "",
            r"<?php namespace App\Ui; if ($flag) { function build(): \Client {} }",
        ),
        ("", r"<?php function BUILD(): Client {}"),
    ] {
        let (_, rows) = snapshot(&[
            ("global.php", global),
            ("first.php", first),
            ("second.php", second),
            ("bare.php", call),
        ]);
        assert!(
            php_send_targets(&rows, "bare.php").is_empty(),
            "{second} {rows:?}"
        );
    }
}

#[test]
fn php_absolute_factories_bypass_conflicting_namespace_imports() {
    let (_, rows) = snapshot(&[
        (
            "factories.php",
            r"<?php
namespace Factory; class Client { function send() {} } function create(): Client {}
namespace Other\Factory; class Client { function send() {} } function create(): Client {}
namespace App\Factory; class Client { function send() {} } function create(): Client {}",
        ),
        (
            "absolute.php",
            r"<?php namespace App; use Other\Factory; $c = \Factory\create(); $c->send();",
        ),
        (
            "relative.php",
            r"<?php namespace App; use Other\Factory; $c = Factory\create(); $c->send();",
        ),
        (
            "local.php",
            r"<?php namespace App; $c = Factory\create(); $c->send();",
        ),
    ]);
    for (path, target) in [
        ("absolute.php", "Factory.Client.send"),
        ("relative.php", "Other.Factory.Client.send"),
        ("local.php", "App.Factory.Client.send"),
    ] {
        let sends = php_send_targets(&rows, path);
        assert_eq!(sends, [target], "{path}");
    }
}

#[test]
fn php_top_level_factory_cannot_supply_an_earlier_or_invalidated_owner() {
    for prior in ["", "$c = new Client();"] {
        for body in [
            "$c = build(); $c = unknown(); $c->send();",
            "$c = unknown(); $c->send(); $c = build();",
            "$c = untyped(); $c->send();",
            "$c = ambiguous(); $c->send();",
            "$c = build(); unset($c); $c->send();",
            "$c = build(); if ($flag) { $c = build(); } $c->send();",
            "$c = build(); $c ??= unknown(); $c->send();",
            "$c = build(); $c =& $other; $c->send();",
            "$c = build(); $c++; $c->send();",
            "$c = build(); try {} catch (Other $c) {} $c->send();",
        ] {
            let main = format!(
                r"<?php
use A\Client; {prior} use B\Other;
{body}
function build(): Client {{ return new Client(); }}
function untyped() {{ return new Client(); }}
function ambiguous(): Client {{ return new Client(); }}"
            );
            let (_, rows) = snapshot(&[
                (
                    "types.php",
                    r"<?php
namespace A; class Client { function send() {} }
namespace B; class Other { function send() {} }",
                ),
                (
                    "duplicate.php",
                    r"<?php function ambiguous(): \B\Other { return new \B\Other(); }",
                ),
                ("main.php", &main),
            ]);
            assert!(
                !file_targets(&rows, "main.php")
                    .iter()
                    .any(|n| n.ends_with(".send")),
                "{main} {rows:?}"
            );
        }
    }
}

#[test]
fn php_write_targets_invalidate_only_the_written_receivers() {
    for (write, expected) in [
        ("foreach ([new Other()] as $c) {}", None),
        ("foreach ($items as $c => &$value) {}", None),
        ("foreach ($items as [$c]) {}", None),
        ("[$c] = [new Other()];", None),
        ("list($c) = [new Other()];", None),
        ("[$key => [$c]] = $items;", None),
        ("$a = $c = unknown();", None),
        ("$a = maybe($c = unknown());", None),
        ("$a = $c = build();", Some("B.Other.send")),
        ("$a = $c = new Other();", Some("B.Other.send")),
        ("$a = ($c = new Other());", Some("B.Other.send")),
        ("$c = $a = new Other();", Some("B.Other.send")),
        ("foreach ($c as $item) {}", Some("A.Client.send")),
        ("[$c => $other] = $items;", Some("A.Client.send")),
        (
            "$f = function () { $c = unknown(); };",
            Some("A.Client.send"),
        ),
    ] {
        let main = format!(
            r"<?php
use A\Client; $c = new Client(); use B\Other;
{write}
$c->send();
function build(): Other {{ return new Other(); }}"
        );
        let (_, rows) = snapshot(&[
            (
                "types.php",
                r"<?php
namespace A; class Client { function send() {} }
namespace B; class Other { function send() {} }",
            ),
            ("main.php", &main),
        ]);
        let sends: Vec<_> = file_targets(&rows, "main.php")
            .into_iter()
            .filter(|name| name.ends_with(".send"))
            .collect();
        assert_eq!(sends, expected.as_slice(), "{write}");
    }
}

#[test]
fn php_namespace_sections_each_use_their_own_scope() {
    // Each class name exists in two namespaces; only the section's own
    // namespace and `use` decide the target.
    let classes = [
        (
            "a/Gadget.php",
            "<?php\nnamespace A;\nclass Gadget { public static function spin() {} }\n",
        ),
        (
            "b/Gadget.php",
            "<?php\nnamespace B;\nclass Gadget { public static function spin() {} }\n",
        ),
        (
            "a/Tool.php",
            "<?php\nnamespace A;\nclass Tool { public static function run() {} }\n",
        ),
        (
            "c/Tool.php",
            "<?php\nnamespace C;\nclass Tool { public static function run() {} }\n",
        ),
    ];
    for (path, text) in [
        (
            "braced.php",
            "<?php\nnamespace A {\n  Gadget::spin();\n}\nnamespace B {\n  use C\\Tool;\n  Tool::run();\n}\n",
        ),
        (
            "plain.php",
            "<?php\nnamespace A;\nGadget::spin();\nnamespace B;\nuse C\\Tool;\nTool::run();\n",
        ),
    ] {
        let mut files = classes.to_vec();
        files.push((path, text));
        let (_, rows) = snapshot(&files);
        let got: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id == format!("file:{path}"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert!(got.iter().any(|t| t.contains("a/Gadget.php")), "{path}: {got:?}");
        assert!(got.iter().any(|t| t.contains("c/Tool.php")), "{path}: {got:?}");
        assert!(!got.iter().any(|t| t.contains("b/Gadget.php")), "{path}: {got:?}");
        assert!(!got.iter().any(|t| t.contains("a/Tool.php")), "{path}: {got:?}");
    }
}

#[test]
fn swift_multiline_string_blanks_only_itself() {
    let (_, rows) = snapshot(&[
        (
            "Lib.swift",
            "struct Widget { static func m11() -> Int { 1 }\n static func m12() -> Int { 2 } }\nstruct Box<T> { static func make() -> Int { 0 } }\n",
        ),
        (
            "main.swift",
            "let c = \"\"\"\nWidget.m12()\n\"\"\"\nWidget.m11()\nlet x = 1 < 2\nlet y = a<b>.c\n",
        ),
    ]);
    let got = file_targets(&rows, "main.swift");
    assert!(got.iter().any(|t| t == "Widget.m11"), "{got:?}");
    assert!(!got.iter().any(|t| t == "Widget.m12"), "{got:?}");
    // Control: a comparison that is not that exact shape is no call.
    assert!(!got.iter().any(|t| t.ends_with("make")), "{got:?}");
}

#[test]
fn swift_spaced_comparison_and_multiline_interpolation_give_no_edge() {
    let (_, rows) = snapshot(&[
        (
            "Lib.swift",
            "struct Widget { static func m01() -> Int { 1 } }\nstruct Box<T> { static func make() -> Int { 0 } }\nlet Int = 1\n",
        ),
        (
            "main.swift",
            // A spaced comparison is not a generic call. The Swift mask
            // blanks a multi-line string whole, interpolation included, so
            // that call gives no edge rather than a guess.
            "let a = Box < Int > .make()\nlet s = \"\"\"\n\\(Widget.m01())\n\"\"\"\n",
        ),
    ]);
    let got = file_targets(&rows, "main.swift");
    assert!(!got.iter().any(|t| t == "Box.make"), "{got:?}");
    assert!(!got.iter().any(|t| t == "Widget.m01"), "{got:?}");
}

#[test]
fn nested_task_body_belongs_to_the_inner_task_only() {
    let (_, rows) = snapshot(&[
        (
            "w.rb",
            "class Widget\n  def self.tally; end\n  def self.setup; end\nend\n",
        ),
        (
            "nested.rb",
            "task :outer do\n  Widget.setup\n  task :inner do\n    Widget.tally\n  end\nend\n",
        ),
    ]);
    let outer = "local/unit:Ruby:nested.rb:task:outer";
    let inner = "local/unit:Ruby:nested.rb:task:inner";
    assert!(calls(&rows, inner, "Widget.tally"), "{rows:#?}");
    assert!(!calls(&rows, outer, "Widget.tally"), "{rows:#?}");
    // Control: the outer task's own call stays with it.
    assert!(calls(&rows, outer, "Widget.setup"), "{rows:#?}");
}

#[test]
fn static_block_does_not_run_the_functions_it_declares() {
    let (_, rows) = snapshot(&[(
        "c.js",
        "function helper() {}\nfunction boot() {}\nclass C {\n  static {\n    function later() { helper(); }\n    boot();\n  }\n}\n",
    )]);
    let block = "local/unit:JavaScript:c.js:block:C.static";
    assert!(!calls(&rows, block, "function:helper"), "{rows:#?}");
    // Control: the initializer's own call stays with the block.
    assert!(calls(&rows, block, "function:boot"), "{rows:#?}");
}

#[test]
fn groovy_top_level_receiver_calls_are_left_to_follow_up() {
    // Groovy has no grammar here and is outside this trail: its top level
    // gets no receiver edges, as on main.
    let (_, rows) = snapshot(&[
        ("Lib.groovy", "class Widget { static void m02() {} }\n"),
        ("run.groovy", "Widget.m02()\n"),
    ]);
    assert!(
        !rows
            .iter()
            .any(|r| r.from_id == "file:run.groovy" && r.to_id.ends_with("Widget.m02")),
        "{rows:#?}"
    );
}
