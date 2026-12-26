//! Each fixture is rendered twice, once with ASCII names and once with
//! non-ASCII names, and must produce the same symbols and relations once the
//! names are mapped back. The ASCII twin is the control: every name listed
//! as wanted must be the target of a relation there.
use crate::model::Relation;
use std::collections::BTreeSet;

// Placeholder, ASCII twin, non-ASCII name.
const NAMES: &[(&str, &str, &str)] = &[
    ("⟦L⟧", "cafe_total", "café_total"),
    ("⟦C⟧", "heji", "合计"),
    ("⟦K⟧", "zakaz", "заказ"),
    ("⟦M⟧", "cafe_mod", "café_mod"),
    // The same directory or file name decomposed: e followed by U+0301.
    ("⟦MD⟧", "cafe_mod", "cafe\u{301}_mod"),
    ("⟦U⟧", "Ecran", "Écran"),
    ("⟦H⟧", "Huamian", "画面"),
    ("⟦MM⟧", "types_mod", "types_模块"),
    // A caseless Go type is unexported, so its twin is lowercase.
    ("⟦GW⟧", "shijie", "世界"),
    ("⟦E⟧", "Cafe", "Café"),
    ("⟦T⟧", "orders", "订单"),
    ("⟦G⟧", "zakazy", "заказы"),
    ("⟦O⟧", "ordo", "ορδερ"),
];

fn render(text: &str, unicode: bool) -> String {
    let mut out = text.to_owned();
    for (key, ascii, other) in NAMES {
        out = out.replace(key, if unicode { other } else { ascii });
    }
    out
}

// Map non-ASCII names in an ID back to their twins, longest first, so that
// a name that contains another is replaced whole.
fn ascii(id: &str) -> String {
    let mut names: Vec<_> = NAMES.iter().map(|(_, a, u)| (*u, *a)).collect();
    names.sort_by_key(|(u, _)| std::cmp::Reverse(u.len()));
    let mut out = id.to_owned();
    for (u, a) in names {
        out = out.replace(u, a);
    }
    out
}

type Graph = (BTreeSet<String>, BTreeSet<String>);

fn graph(files: &[(&str, &str)], unicode: bool) -> Graph {
    let files: Vec<_> = files
        .iter()
        .map(|(path, code)| (render(path, unicode), render(code, unicode)))
        .collect();
    let mut inv = crate::inventory::fixture_files(&files);
    crate::populate(&mut inv);
    crate::symbols::registration_aliases(&mut inv);
    let symbols = inv
        .files
        .iter()
        .flat_map(|f| &f.symbols)
        .map(|s| ascii(&s.id))
        .collect();
    let mut relations = BTreeSet::new();
    crate::resolve_base_relations(&mut inv, |r: Relation| {
        if r.kind != "SIMILAR_TO" {
            relations.insert(format!(
                "{} {} -> {} {}",
                r.kind,
                ascii(&r.from_id),
                ascii(&r.to_id),
                r.resolution
            ));
        }
    });
    (symbols, relations)
}

fn twins(label: &str, files: &[(&str, &str)], wanted: &[&str]) -> Vec<String> {
    let (ascii_symbols, ascii_relations) = graph(files, false);
    let mut problems = Vec::new();
    for want in wanted {
        if !ascii_relations.iter().any(|r| {
            !r.starts_with("CONTAINS ") && !r.starts_with("DEFINES ") && {
                let target = r.split(" -> ").nth(1).unwrap_or("");
                target.contains(want)
            }
        }) {
            problems.push(format!(
                "{label}: ASCII control has no relation to {want}: {ascii_relations:#?}"
            ));
        }
    }
    let (symbols, relations) = graph(files, true);
    for (kind, expected, got) in [
        ("symbols", &ascii_symbols, &symbols),
        ("relations", &ascii_relations, &relations),
    ] {
        let missing: Vec<_> = expected.difference(got).collect();
        let extra: Vec<_> = got.difference(expected).collect();
        if !missing.is_empty() || !extra.is_empty() {
            problems.push(format!(
                "{label}: {kind} differ from the ASCII twin\n  missing: {missing:#?}\n  extra: {extra:#?}"
            ));
        }
    }
    problems
}

