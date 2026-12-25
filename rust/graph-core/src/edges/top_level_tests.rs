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
    let block = symbol(&inv, "local/unit:TypeScript:c.ts:method:C.static")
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
        "local/unit:JavaScript:d.js:method:D.static",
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
fn class_static_block_never_rekeys_a_member_named_static() {
    let (inv, _) = snapshot(&[(
        "e.js",
        "function start() {}\nclass E {\n  static() { return 1; }\n  static { start(); }\n}\n",
    )]);
    let file = inv.files.iter().find(|f| f.path == "e.js").unwrap();
    let statics: Vec<_> = file
        .symbols
        .iter()
        .filter(|s| s.qualified_name == "E.static")
        .map(|s| s.id.as_str())
        .collect();
    assert_eq!(statics, ["local/unit:JavaScript:e.js:method:E.static"]);
    assert_eq!(
        symbol(&inv, statics[0]).unwrap().start_line,
        3,
        "{:#?}",
        file.symbols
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