fn check(cases: &[(&str, &[(&str, &str)], &[&str])]) {
    let problems: Vec<_> = cases
        .iter()
        .flat_map(|(label, files, wanted)| twins(label, files, wanted))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn python_calls_and_imports_match_ascii_twin() {
    check(&[(
        "Python",
        &[
            (
                "⟦M⟧.py",
                "def ⟦L⟧():\n    return 1\n\n\nclass ⟦U⟧:\n    def run(self):\n        return 2\n",
            ),
            (
                "main.py",
                "from ⟦M⟧ import ⟦L⟧, ⟦U⟧\nimport ⟦M⟧\n\n\ndef ⟦C⟧():\n    return 3\n\n\ndef ⟦K⟧():\n    ⟦L⟧()\n    ⟦C⟧()\n    ⟦M⟧.⟦L⟧()\n    return ⟦U⟧()\n",
            ),
        ],
        &["cafe_total", "heji", "Ecran", "cafe_mod.py"],
    )]);
}

#[test]
fn javascript_family_calls_imports_and_jsx_match_ascii_twin() {
    check(&[
        (
            "JavaScript",
            &[
                ("⟦M⟧.js", "export function ⟦L⟧() { return 1 }\nexport class ⟦U⟧ {}\n"),
                (
                    "main.js",
                    "import { ⟦L⟧, ⟦U⟧ } from './⟦M⟧.js'\nfunction ⟦C⟧() { return 3 }\nexport function ⟦K⟧() {\n  ⟦L⟧()\n  ⟦C⟧()\n  ;[1].map(⟦C⟧)\n  return new ⟦U⟧()\n}\n",
                ),
            ],
            &["cafe_total", "heji", "Ecran", "cafe_mod.js"],
        ),
        (
            "TypeScript",
            &[
                ("⟦M⟧.ts", "export function ⟦L⟧(): number { return 1 }\nexport class ⟦U⟧ {}\n"),
                (
                    "main.ts",
                    "import { ⟦L⟧, ⟦U⟧ } from './⟦M⟧'\nfunction ⟦C⟧(): number { return 3 }\nexport function ⟦K⟧() {\n  ⟦L⟧()\n  ⟦C⟧()\n  return new ⟦U⟧()\n}\n",
                ),
            ],
            &["cafe_total", "heji", "Ecran", "cafe_mod.ts"],
        ),
        (
            "JSX",
            &[
                (
                    "⟦U⟧.jsx",
                    "export function ⟦U⟧() { return null }\nexport function ⟦H⟧() { return null }\n",
                ),
                (
                    "App.jsx",
                    "import { ⟦U⟧, ⟦H⟧ } from './⟦U⟧'\nexport function App() {\n  return <div><⟦U⟧ /><⟦H⟧ /></div>\n}\n",
                ),
            ],
            &["Ecran", "Huamian"],
        ),
        (
            "TSX",
            &[
                (
                    "⟦U⟧.tsx",
                    "export function ⟦U⟧() { return null }\nexport function ⟦H⟧() { return null }\n",
                ),
                (
                    "App.tsx",
                    "import { ⟦U⟧, ⟦H⟧ } from './⟦U⟧'\nexport function App() {\n  return <div><⟦U⟧ /><⟦H⟧ /></div>\n}\n",
                ),
            ],
            &["Ecran", "Huamian"],
        ),
    ]);
}

#[test]
fn component_script_calls_match_ascii_twin() {
    check(&[
        (
            "Vue",
            &[
                ("⟦M⟧.js", "export function ⟦L⟧() { return 1 }\n"),
                (
                    "App.vue",
                    "<script setup>\nimport { ⟦L⟧ } from './⟦M⟧.js'\nfunction ⟦C⟧() { return ⟦L⟧() }\n</script>\n<template><p>{{ ⟦C⟧() }}</p></template>\n",
                ),
            ],
            &["cafe_total"],
        ),
        (
            "Svelte",
            &[
                ("⟦M⟧.js", "export function ⟦L⟧() { return 1 }\n"),
                (
                    "App.svelte",
                    "<script>\nimport { ⟦L⟧ } from './⟦M⟧.js'\nfunction ⟦C⟧() { return ⟦L⟧() }\n</script>\n<p>{⟦C⟧()}</p>\n",
                ),
            ],
            &["cafe_total"],
        ),
    ]);
}

// Before identifiers were read whole, `café_total()` was scanned as `caf`
// and `_total`. A call must not bind to a declaration named by a fragment.
#[test]
fn fragments_of_a_non_ascii_name_are_not_call_targets() {
    for (path, code) in [
        (
            "main.py",
            "def caf():\n    return 1\n\n\ndef _total():\n    return 2\n\n\ndef run():\n    return café_total() + 合计()\n",
        ),
        (
            "main.js",
            "function caf() { return 1 }\nfunction _total() { return 2 }\nexport function run() { return café_total() + é() }\nfunction e() { return 3 }\n",
        ),
        (
            "main.go",
            "package main\n\nfunc caf() int { return 1 }\n\nfunc _total() int { return 2 }\n\nfunc run() int { return café_total() }\n",
        ),
    ] {
        let mut inv = crate::inventory::fixture_files(&[(path.into(), code.into())]);
        crate::populate(&mut inv);
        let mut calls = Vec::new();
        crate::resolve_base_relations(&mut inv, |r: Relation| {
            if r.from_id.ends_with(":run") && matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                calls.push(r.to_id);
            }
        });
        assert!(calls.is_empty(), "{path}: {calls:?}");
    }
}

#[test]
fn go_calls_and_package_imports_match_ascii_twin() {
    check(&[(
        "Go",
        &[
            ("go.mod", "module example.com/m\n\ngo 1.22\n"),
            ("⟦M⟧/a.go", "package ⟦M⟧\n\nfunc ⟦E⟧() int { return 1 }\n"),
            (
                "main.go",
                "package main\n\nimport \"example.com/m/⟦M⟧\"\n\ntype ⟦U⟧ struct{}\n\nfunc (⟦U⟧) ⟦K⟧() int { return 2 }\n\nfunc ⟦L⟧() int { return 1 }\n\nfunc ⟦C⟧() int { return 2 }\n\nfunc main() {\n\t⟦L⟧()\n\t⟦C⟧()\n\tv := ⟦U⟧{}\n\tv.⟦K⟧()\n\t⟦M⟧.⟦E⟧()\n}\n",
            ),
        ],
        &["cafe_total", "heji", "zakaz", "Cafe", "cafe_mod/a.go"],
    )]);
}

#[test]
fn jvm_and_dotnet_calls_match_ascii_twin() {
    check(&[
        (
            "Java",
            &[
                ("⟦U⟧.java", "public class ⟦U⟧ {\n  public static int ⟦K⟧() { return 1; }\n}\n"),
                (
                    "Main.java",
                    "class Main {\n  int ⟦L⟧() { return 1; }\n  int ⟦C⟧() { return 2; }\n  int run() {\n    ⟦L⟧();\n    ⟦C⟧();\n    new ⟦U⟧();\n    return ⟦U⟧.⟦K⟧();\n  }\n}\n",
                ),
            ],
            &["cafe_total", "heji", "zakaz", "Ecran"],
        ),
        (
            "Kotlin",
            &[
                ("⟦U⟧.kt", "class ⟦U⟧ {\n  fun ⟦K⟧(): Int = 1\n}\n"),
                (
                    "Main.kt",
                    "fun ⟦L⟧(): Int = 1\nfun ⟦C⟧(): Int = 2\nfun run(): Int {\n  ⟦L⟧()\n  ⟦C⟧()\n  return ⟦U⟧().⟦K⟧()\n}\n",
                ),
            ],
            &["cafe_total", "heji", "Ecran"],
        ),
        (
            "Scala",
            &[(
                "Main.scala",
                "object Main {\n  def ⟦L⟧(): Int = 1\n  def ⟦C⟧(): Int = 2\n  def run(): Int = {\n    ⟦L⟧()\n    ⟦C⟧()\n  }\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Groovy",
            &[(
                "Main.groovy",
                "def ⟦L⟧() { 1 }\ndef ⟦C⟧() { 2 }\ndef run() {\n  ⟦L⟧()\n  ⟦C⟧()\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "C#",
            &[(
                "Main.cs",
                "class ⟦U⟧ {\n  public static int ⟦K⟧() { return 1; }\n}\nclass Main {\n  int ⟦L⟧() { return 1; }\n  int ⟦C⟧() { return 2; }\n  int Run() {\n    ⟦L⟧();\n    ⟦C⟧();\n    new ⟦U⟧();\n    return ⟦U⟧.⟦K⟧();\n  }\n}\n",
            )],
            &["cafe_total", "heji", "zakaz", "Ecran"],
        ),
        (
            "F#",
            &[(
                "Main.fs",
                "module Main\nlet ⟦L⟧ () = 1\nlet ⟦C⟧ () = 2\nlet run () = ⟦L⟧ () + ⟦C⟧ ()\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Visual Basic .NET",
            &[(
                "Main.vb",
                "Module Main\n  Function ⟦L⟧() As Integer\n    Return 1\n  End Function\n  Function ⟦C⟧() As Integer\n    Return 2\n  End Function\n  Sub Run()\n    ⟦L⟧()\n    ⟦C⟧()\n  End Sub\nEnd Module\n",
            )],
            &["cafe_total", "heji"],
        ),
    ]);
}

#[test]
fn native_language_calls_match_ascii_twin() {
    check(&[
        (
            "Rust",
            &[
                (
                    "src/⟦M⟧.rs",
                    "pub fn ⟦L⟧() -> i32 { 1 }\npub struct ⟦U⟧;\nimpl ⟦U⟧ {\n    pub fn new() -> Self { ⟦U⟧ }\n}\n",
                ),
                (
                    "src/main.rs",
                    "mod ⟦M⟧;\nuse ⟦M⟧::{⟦L⟧, ⟦U⟧};\nfn ⟦C⟧() -> i32 { 2 }\nfn main() {\n    ⟦L⟧();\n    ⟦C⟧();\n    ⟦U⟧::new();\n    ⟦M⟧::⟦L⟧();\n}\n",
                ),
            ],
            // Calls through a `mod` import stay external even in ASCII.
            &["cafe_total", "heji"],
        ),
        (
            "C",
            &[
                ("⟦M⟧.h", "int ⟦K⟧(void);\n"),
                ("⟦M⟧.c", "#include \"⟦M⟧.h\"\nint ⟦K⟧(void) { return 3; }\n"),
                (
                    "main.c",
                    "#include \"⟦M⟧.h\"\nint ⟦L⟧(void) { return 1; }\nint ⟦C⟧(void) { return 2; }\nint run(void) {\n  ⟦L⟧();\n  ⟦C⟧();\n  return ⟦K⟧();\n}\n",
                ),
            ],
            &["cafe_total", "heji", "zakaz", "cafe_mod.h"],
        ),
        (
            "C++",
            &[(
                "main.cpp",
                "class ⟦U⟧ {\n public:\n  int ⟦K⟧() { return 1; }\n};\nint ⟦L⟧() { return 1; }\nint ⟦C⟧() { return 2; }\nint run() {\n  ⟦L⟧();\n  ⟦C⟧();\n  ⟦U⟧ v;\n  return v.⟦K⟧();\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Objective-C",
            &[(
                "main.m",
                "#import <Foundation/Foundation.h>\nint ⟦L⟧(void) { return 1; }\nint ⟦C⟧(void) { return 2; }\nint run(void) {\n  ⟦C⟧();\n  return ⟦L⟧();\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Swift",
            &[(
                "Main.swift",
                "class ⟦U⟧ {\n  func ⟦K⟧() -> Int { return 1 }\n}\nfunc ⟦L⟧() -> Int { return 1 }\nfunc ⟦C⟧() -> Int { return 2 }\nfunc run() -> Int {\n  _ = ⟦L⟧()\n  _ = ⟦C⟧()\n  return ⟦U⟧().⟦K⟧()\n}\n",
            )],
            &["cafe_total", "heji", "Ecran"],
        ),
    ]);
}

#[test]
fn scripting_language_calls_match_ascii_twin() {
    check(&[
        (
            "Ruby",
            &[
                ("⟦M⟧.rb", "class ⟦U⟧\n  def ⟦K⟧\n    1\n  end\nend\n"),
                (
                    "main.rb",
                    "require_relative '⟦M⟧'\n\ndef ⟦L⟧\n  1\nend\n\ndef ⟦C⟧\n  2\nend\n\ndef run\n  ⟦L⟧()\n  ⟦C⟧()\n  ⟦U⟧.new.⟦K⟧\nend\n",
                ),
            ],
            &["cafe_total", "heji", "cafe_mod.rb"],
        ),
        (
            "PHP",
            &[(
                "main.php",
                "<?php\nfunction ⟦L⟧() { return 1; }\nfunction ⟦C⟧() { return 2; }\nclass ⟦U⟧ {\n  public static function ⟦K⟧() { return 1; }\n}\nfunction run() {\n  ⟦L⟧();\n  ⟦C⟧();\n  new ⟦U⟧();\n  return ⟦U⟧::⟦K⟧();\n}\n",
            )],
            &["cafe_total", "heji", "Ecran"],
        ),
        (
            "Perl",
            &[(
                "main.pl",
                "use utf8;\nsub ⟦L⟧ { return 1; }\nsub ⟦C⟧ { return 2; }\nsub run {\n  ⟦L⟧();\n  ⟦C⟧();\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "PowerShell",
            &[(
                "main.ps1",
                "function ⟦L⟧ { 1 }\nfunction ⟦C⟧ { 2 }\nfunction Run {\n  ⟦L⟧\n  ⟦C⟧\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Bash",
            &[(
                "main.sh",
                "#!/bin/bash\n⟦L⟧() { echo 1; }\n⟦C⟧() { echo 2; }\nrun() {\n  ⟦L⟧\n  ⟦C⟧\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "R",
            &[(
                "main.R",
                "⟦L⟧ <- function() 1\n⟦C⟧ <- function() 2\nrun <- function() {\n  ⟦L⟧()\n  ⟦C⟧()\n}\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Julia",
            &[(
                "main.jl",
                "function ⟦L⟧()\n  1\nend\nfunction ⟦C⟧()\n  2\nend\nfunction run()\n  ⟦L⟧() + ⟦C⟧()\nend\n",
            )],
            &["cafe_total", "heji"],
        ),
    ]);
}

#[test]
fn functional_language_calls_match_ascii_twin() {
    check(&[
        (
            "Elixir",
            &[
                ("lib/other.ex", "defmodule Other do\n  def ⟦K⟧, do: 1\nend\n"),
                (
                    "lib/main.ex",
                    "defmodule Main do\n  def ⟦L⟧, do: 1\n  def ⟦C⟧, do: 2\n  def run do\n    ⟦L⟧()\n    ⟦C⟧()\n    Other.⟦K⟧()\n  end\nend\n",
                ),
            ],
            &["cafe_total", "heji", "zakaz"],
        ),
        (
            "Haskell",
            &[(
                "Main.hs",
                "module Main where\n\n⟦L⟧ :: Int -> Int\n⟦L⟧ x = x\n\n⟦C⟧ :: Int -> Int\n⟦C⟧ x = x\n\nrun :: Int -> Int\nrun x = ⟦C⟧ (⟦L⟧ x)\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "OCaml",
            &[(
                "main.ml",
                "let ⟦L⟧ () = 1\nlet run () = ⟦L⟧ ()\n",
            )],
            &["cafe_total"],
        ),
        (
            "Clojure",
            &[(
                "src/main.clj",
                "(ns main)\n(defn ⟦L⟧ [] 1)\n(defn ⟦C⟧ [] 2)\n(defn run [] (⟦L⟧) (⟦C⟧))\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Common Lisp",
            &[(
                "main.lisp",
                "(defun ⟦L⟧ () 1)\n(defun ⟦C⟧ () 2)\n(defun run () (⟦L⟧) (⟦C⟧))\n",
            )],
            &["cafe_total", "heji"],
        ),
        (
            "Erlang",
            &[(
                "main.erl",
                "-module(main).\n-export([run/0]).\n⟦L⟧() -> 1.\nrun() -> ⟦L⟧().\n",
            )],
            &["cafe_total"],
        ),
    ]);
}

#[test]
fn sql_tables_with_non_ascii_names_match_ascii_twin() {
    check(&[(
        "SQL",
        &[(
            "schema.sql",
            "CREATE TABLE ⟦T⟧ (id INT, name TEXT);\nCREATE TABLE ⟦G⟧ (id INT);\nCREATE TABLE ⟦O⟧ (id INT);\nCREATE TABLE ⟦L⟧ (id INT);\nCREATE TABLE lines (x INT REFERENCES ⟦T⟧(id));\nCREATE VIEW v AS SELECT * FROM ⟦T⟧ JOIN ⟦G⟧ ON true JOIN ⟦O⟧ ON true JOIN ⟦L⟧ ON true;\n",
        )],
        &["orders", "zakazy", "ordo", "cafe_total"],
    )]);
}

// A file or directory named in one normal form is found by an import
// written in the other. macOS file systems may hand Git decomposed names,
// and a tree committed from them keeps those bytes.
#[test]
fn paths_in_either_normal_form_resolve_alike() {
    check(&[
        (
            "Python decomposed module file",
            &[
                ("⟦MD⟧.py", "def helper():\n    return 1\n"),
                ("main.py", "from ⟦M⟧ import helper\n\n\ndef run():\n    return helper()\n"),
            ],
            &["cafe_mod.py", "helper"],
        ),
        (
            "Python decomposed import of a composed file",
            &[
                ("⟦M⟧.py", "def helper():\n    return 1\n"),
                ("main.py", "from ⟦MD⟧ import helper\n\n\ndef run():\n    return helper()\n"),
            ],
            &["cafe_mod.py", "helper"],
        ),
        (
            "Python relative import of a decomposed package",
            &[
                ("pkg/__init__.py", ""),
                ("pkg/⟦MD⟧.py", "def helper():\n    return 1\n"),
                ("pkg/main.py", "from .⟦M⟧ import helper\n\n\ndef run():\n    return helper()\n"),
            ],
            &["cafe_mod.py", "helper"],
        ),
        (
            "JavaScript decomposed module file",
            &[
                ("⟦MD⟧.js", "export function helper() { return 1 }\n"),
                ("main.js", "import { helper } from './⟦M⟧.js'\nexport function run() { return helper() }\n"),
            ],
            &["cafe_mod.js", "helper"],
        ),
        (
            "TypeScript decomposed import of a composed directory",
            &[
                ("⟦M⟧/index.ts", "export function helper(): number { return 1 }\n"),
                ("main.ts", "import { helper } from './⟦MD⟧'\nexport function run() { return helper() }\n"),
            ],
            &["cafe_mod/index.ts", "helper"],
        ),
        (
            "C include of a decomposed header",
            &[
                ("⟦MD⟧.h", "int helper(void);\n"),
                ("main.c", "#include \"⟦M⟧.h\"\nint run(void) { return helper(); }\n"),
            ],
            &["cafe_mod.h"],
        ),
        (
            "Go import of a decomposed package directory",
            &[
                ("go.mod", "module example.com/m\n\ngo 1.22\n"),
                ("⟦MD⟧/a.go", "package ⟦M⟧\n\nfunc Helper() int { return 1 }\n"),
                (
                    "main.go",
                    "package main\n\nimport \"example.com/m/⟦M⟧\"\n\nfunc main() { ⟦M⟧.Helper() }\n",
                ),
            ],
            &["cafe_mod/a.go", "Helper"],
        ),
    ]);
}

// Run git in `dir` without the caller's global configuration.
fn git(dir: &std::path::Path, args: &[&str], input: Option<&str>) -> String {
    use std::io::Write;
    let mut cmd = std::process::Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.unwrap_or("").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap()
}

// A committed tree keeps path bytes exactly: decomposed names from a macOS
// checkout, and names no Windows checkout can create. The tree is built from
// blobs, never from files, so no file system normalises or rejects a name,
// and nothing with such a name is committed to this repository. Git quotes
// these paths in its human output under core.quotepath; the snapshot must
// list each one as committed and resolve imports between them.
#[test]
fn committed_paths_outside_ascii_and_windows_names_round_trip() {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    // Removed on drop, so a failed assertion does not leak the repository.
    struct Temp(std::path::PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let temp = Temp(std::env::temp_dir().join(format!("graph-paths-{}-{id}", std::process::id())));
    let root = temp.0.clone();
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q"], None);
    git(&root, &["config", "core.quotepath", "true"], None);
    git(&root, &["config", "core.precomposeunicode", "false"], None);
    let decomposed = format!("cafe{}_mod", '\u{301}');
    let files = [
        (format!("{decomposed}.py"), "def helper():\n    return 1\n"),
        (
            "main.py".to_owned(),
            "from caf\u{e9}_mod import helper\n\n\ndef run():\n    return helper()\n",
        ),
        ("合计/a.py".to_owned(), "def total():\n    return 2\n"),
        ("con.py".to_owned(), "def device():\n    return 3\n"),
        ("aux/nul.py".to_owned(), "def reserved():\n    return 4\n"),
        ("a:b.py".to_owned(), "def colon():\n    return 5\n"),
        ("q?*<>|.py".to_owned(), "def wildcard():\n    return 6\n"),
        ("dot./x.py".to_owned(), "def dot():\n    return 7\n"),
        ("space /y.py".to_owned(), "def space():\n    return 7\n"),
        (
            "tab\tand\"quote\".py".to_owned(),
            "def quoted():\n    return 8\n",
        ),
        ("back\\slash.py".to_owned(), "def slash():\n    return 9\n"),
    ];
    for (path, code) in &files {
        let oid = git(&root, &["hash-object", "-w", "--stdin"], Some(code));
        let info = format!("100644,{},{path}", oid.trim());
        git(
            &root,
            &["update-index", "--add", "--cacheinfo", &info],
            None,
        );
    }
    git(
        &root,
        &[
            "-c",
            "user.name=Graph Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-qm",
            "paths",
        ],
        None,
    );
    // The control: Git's human output quotes these paths.
    let quoted = git(&root, &["ls-files"], None);
    assert!(
        quoted.contains("\\314\\201") && quoted.contains("\\t"),
        "{quoted}"
    );

    let mut out = Vec::new();
    crate::snapshot(&root, crate::Profile::Full, &mut out).unwrap();
    let mut paths = BTreeSet::new();
    let mut imports = BTreeSet::new();
    for line in String::from_utf8(out).unwrap().lines() {
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        match record["record_type"].as_str() {
            Some("file") => {
                paths.insert(record["path"].as_str().unwrap().to_owned());
            }
            Some("relation") if record["type"] == "IMPORTS" => {
                imports.insert(record["to_id"].as_str().unwrap().to_owned());
            }
            _ => {}
        }
    }
    let expected: BTreeSet<_> = files.iter().map(|(path, _)| path.clone()).collect();
    assert_eq!(paths, expected);
    assert!(
        imports
            .iter()
            .any(|to| to.ends_with(&format!(":file:{decomposed}.py"))),
        "{imports:?}"
    );
}

// A value assigned on both branches and returned flows from its callees,
// whatever script the variable is named in.
#[test]
fn branch_assigned_return_flows_match_ascii_twin() {
    check(&[(
        "JavaScript branch-assigned return",
        &[(
            "flow.js",
            "function f() { return 1 }\nfunction g() { return 2 }\nexport function ⟦K⟧(c) {\n  let ⟦C⟧\n  if (c) {\n    ⟦C⟧ = f()\n  } else {\n    ⟦C⟧ = g()\n  }\n  return ⟦C⟧\n}\n",
        )],
        &["zakaz"],
    )]);
}

// Masking widens identifiers only. A character literal holds exactly one
// character, so masking it to several ASCII letters would turn valid source
// into a parse error.
#[test]
fn character_literals_outside_ascii_still_parse() {
    for (path, code, name) in [
        (
            "Letter.kt",
            "fun letter(): Char = '\u{e9}'\nfun other(): Char = '\u{5408}'\n",
            "letter",
        ),
        (
            "Letter.scala",
            "object Letter {\n  def letter: Char = '\u{e9}'\n}\n",
            "letter",
        ),
        (
            "Letter.hs",
            "module Letter where\n\nletter :: Char\nletter = '\u{e9}'\n",
            "letter",
        ),
        ("letter.rb", "def letter\n  ?\u{e9}\nend\n", "letter"),
        (
            "letter.ex",
            "defmodule Letter do\n  def letter, do: ?\u{e9}\nend\n",
            "letter",
        ),
        (
            "letter.rs",
            "fn letter() -> char {\n    '\u{e9}'\n}\n",
            "letter",
        ),
    ] {
        let mut inv = crate::inventory::fixture_files(&[(path.into(), code.into())]);
        crate::populate(&mut inv);
        let file = &inv.files[0];
        assert!(
            file.failures.is_empty() && inv.failures.is_empty(),
            "{path}: {:?} {:?}",
            file.failures,
            inv.failures
        );
        assert!(
            file.symbols.iter().any(|s| s.name == name),
            "{path}: {:?}",
            file.symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
    }
}

// Haskell layout and Scala 3 indentation count columns in characters. The
// mask must not widen a name and shift an aligned continuation line.
#[test]
fn layout_columns_survive_non_ascii_names() {
    for (path, code, names) in [
        (
            "Layout.hs",
            "module Layout where\n\nrun = (\"\u{e9}\", do putStrLn \"a\"\n               putStrLn \"b\")\n\n\u{5408}\u{8ba1} :: Int\n\u{5408}\u{8ba1} = let x = 1\n         in x\n",
            &["run", "\u{5408}\u{8ba1}"][..],
        ),
        (
            "Layout.hs",
            "module Layout where\n\nf = do\n  \u{5408}\u{8ba1} <- pure 1\n  \u{1d41a} <- pure 2\n  pure (\u{5408}\u{8ba1} + \u{1d41a})\n\ng :: Int\ng = 1\n",
            &["f", "g"][..],
        ),
        (
            "Indent.scala",
            "object Indent:\n  def \u{5408}\u{8ba1}: Int =\n    val x = 1\n    x\n  def run: Int =\n    \u{5408}\u{8ba1}\n",
            &["Indent.\u{5408}\u{8ba1}", "Indent.run"][..],
        ),
    ] {
        let mut inv = crate::inventory::fixture_files(&[(path.into(), code.into())]);
        crate::populate(&mut inv);
        let file = &inv.files[0];
        assert!(
            file.failures.is_empty() && inv.failures.is_empty(),
            "{path}: {:?} {:?}",
            file.failures,
            inv.failures
        );
        for name in names {
            assert!(
                file.symbols.iter().any(|s| s.qualified_name == *name),
                "{path}: no {name} in {:?}",
                file.symbols.iter().map(|s| &s.qualified_name).collect::<Vec<_>>()
            );
        }
    }
}

// A masked name must not form an ASCII token the source gives meaning to,
// such as a Ruby heredoc terminator.
#[test]
fn masking_never_ends_a_heredoc() {
    for (path, code, names) in [
        (
            "doc.rb",
            "text = <<xx\n\u{e9}\n\"\nxx\n\ndef run; 1; end\nclass \u{c9}cran; end\n",
            &["run", "\u{c9}cran"][..],
        ),
        (
            "caps.rb",
            "a = <<Xx\n\u{c9}\n\"\nXx\nb = <<~XX\n  \u{c9}\n  \"\n  XX\n\ndef run; 1; end\nclass \u{c9}cran; end\n",
            &["run", "\u{c9}cran"][..],
        ),
        (
            "punct.rb",
            "text = <<\"Xx!\"\n\u{c9}!\n\"\nXx!\n\ndef run; 1; end\nclass \u{c9}cran; end\n",
            &["run", "\u{c9}cran"][..],
        ),
        (
            "append.rb",
            // `(1)<<Shift` is a shift: no heredoc, so the constant is masked.
            "list = []\nlist << Item\nbits = (1)<<Shift\nclass \u{c9}cran\n  def run; 1; end\nend\n",
            &["run", "\u{c9}cran"][..],
        ),
        (
            "quoted.ml",
            "let s = {xx|a|\u{e9}}\"b|xx}\nlet caf\u{e9}_total () = 1\nlet run () = caf\u{e9}_total ()\n",
            &["caf\u{e9}_total", "run"][..],
        ),
    ] {
        let mut inv = crate::inventory::fixture_files(&[(path.into(), code.into())]);
        crate::populate(&mut inv);
        let file = &inv.files[0];
        assert!(
            file.failures.is_empty() && inv.failures.is_empty(),
            "{path}: {:?} {:?}",
            file.failures,
            inv.failures
        );
        for name in names {
            assert!(
                file.symbols.iter().any(|s| s.name == *name),
                "{path}: no {name} in {:?}",
                file.symbols.iter().map(|s| &s.name).collect::<Vec<_>>()
            );
        }
    }
}

// A cached file rebuilds its module sites from the same masked text a cold
// parse reads, so module calls do not depend on cache state.
#[test]
fn module_sites_rebuild_like_a_cold_parse() {
    let code = "defmodule Main do\n  def run do\n    Other.\u{5408}\u{8ba1}()\n    Other.go()\n  end\nend\ndefmodule Other do\n  def \u{5408}\u{8ba1}, do: 1\n  def go, do: 2\nend\n";
    let mut inv = crate::inventory::fixture_files(&[("lib/main.ex".into(), code.into())]);
    crate::populate(&mut inv);
    let file = &mut inv.files[0];
    let calls = |sites: &Option<Box<crate::syntax::module_sites::Sites>>| {
        sites
            .as_ref()
            .map(|s| format!("{:?} {:?}", s.imports, s.calls))
    };
    let cold = calls(&file.module_sites);
    assert!(
        cold.as_deref().is_some_and(|c| c.contains("Other")),
        "{cold:?}"
    );
    assert_eq!(cold, calls(&crate::syntax::module_sites::rebuild(file)));
}

// Types named in a caseless script (CJK) carry no letter case. Rules that
// tell types from values by case read such a name as a type, like its
// capitalised twin. Go is the exception: its spec exports only names that
// start with an uppercase letter, so there the twin is lowercase.
#[test]
fn caseless_type_names_match_ascii_twin() {
    check(&[
        (
            "TypeScript field read through an imported type",
            &[
                (
                    "ts/⟦MM⟧.ts",
                    "export interface ⟦H⟧ { v: number }\nexport function ⟦C⟧(x: ⟦H⟧): number { return x.v }\n",
                ),
                (
                    "ts/use.ts",
                    "import { ⟦H⟧, ⟦C⟧ } from './⟦MM⟧'\nexport function g(y: ⟦H⟧): number { return ⟦C⟧(y) }\n",
                ),
            ],
            &["Huamian.v"],
        ),
        (
            "JavaScript method call on a constructed instance",
            &[(
                "a.js",
                "class ⟦H⟧ {\n  run() { return 1 }\n}\nexport function use() {\n  const v = new ⟦H⟧()\n  return v.run()\n}\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Kotlin method call through a typed parameter",
            &[(
                "A.kt",
                "class ⟦H⟧ {\n  fun run(): Int = 1\n}\nfun use(v: ⟦H⟧): Int = v.run()\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Swift method call through a typed parameter",
            &[(
                "A.swift",
                "class ⟦H⟧ {\n  func run() -> Int { return 1 }\n}\nfunc use(v: ⟦H⟧) -> Int {\n  return v.run()\n}\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Python method call on a constructed instance",
            &[(
                "a.py",
                "class ⟦H⟧:\n    def run(self):\n        return 1\n\n\ndef use():\n    v = ⟦H⟧()\n    return v.run()\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Rust method call through a typed parameter",
            &[(
                "src/lib.rs",
                "pub struct ⟦H⟧;\nimpl ⟦H⟧ {\n    pub fn run(&self) -> i32 { 1 }\n}\npub fn use_it(v: &⟦H⟧) -> i32 {\n    v.run()\n}\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Go method call through an unexported caseless type",
            &[(
                "main.go",
                "package main\n\ntype ⟦GW⟧ struct{}\n\nfunc (⟦GW⟧) Run() int { return 1 }\n\nfunc use(v ⟦GW⟧) int { return v.Run() }\n",
            )],
            &["shijie.Run"],
        ),
    ]);
}

// A caseless name in value position (a factory, a variable receiver) reads
// like its lowercase twin, and Go never takes a caseless name for a type.
#[test]
fn caseless_value_names_match_ascii_twin() {
    check(&[
        (
            "TypeScript factory returning a type",
            &[(
                "f.ts",
                "export class ⟦H⟧ {\n  run(): number { return 1 }\n}\nexport function ⟦C⟧(): ⟦H⟧ { return new ⟦H⟧() }\nexport function use(): number {\n  const v = ⟦C⟧()\n  return v.run()\n}\n",
            )],
            &["Huamian.run"],
        ),
        (
            "TypeScript factory call chain",
            &[(
                "c.ts",
                "export class ⟦H⟧ {\n  run(): number { return 1 }\n}\nexport function ⟦C⟧(): ⟦H⟧ { return new ⟦H⟧() }\nexport function use(): number {\n  return ⟦C⟧().run()\n}\n",
            )],
            &["Huamian.run"],
        ),
        (
            "Kotlin extension call on an untyped receiver variable",
            &[(
                "E.kt",
                "fun String.shout(): String = this\nfun use(): String {\n  val ⟦C⟧ = \"x\"\n  return ⟦C⟧.shout()\n}\n",
            )],
            &["shout"],
        ),
        (
            "Go factory returning an unexported caseless type",
            &[(
                "f.go",
                "package main\n\ntype ⟦GW⟧ struct{}\n\nfunc (⟦GW⟧) Run() int { return 1 }\n\nfunc ⟦C⟧() ⟦GW⟧ { return ⟦GW⟧{} }\n\nfunc use() int {\n\tx := ⟦C⟧()\n\treturn x.Run()\n}\n",
            )],
            &["shijie.Run"],
        ),
        (
            "Go parameter with a caseless name",
            &[(
                "p.go",
                "package main\n\ntype Foo struct{}\n\nfunc (Foo) Run() int { return 1 }\n\nfunc f(⟦K⟧ Foo) int { return ⟦K⟧.Run() }\n",
            )],
            &["Foo.Run"],
        ),
    ]);
}
