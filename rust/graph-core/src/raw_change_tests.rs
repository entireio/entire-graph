//! One fixture per semantic language: a comment-only edit and a
//! whitespace-only edit change no key, and an edit inside one declaration
//! changes that declaration's keys only, never its container's.
use super::serve;
use serde_json::Value;

struct Case {
    language: &'static str,
    path: &'static str,
    base: &'static str,
    comment: &'static [(&'static str, &'static str)],
    whitespace: &'static [(&'static str, &'static str)],
    edit: (&'static str, &'static str),
    edited: &'static str,
}

fn apply(base: &str, edits: &[(&str, &str)]) -> String {
    let mut out = base.to_owned();
    for (from, to) in edits {
        assert!(
            out.contains(from),
            "fixture text {from:?} missing from {base:?}"
        );
        out = out.replacen(from, to, 1);
    }
    out
}

struct Reply {
    module: String,
    // kind, name and the three keys of each entity.
    entities: Vec<(String, String, Value)>,
}

// Template languages whose whitespace is output (an email or plain-text
// template keeps every space), and Markdown, whose indentation nests lists
// and code and whose trailing spaces break lines, so their whitespace edits
// stay reported.
const WHITESPACE_IS_OUTPUT: &[&str] = &["Razor", "Blade", "Liquid", "Markdown"];

fn parse(language: &str, path: &str, sources: &[String]) -> Vec<Reply> {
    try_parse(language, path, sources)
        .into_iter()
        .map(|reply| reply.unwrap_or_else(|| panic!("{language}: no change keys")))
        .collect()
}

// One reply per source; None when the worker sent no keys for it.
fn try_parse(language: &str, path: &str, sources: &[String]) -> Vec<Option<Reply>> {
    let mut input = Vec::new();
    for source in sources {
        for field in [path, language, source.as_str()] {
            input.extend((field.len() as u32).to_le_bytes());
            input.extend(field.as_bytes());
        }
    }
    let mut output = Vec::new();
    serve(&input[..], &mut output).unwrap();
    serde_json::Deserializer::from_slice(&output)
        .into_iter::<Value>()
        .map(|reply| {
            let reply = reply.unwrap();
            let change = &reply["change"];
            if change.is_null() {
                return None;
            }
            let keys = change["entities"].as_array().unwrap();
            let entities = reply["entities"].as_array().unwrap();
            assert_eq!(keys.len(), entities.len(), "{language}");
            Some(Reply {
                module: change["module"].as_str().unwrap().to_owned(),
                entities: entities
                    .iter()
                    .zip(keys)
                    .map(|(e, k)| {
                        (
                            e["kind"].as_str().unwrap().to_owned(),
                            e["name"].as_str().unwrap().to_owned(),
                            k.clone(),
                        )
                    })
                    .collect(),
            })
        })
        .collect()
}

// Whether the diff would report editing `base` into `edited`: the keys differ,
// or either side has none (so the host compares the text, as main does).
fn reported(language: &str, path: &str, base: &str, edited: &str) -> bool {
    let replies = try_parse(language, path, &[base.to_owned(), edited.to_owned()]);
    match &replies[..] {
        [Some(before), Some(after)] => {
            before.module != after.module || !changed(before, after).is_empty()
        }
        _ => true,
    }
}

fn names(reply: &Reply) -> Vec<(&str, &str)> {
    reply
        .entities
        .iter()
        .map(|(kind, name, _)| (kind.as_str(), name.as_str()))
        .collect()
}

fn changed<'a>(before: &'a Reply, after: &Reply) -> Vec<&'a str> {
    before
        .entities
        .iter()
        .zip(&after.entities)
        .filter(|((_, _, a), (_, _, b))| a != b)
        .map(|((_, name, _), _)| name.as_str())
        .collect()
}

fn check(case: &Case) {
    let sources = [
        case.base.to_owned(),
        apply(case.base, case.comment),
        apply(case.base, case.whitespace),
        apply(case.base, &[case.edit]),
    ];
    let replies = parse(case.language, case.path, &sources);
    let base = &replies[0];
    assert!(
        !base.entities.is_empty(),
        "{}: no entities {:?}",
        case.language,
        names(base)
    );
    let checked: &[(&str, &Reply)] = if WHITESPACE_IS_OUTPUT.contains(&case.language) {
        &[("comment", &replies[1])]
    } else {
        &[("comment", &replies[1]), ("whitespace", &replies[2])]
    };
    for &(label, reply) in checked {
        assert_eq!(names(base), names(reply), "{} {label}", case.language);
        assert_eq!(
            changed(base, reply),
            Vec::<&str>::new(),
            "{} {label}",
            case.language
        );
        assert_eq!(
            base.module, reply.module,
            "{} {label} module",
            case.language
        );
    }
    let edit = &replies[3];
    assert_eq!(names(base), names(edit), "{} edit", case.language);
    assert_eq!(
        changed(base, edit),
        vec![case.edited],
        "{} edit; entities {:?}",
        case.language,
        names(base)
    );
}

#[rustfmt::skip]
const CASES: &[Case] = &[
    Case { language: "Apex", path: "Foo.cls",
        base: "public class Foo {\n    public Integer m() {\n        return 1;\n    }\n    public Integer f() {\n        return 2;\n    }\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("    public Integer f", "    // between\n\n    public Integer f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){"), ("    public Integer f", "\n    public Integer f")],
        edit: ("return 1", "return 3"), edited: "Foo.m" },
    Case { language: "Astro", path: "a.astro",
        base: "---\nfunction m() {\n  return 1;\n}\nfunction f() {\n  return 2;\n}\n---\n<div>{m()}</div>\n",
        comment: &[("  return 1;", "  // note\n  return 1;"), ("function f", "// between\n\nfunction f")],
        whitespace: &[("return 1;", "return  1;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "m" },
    Case { language: "Bash", path: "a.sh",
        base: "m() {\n  echo 1\n}\n\nf() {\n  echo 2\n}\n",
        comment: &[("  echo 1", "  # note\n  echo 1"), ("\nf()", "\n# between\n\nf()")],
        whitespace: &[("echo 1", "echo  1"), ("f() {", "f()  {"), ("\nf()", "\n\n\nf()")],
        edit: ("echo 1", "echo 3"), edited: "m" },
    Case { language: "Blade", path: "a.blade.php",
        base: "@section('one')\n  <h1>One</h1>\n@endsection\n\n@section('two')\n  <p>Two</p>\n@endsection\n",
        comment: &[("  <h1>One</h1>", "  {{-- note --}}\n  <h1>One</h1>")],
        whitespace: &[("<h1>One</h1>", "<h1>One</h1>  "), ("\n@section('two')", "\n\n@section('two')")],
        edit: ("One</h1>", "Three</h1>"), edited: "a.blade" },
    Case { language: "C", path: "a.c",
        base: "struct S { int a; };\n\nint m(void) {\n    return 1;\n}\n\nint f(void) {\n    return 2;\n}\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("\nint f", "\n/* between */\n\nint f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f(void) {", "f(void){")],
        edit: ("return 1", "return 3"), edited: "m" },
    Case { language: "C#", path: "a.cs",
        base: "class C {\n    int M() {\n        return 1;\n    }\n    int F() {\n        return 2;\n    }\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("    int F", "    // between\n\n    int F")],
        whitespace: &[("return 1;", "return  1 ;"), ("F() {", "F(){")],
        edit: ("return 1", "return 3"), edited: "C.M" },
    Case { language: "C++", path: "a.cpp",
        base: "class C {\npublic:\n    int m() {\n        return 1;\n    }\n};\n\nint f() {\n    return 2;\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("\nint f", "\n/* between */\n\nint f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "COBOL", path: "a.cob",
        base: "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DEMO.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           DISPLAY \"ONE\".\n       OTHER-PARA.\n           DISPLAY \"TWO\".\n",
        comment: &[("           DISPLAY \"ONE\".", "      *> note\n           DISPLAY \"ONE\"."), ("       OTHER-PARA.", "           *> between\n       OTHER-PARA.")],
        whitespace: &[("DISPLAY \"ONE\".", "DISPLAY  \"ONE\" ."), ("       OTHER-PARA.", "\n       OTHER-PARA.")],
        edit: ("\"ONE\"", "\"THREE\""), edited: "DEMO.MAIN-PARA" },
    Case { language: "CUE", path: "a.cue",
        base: "package p\n\na: {\n\tx: 1\n}\n\nb: {\n\ty: 2\n}\n",
        comment: &[("\tx: 1", "\t// note\n\tx: 1"), ("\nb: {", "\n// between\n\nb: {")],
        whitespace: &[("x: 1", "x:  1"), ("b: {", "b:{")],
        edit: ("x: 1", "x: 3"), edited: "a.x" },
    Case { language: "Clojure", path: "a.clj",
        base: "(ns demo.core)\n\n(defn m []\n  1)\n\n(defn f []\n  2)\n",
        comment: &[("  1)", "  ; note\n  1)"), ("\n(defn f", "\n;; between\n\n(defn f")],
        whitespace: &[("(defn m []", "(defn m  [ ]"), ("  1)", "  1 )")],
        edit: ("  1)", "  3)"), edited: "m" },
    Case { language: "ClojureScript", path: "a.cljs",
        base: "(ns demo.core)\n\n(defn m []\n  1)\n\n(defn f []\n  2)\n",
        comment: &[("  1)", "  ; note\n  1)"), ("\n(defn f", "\n;; between\n\n(defn f")],
        whitespace: &[("(defn m []", "(defn m  [ ]"), ("  1)", "  1 )")],
        edit: ("  1)", "  3)"), edited: "m" },
    Case { language: "Common Lisp", path: "a.lisp",
        base: "(defun m ()\n  1)\n\n(defun f ()\n  2)\n",
        comment: &[("  1)", "  ; note\n  1)"), ("\n(defun f", "\n#| between |#\n\n(defun f")],
        whitespace: &[("(defun m ()", "(defun m  ( )"), ("  1)", "  1 )")],
        edit: ("  1)", "  3)"), edited: "m" },
    Case { language: "Dart", path: "a.dart",
        base: "class C {\n  int m() {\n    return 1;\n  }\n}\n\nint f() {\n  return 2;\n}\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("\nint f", "\n// between\n\nint f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "DreamMaker", path: "a.dm",
        base: "/proc/m()\n\treturn 1\n\n/proc/f()\n\treturn 2\n",
        comment: &[("\treturn 1", "\t// note\n\treturn 1"), ("\n/proc/f", "\n// between\n\n/proc/f")],
        whitespace: &[("return 1", "return  1  "), ("\n/proc/f", "\n\n/proc/f")],
        edit: ("return 1", "return 3"), edited: "m" },
    Case { language: "Elixir", path: "a.ex",
        base: "defmodule M do\n  def m do\n    1\n  end\n\n  def f do\n    2\n  end\nend\n",
        comment: &[("    1\n", "    # note\n    1\n"), ("\n  def f", "\n  # between\n\n  def f")],
        whitespace: &[("    1\n", "    1  \n"), ("def f do", "def  f  do")],
        edit: ("    1\n", "    3\n"), edited: "M.m" },
    Case { language: "Erlang", path: "a.erl",
        base: "-module(a).\n\nm() ->\n    1.\n\nf() ->\n    2.\n",
        comment: &[("    1.", "    % note\n    1."), ("\nf() ->", "\n%% between\n\nf() ->")],
        whitespace: &[("m() ->", "m()->"), ("    1.", "    1 .")],
        edit: ("    1.", "    3."), edited: "m" },
    Case { language: "F#", path: "a.fs",
        base: "module M\n\nlet m () =\n    1\n\nlet f () =\n    2\n",
        comment: &[("    1\n", "    // note\n    1\n"), ("\nlet f", "\n(* between *)\n\nlet f")],
        whitespace: &[("let m () =", "let m ()  ="), ("    1\n", "    1   \n")],
        edit: ("    1\n", "    3\n"), edited: "m" },
    Case { language: "Fortran", path: "a.f90",
        base: "module demo\ncontains\n  function m() result(r)\n    integer :: r\n    r = 1\n  end function m\n  function f() result(r)\n    integer :: r\n    r = 2\n  end function f\nend module demo\n",
        comment: &[("    r = 1", "    ! note\n    r = 1"), ("  function f", "  ! between\n\n  function f")],
        whitespace: &[("r = 1", "r=1"), ("integer :: r\n    r = 2", "integer  ::  r\n    r = 2")],
        edit: ("r = 1", "r = 3"), edited: "demo.m" },
    Case { language: "Fortran", path: "a.f",
        base: "      PROGRAM P\n      X = 1\n      CALL S\n      END\n      SUBROUTINE S\n      Y = 2\n      END\n",
        comment: &[("      X = 1", "C     note\n      X = 1"), ("      SUBROUTINE S", "* between\n\n      SUBROUTINE S")],
        whitespace: &[("X = 1", "X  =  1"), ("      SUBROUTINE S", "\n      SUBROUTINE S")],
        edit: ("X = 1", "X = 3"), edited: "P" },
    Case { language: "GDScript", path: "a.gd",
        base: "extends Node\n\nfunc m():\n\treturn 1\n\nfunc f():\n\treturn 2\n",
        comment: &[("\treturn 1", "\t# note\n\treturn 1"), ("\nfunc f", "\n# between\n\nfunc f")],
        whitespace: &[("return 1", "return  1"), ("func f():", "func f() :"), ("\nfunc f", "\n\nfunc f")],
        edit: ("return 1", "return 3"), edited: "a.m" },
    Case { language: "Go", path: "a.go",
        base: "package p\n\ntype T struct{}\n\nfunc (t T) M() int {\n\treturn 1\n}\n\nfunc F() int {\n\treturn 2\n}\n",
        comment: &[("\treturn 1", "\t// note\n\treturn 1"), ("\nfunc F", "\n// between\n\nfunc F")],
        whitespace: &[("return 1", "return  1"), ("F() int {", "F() int{"), ("\nfunc F", "\n\n\nfunc F")],
        edit: ("return 1", "return 3"), edited: "T.M" },
    Case { language: "Groovy", path: "a.groovy",
        base: "class C {\n    int m() {\n        return 1\n    }\n    int f() {\n        return 2\n    }\n}\n",
        comment: &[("        return 1", "        // note\n        return 1"), ("    int f", "    /* between */\n\n    int f")],
        whitespace: &[("return 1", "return  1"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "HCL", path: "a.tf",
        base: "resource \"a\" \"b\" {\n  x = 1\n}\n\nresource \"c\" \"d\" {\n  y = 2\n}\n",
        comment: &[("  x = 1", "  # note\n  x = 1"), ("\nresource \"c\"", "\n// between\n\nresource \"c\"")],
        whitespace: &[("x = 1", "x  =  1"), ("\nresource \"c\"", "\n\nresource \"c\"")],
        edit: ("x = 1", "x = 3"), edited: "resource.a.b" },
    Case { language: "Haskell", path: "a.hs",
        base: "module A where\n\nm :: Int\nm = 1\n\nf :: Int\nf = 2\n",
        comment: &[("m = 1", "-- note\nm = 1"), ("\nf :: Int", "\n{- between -}\n\nf :: Int")],
        whitespace: &[("m = 1", "m  =  1"), ("\nf :: Int", "\n\nf :: Int")],
        edit: ("m = 1", "m = 3"), edited: "m" },
    Case { language: "Java", path: "a.java",
        base: "class C {\n    int m() {\n        return 1;\n    }\n\n    int f() {\n        return 2;\n    }\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("    int f", "    // between\n\n    int f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "JavaScript", path: "a.js",
        base: "class C {\n  m() {\n    return 1;\n  }\n}\n\nfunction f() {\n  return 2;\n}\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("\nfunction f", "\n// between\n\nfunction f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "Julia", path: "a.jl",
        base: "module A\n\nfunction m()\n    return 1\nend\n\nfunction f()\n    return 2\nend\n\nend\n",
        comment: &[("    return 1", "    # note\n    return 1"), ("\nfunction f", "\n#= between =#\n\nfunction f")],
        whitespace: &[("return 1", "return  1"), ("function f()", "function f( )")],
        edit: ("return 1", "return 3"), edited: "A.m" },
    Case { language: "Kotlin", path: "a.kt",
        base: "class C {\n    fun m(): Int {\n        return 1\n    }\n}\n\nfun f(): Int {\n    return 2\n}\n",
        comment: &[("        return 1", "        // note\n        return 1"), ("\nfun f", "\n// between\n\nfun f")],
        whitespace: &[("return 1", "return  1"), ("f(): Int {", "f():Int{")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "Liquid", path: "a.liquid",
        base: "{% capture one %}\n  One\n{% endcapture %}\n\n{% capture two %}\n  Two\n{% endcapture %}\n",
        comment: &[("  One\n", "  {% comment %} note {% endcomment %}\n  One\n")],
        whitespace: &[("  One\n", "  One   \n"), ("\n{% capture two", "\n\n{% capture two")],
        edit: ("One\n", "Three\n"), edited: "a" },
    Case { language: "Lua", path: "a.lua",
        base: "local M = {}\n\nfunction M.m()\n  return 1\nend\n\nfunction f()\n  return 2\nend\n",
        comment: &[("  return 1", "  -- note\n  return 1"), ("\nfunction f", "\n--[[ between ]]\n\nfunction f")],
        whitespace: &[("return 1", "return  1"), ("function f()", "function f ()")],
        edit: ("return 1", "return 3"), edited: "M.m" },
    Case { language: "MSBuild Project", path: "a.csproj",
        base: "<Project>\n  <Target Name=\"A\">\n    <Message Text=\"one\" />\n  </Target>\n  <Target Name=\"B\">\n    <Message Text=\"two\" />\n  </Target>\n</Project>\n",
        comment: &[("    <Message Text=\"one\" />", "    <!-- note -->\n    <Message Text=\"one\" />")],
        whitespace: &[("<Message Text=\"one\" />", "<Message  Text=\"one\"/>"), ("  <Target Name=\"B\">", "\n  <Target Name=\"B\">")],
        edit: ("\"one\"", "\"three\""), edited: "a" },
    Case { language: "Markdown", path: "a.md",
        // Adding a comment adds an HTML block, which can end a list item, so
        // only edits inside an existing comment are left out: see
        // `markdown_comment_text_edits_change_no_key`.
        base: "# Title\n\n## One\n\nAlpha text.\n\n## Two\n\nBeta text.\n",
        comment: &[],
        whitespace: &[("Alpha text.", "Alpha  text.  ")],
        edit: ("Alpha", "Gamma"), edited: "One" },
    Case { language: "OCaml", path: "a.ml",
        base: "let m () =\n  1\n\nlet f () =\n  2\n",
        comment: &[("  1\n", "  (* note *)\n  1\n"), ("\nlet f", "\n(* between *)\n\nlet f")],
        whitespace: &[("let m () =", "let m ( ) ="), ("  1\n", "  1  \n")],
        edit: ("  1\n", "  3\n"), edited: "m" },
    Case { language: "Objective-C", path: "a.m",
        base: "@implementation C\n- (int)m {\n    return 1;\n}\n@end\n\nint f(void) {\n    return 2;\n}\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("\nint f", "\n/* between */\n\nint f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f(void) {", "f(void){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "PHP", path: "a.php",
        base: "<?php\nclass C {\n    function m() {\n        return 1;\n    }\n}\n\nfunction f() {\n    return 2;\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("\nfunction f", "\n# between\n\nfunction f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "Pascal", path: "a.pas",
        base: "unit A;\ninterface\nimplementation\nfunction M: Integer;\nbegin\n  Result := 1;\nend;\n\nfunction F: Integer;\nbegin\n  Result := 2;\nend;\nend.\n",
        comment: &[("  Result := 1;", "  { note }\n  Result := 1;"), ("\nfunction F", "\n// between\n\nfunction F")],
        whitespace: &[("Result := 1;", "Result  :=  1 ;"), ("\nfunction F", "\n\nfunction F")],
        edit: ("Result := 1", "Result := 3"), edited: "M" },
    Case { language: "Perl", path: "a.pl",
        base: "package A;\n\nsub m {\n    return 1;\n}\n\nsub f {\n    return 2;\n}\n\n1;\n",
        comment: &[("    return 1;", "    # note\n    return 1;"), ("\nsub f", "\n# between\n\nsub f")],
        whitespace: &[("return 1;", "return  1 ;"), ("sub f {", "sub f{")],
        edit: ("return 1", "return 3"), edited: "A.m" },
    Case { language: "PowerShell", path: "a.ps1",
        base: "function M {\n    return 1\n}\n\nfunction F {\n    return 2\n}\n",
        comment: &[("    return 1", "    # note\n    return 1"), ("\nfunction F", "\n<# between #>\n\nfunction F")],
        whitespace: &[("return 1", "return  1"), ("function F {", "function F\t{"), ("\nfunction F", "\n\n\nfunction F")],
        edit: ("return 1", "return 3"), edited: "M" },
    Case { language: "Protocol Buffers", path: "a.proto",
        base: "syntax = \"proto3\";\n\nmessage A {\n  int32 x = 1;\n}\n\nmessage B {\n  int32 y = 2;\n}\n",
        comment: &[("  int32 x = 1;", "  // note\n  int32 x = 1;"), ("\nmessage B", "\n/* between */\n\nmessage B")],
        whitespace: &[("int32 x = 1;", "int32  x=1 ;"), ("message B {", "message B{")],
        edit: ("x = 1", "x = 3"), edited: "A" },
    Case { language: "Python", path: "a.py",
        base: "class C:\n    def m(self):\n        return 1\n\n\ndef f():\n    return 2\n",
        comment: &[("        return 1", "        # note\n        return 1"), ("\ndef f", "\n# between\n\ndef f")],
        whitespace: &[("return 1", "return  1"), ("def f():", "def f( ):"), ("\ndef f", "\n\n\ndef f")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "R", path: "a.R",
        base: "m <- function() {\n  1\n}\n\nf <- function() {\n  2\n}\n",
        comment: &[("  1\n", "  # note\n  1\n"), ("\nf <-", "\n# between\n\nf <-")],
        whitespace: &[("m <- function() {", "m<-function(){"), ("  1\n", "  1  \n")],
        edit: ("  1\n", "  3\n"), edited: "m" },
    Case { language: "Razor", path: "a.cshtml",
        base: "@functions {\n    int M() {\n        return 1;\n    }\n    int F() {\n        return 2;\n    }\n}\n<p>@M()</p>\n",
        comment: &[("        return 1;", "        @* note *@\n        return 1;"), ("<p>", "@* between *@\n<p>")],
        whitespace: &[("return 1;", "return  1 ;"), ("F() {", "F(){")],
        edit: ("return 1", "return 3"), edited: "a.M" },
    Case { language: "Robot Framework", path: "a.robot",
        base: "*** Keywords ***\nDo One\n    Log    one\n\nDo Two\n    Log    two\n",
        comment: &[("    Log    one", "    # note\n    Log    one"), ("\nDo Two", "\n# between\n\nDo Two")],
        whitespace: &[("Log    one", "Log      one  "), ("\nDo Two", "\n\nDo Two")],
        edit: ("one\n", "three\n"), edited: "Do One" },
    Case { language: "Ruby", path: "a.rb",
        base: "class C\n  def m\n    1\n  end\nend\n\ndef f\n  2\nend\n",
        comment: &[("    1\n", "    # note\n    1\n"), ("\ndef f", "\n=begin\nbetween\n=end\n\ndef f")],
        whitespace: &[("    1\n", "    1  \n"), ("def f", "def  f")],
        edit: ("    1\n", "    3\n"), edited: "C.m" },
    Case { language: "Rust", path: "a.rs",
        base: "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n\nfn f(){\n    let _ = 2;\n}\n",
        comment: &[("        1\n", "        // note\n        1\n"), ("\nfn f", "\n// between\n\nfn f")],
        whitespace: &[("fn f(){", "fn f() {"), ("let _ = 2;", "let _=2 ;")],
        edit: ("        1\n", "        3\n"), edited: "S.m" },
    Case { language: "SQL", path: "a.sql",
        base: "CREATE TABLE a (\n  x INT\n);\n\nCREATE VIEW v AS SELECT 1 AS y;\n",
        comment: &[("  x INT", "  -- note\n  x INT"), ("\nCREATE VIEW", "\n/* between */\n\nCREATE VIEW")],
        whitespace: &[("x INT", "x  INT"), ("SELECT 1 AS y", "SELECT  1  AS  y")],
        edit: ("SELECT 1", "SELECT 3"), edited: "v" },
    Case { language: "Scala", path: "a.scala",
        base: "class C {\n  def m(): Int = {\n    1\n  }\n}\n\nobject O {\n  def f(): Int = 2\n}\n",
        comment: &[("    1\n", "    // note\n    1\n"), ("\nobject O", "\n/* between */\n\nobject O")],
        whitespace: &[("def m(): Int = {", "def m():Int={"), ("    1\n", "    1  \n")],
        edit: ("    1\n", "    3\n"), edited: "C.m" },
    Case { language: "Blood", path: "a.blood",
        base: "namespace app\n\n@derive(Eq)\nstruct Item {\n    val: i32,\n}\n\nfn compute() -> i32 {\n    1\n}\n\nfn other() -> i32 {\n    2\n}\n",
        comment: &[("    1\n", "    // note\n    1\n"), ("\nfn other", "\n// between\n\nfn other")],
        whitespace: &[("fn compute() -> i32 {", "fn compute()->i32{"), ("    2\n", "    2  \n")],
        edit: ("    1\n", "    3\n"), edited: "app.compute" },
    Case { language: "Solidity", path: "a.sol",
        base: "pragma solidity ^0.8.0;\n\ncontract C {\n    function m() public pure returns (uint) {\n        return 1;\n    }\n\n    function f() public pure returns (uint) {\n        return 2;\n    }\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("    function f", "    /* between */\n\n    function f")],
        whitespace: &[("return 1;", "return  1 ;"), ("returns (uint) {\n        return 2", "returns(uint){\n        return 2")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "Svelte", path: "a.svelte",
        base: "<script>\n  function m() {\n    return 1;\n  }\n  function f() {\n    return 2;\n  }\n</script>\n\n<p>{m()}</p>\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("<p>", "<!-- between -->\n<p>")],
        whitespace: &[("return 1;", "return  1;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "m" },
    Case { language: "Swift", path: "a.swift",
        base: "class C {\n    func m() -> Int {\n        return 1\n    }\n}\n\nfunc f() -> Int {\n    return 2\n}\n",
        comment: &[("        return 1", "        // note\n        return 1"), ("\nfunc f", "\n/* between */\n\nfunc f")],
        whitespace: &[("return 1", "return  1"), ("f() -> Int {", "f()->Int{")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "SystemVerilog", path: "a.sv",
        base: "module a;\n  function int m();\n    return 1;\n  endfunction\n  function int f();\n    return 2;\n  endfunction\nendmodule\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("  function int f", "  /* between */\n  function int f")],
        whitespace: &[("return 1;", "return  1 ;"), ("function int f();", "function int f ( ) ;")],
        edit: ("return 1", "return 3"), edited: "a.m" },
    Case { language: "TypeScript", path: "a.ts",
        base: "class C {\n  m(): number {\n    return 1;\n  }\n}\n\nfunction f(): number {\n  return 2;\n}\n",
        comment: &[("    return 1;", "    // note\n    return 1;"), ("\nfunction f", "\n// between\n\nfunction f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f(): number {", "f():number{")],
        edit: ("return 1", "return 3"), edited: "C.m" },
    Case { language: "Verilog", path: "a.v",
        base: "module a(input x);\n  wire y;\n  assign y = 1;\nendmodule\n\nmodule b(input z);\n  wire w;\nendmodule\n",
        comment: &[("  assign y = 1;", "  // note\n  assign y = 1;"), ("\nmodule b", "\n/* between */\n\nmodule b")],
        whitespace: &[("assign y = 1;", "assign  y=1 ;"), ("module b(input z);", "module b ( input z ) ;")],
        edit: ("y = 1", "y = 3"), edited: "a" },
    Case { language: "Visual Basic .NET", path: "a.vb",
        base: "Class C\n    Function M() As Integer\n        Return 1\n    End Function\n    Function F() As Integer\n        Return 2\n    End Function\nEnd Class\n",
        comment: &[("        Return 1", "        ' note\n        Return 1"), ("    Function F", "    ' between\n\n    Function F")],
        whitespace: &[("Return 1", "Return  1  "), ("    Function F", "\n    Function F")],
        edit: ("Return 1", "Return 3"), edited: "C.M" },
    Case { language: "Vue", path: "a.vue",
        base: "<template>\n  <p>{{ m() }}</p>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n    f() {\n      return 2;\n    },\n  },\n};\n</script>\n",
        comment: &[("      return 1;", "      // note\n      return 1;"), ("<script>", "<!-- between -->\n<script>")],
        whitespace: &[("return 1;", "return  1;"), ("f() {", "f(){")],
        edit: ("return 1", "return 3"), edited: "m" },
    Case { language: "XAML", path: "a.xaml",
        base: "<Window x:Class=\"A.Main\" xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml/presentation\" xmlns:x=\"http://schemas.microsoft.com/winfx/2006/xaml\">\n  <Button x:Name=\"One\" Content=\"one\" />\n  <Button x:Name=\"Two\" Content=\"two\" />\n</Window>\n",
        comment: &[("  <Button x:Name=\"One\"", "  <!-- note -->\n  <Button x:Name=\"One\"")],
        whitespace: &[("Content=\"one\" />", "Content=\"one\"/>"), ("  <Button x:Name=\"Two\"", "\n  <Button  x:Name=\"Two\"")],
        edit: ("\"one\"", "\"three\""), edited: "a" },
    Case { language: "YAML", path: "a.yaml",
        base: "a:\n  x: 1\nb:\n  y: 2\n",
        comment: &[("  x: 1", "  # note\n  x: 1"), ("\nb:", "\n# between\nb:")],
        whitespace: &[("x: 1", "x:   1  "), ("\nb:", "\n\nb:")],
        edit: ("x: 1", "x: 3"), edited: "a" },
    Case { language: "Zig", path: "a.zig",
        base: "const S = struct {\n    fn m() i32 {\n        return 1;\n    }\n};\n\nfn f() i32 {\n    return 2;\n}\n",
        comment: &[("        return 1;", "        // note\n        return 1;"), ("\nfn f", "\n// between\n\nfn f")],
        whitespace: &[("return 1;", "return  1 ;"), ("f() i32 {", "f() i32{")],
        edit: ("return 1", "return 3"), edited: "S.m" },
    Case { language: "Zsh", path: "a.zsh",
        base: "m() {\n  echo 1\n}\n\nf() {\n  echo 2\n}\n",
        comment: &[("  echo 1", "  # note\n  echo 1"), ("\nf()", "\n# between\n\nf()")],
        whitespace: &[("echo 1", "echo  1"), ("f() {", "f()  {"), ("\nf()", "\n\n\nf()")],
        edit: ("echo 1", "echo 3"), edited: "m" },
];

#[test]
fn every_semantic_language_ignores_comments_and_whitespace() {
    let mut failures = Vec::new();
    for case in CASES {
        if let Err(panic) = std::panic::catch_unwind(|| check(case)) {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            failures.push(message);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

// Each edit decorates one declaration: only that declaration's decoration
// key changes, never its signature or body, nor any other declaration.
#[test]
fn attributes_decorators_annotations_and_doc_comments_have_their_own_key() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str, (&str, &str), &str)] = &[
        ("Rust", "a.rs", "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n",
            ("    fn m", "    #[inline]\n    fn m"), "S.m"),
        ("Rust", "a.rs", "struct S;\n\nimpl S {\n    fn m(&self) -> i32 {\n        1\n    }\n}\n",
            ("    fn m", "    /// Docs.\n    fn m"), "S.m"),
        ("Rust", "a.rs", "#[derive(Debug)]\nstruct S;\n\nfn f() {}\n",
            ("#[derive(Debug)]", "#[derive(Debug, Clone)]"), "S"),
        ("Go", "a.go", "package p\n\nfunc F() int {\n\treturn 2\n}\n",
            ("\nfunc F", "\n// F returns two.\nfunc F"), "F"),
        ("Python", "a.py", "class C:\n    def m(self):\n        return 1\n",
            ("    def m", "    @staticmethod\n    def m"), "C.m"),
        ("Java", "a.java", "class C {\n    int m() {\n        return 1;\n    }\n}\n",
            ("    int m", "    @Override\n    int m"), "C.m"),
        ("Java", "a.java", "class C {\n    int m() {\n        return 1;\n    }\n}\n",
            ("    int m", "    /** Docs. */\n    int m"), "C.m"),
        ("TypeScript", "a.ts", "class C {\n  m(): number {\n    return 1;\n  }\n}\n",
            ("  m()", "  @log\n  m()"), "C.m"),
        ("TypeScript", "a.ts", "export function f(): number {\n  return 1;\n}\n",
            ("export function", "/** Docs. */\nexport function"), "f"),
        ("C#", "a.cs", "class C {\n    int M() {\n        return 1;\n    }\n}\n",
            ("    int M", "    [Obsolete]\n    int M"), "C.M"),
    ];
    for &(language, path, base, (from, to), name) in cases {
        let replies = parse(
            language,
            path,
            &[base.to_owned(), base.replacen(from, to, 1)],
        );
        let (before, after) = (&replies[0], &replies[1]);
        assert_eq!(names(before), names(after), "{language} {to:?}");
        assert_eq!(changed(before, after), vec![name], "{language} {to:?}");
        let key = |reply: &Reply| {
            reply
                .entities
                .iter()
                .find(|(_, n, _)| n == name)
                .unwrap()
                .2
                .clone()
        };
        let (old, new) = (key(before), key(after));
        assert_eq!(old["signature"], new["signature"], "{language} {to:?}");
        assert_eq!(old["body"], new["body"], "{language} {to:?}");
        assert_ne!(old["decoration"], new["decoration"], "{language} {to:?}");
    }
}

// Changes the keys must NOT hide: whitespace or a comment marker inside a
// string, a statement moved by indentation, and operators that only spacing
// told apart. A Go comment separated from a declaration by a blank line is
// not its documentation.
#[test]
fn real_changes_still_change_the_key() {
    #[rustfmt::skip]
    let changes: &[(&str, &str, &str, (&str, &str))] = &[
        ("Go", "a.go", "package p\n\nfunc F() string {\n\treturn \"a b\"\n}\n", ("\"a b\"", "\"a  b\"")),
        ("Go", "a.go", "package p\n\nfunc F() string {\n\treturn \"a\"\n}\n", ("\"a\"", "\"a // b\"")),
        ("Rust", "a.rs", "fn f() -> &'static str {\n    \"a b\"\n}\n", ("\"a b\"", "\"a  b\"")),
        ("Python", "a.py", "def f(x):\n    if x:\n        a()\n    b()\n", ("    b()", "        b()")),
        ("C", "a.c", "int f(int a, int b) {\n    return a - -b;\n}\n", ("a - -b", "a --b")),
        ("Apex", "Foo.cls", "public class Foo {\n    public String m() {\n        return 'a b';\n    }\n}\n", ("'a b'", "'a  b'")),
        ("GDScript", "a.gd", "func f(x):\n\tif x:\n\t\ta()\n\tb()\n", ("\tb()", "\t\tb()")),
        ("Robot Framework", "a.robot", "*** Keywords ***\nDo One\n    Log    one two\n", ("one two", "one    two")),
    ];
    for &(language, path, base, (from, to)) in changes {
        assert!(
            reported(language, path, base, &base.replacen(from, to, 1)),
            "{language}: {from:?} -> {to:?} changed no key"
        );
    }
    let base = "package p\n\nfunc F() int {\n\treturn 2\n}\n";
    let replies = parse(
        "Go",
        "a.go",
        &[
            base.to_owned(),
            base.replacen("\nfunc F", "\n// loose\n\nfunc F", 1),
        ],
    );
    assert_eq!(changed(&replies[0], &replies[1]), Vec::<&str>::new());
    assert_eq!(replies[0].module, replies[1].module);
}

// Comments that tools read, and text that only looks like a comment, still
// change a key (the module key when no declaration holds them).
#[test]
fn directives_and_markup_text_still_change_a_key() {
    #[rustfmt::skip]
    let changes: &[(&str, &str, &str, (&str, &str))] = &[
        ("Go", "a.go", "//go:build linux\n\npackage p\n\nfunc F() {}\n", ("linux", "darwin")),
        ("Go", "a.go", "// +build linux\n\npackage p\n\nfunc F() {}\n", ("linux", "darwin")),
        ("Go", "a.go", "package p\n\n// #include <stdio.h>\nimport \"C\"\n\nfunc F() {}\n", ("stdio.h", "stdlib.h")),
        ("Go", "a.go", "package p\n\n//go:noinline\nfunc F() {}\n", ("noinline", "nosplit")),
        ("TypeScript", "a.ts", "/// <reference types=\"node\" />\nexport function f(): number {\n  return 1;\n}\n", ("node", "deno")),
        ("TypeScript", "a.ts", "export function f(): number {\n  // @ts-ignore\n  return g();\n}\n", ("@ts-ignore", "@ts-expect-error")),
        ("TypeScript", "a.ts", "//  @ts-nocheck\nexport function f(): number {\n  return 1;\n}\n", ("@ts-nocheck", "@ts-check")),
        ("Pascal", "a.pas", "unit A;\ninterface\nimplementation\nfunction M: string;\nbegin\n  Result := 'C:\\' + ' // old';\nend;\nend.\n", ("old", "new")),
        ("Bash", "a.sh", "#!/bin/bash\nf() {\n  echo 1\n}\n", ("bash", "zsh")),
        ("Python", "a.py", "# -*- coding: utf-8 -*-\ndef f():\n    return 1\n", ("utf-8", "latin-1")),
        ("PowerShell", "a.ps1", "#Requires -Version 5\nfunction M {\n    return 1\n}\n", ("5", "7")),
        ("Vue", "a.vue", "<template>\n  <p>see https://one.example</p>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n  },\n};\n</script>\n", ("one.example", "two.example")),
        ("Svelte", "a.svelte", "<script>\n  function m() {\n    return 1;\n  }\n</script>\n\n<p>see https://one.example</p>\n", ("one.example", "two.example")),
        ("Astro", "a.astro", "---\nfunction m() {\n  return 1;\n}\n---\n<p>see https://one.example</p>\n", ("one.example", "two.example")),
        ("Razor", "a.cshtml", "@functions {\n    int M() {\n        return 1;\n    }\n}\n<p>see https://one.example</p>\n", ("one.example", "two.example")),
        ("Liquid", "a.liquid", "{% capture one %}\n  {{ \"hello world\" }}\n{% endcapture %}\n", ("\"hello world\"", "\"hello  world\"")),
        ("Blade", "a.blade.php", "@section('one')\n  {{ \"hello world\" }}\n@endsection\n", ("\"hello world\"", "\"hello  world\"")),
        ("Common Lisp", "a.lisp", "(defun f () (list #\\; 1))\n\n(defun g () 2)\n", ("; 1))", "; 2))")),
        ("Common Lisp", "a.lisp", "(defun f () #| outer #| inner |# ; outer |# 1)\n\n(defun g () 2)\n", ("|# 1)", "|# 2)")),
        ("GDScript", "a.gd", "func f():\n\treturn '''\n# old\n'''\n", ("old", "new")),
        ("MSBuild Project", "a.csproj", "<Project><PropertyGroup><Data><![CDATA[\n<!-- old -->\n]]></Data></PropertyGroup></Project>\n", ("old", "new")),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn {\"\n// old\n\"}\n", ("old", "new")),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return $/https://one.example/$\n    }\n}\n", ("one.example", "two.example")),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return $/ a // one /$\n    }\n}\n", ("one", "two")),
        ("Markdown", "a.md", "# T\n\n## One\n\nUse `<!-- old -->` here.\n", ("old", "new")),
        ("Markdown", "a.md", "# T\n\n## One\n\nUse `x <!-- old -->` here.\n", ("old", "new")),
        ("Markdown", "a.md", "# T\n\n## One\n\n```html\n<!-- old -->\n```\n", ("old", "new")),
        ("Pascal", "a.pas", "unit A;\ninterface\nimplementation\n{$IFDEF ONE}\nfunction M: Integer;\nbegin\n  Result := 1;\nend;\n{$ENDIF}\nend.\n", ("ONE", "TWO")),
        ("Apex", "Foo.cls", "public class Foo {\n    public Integer m() {\n        /* unclosed\n        return 1;\n    }\n}\n", ("return 1", "return 3")),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <Button x:Name=\"One\" Content='a b' />\n</Window>\n", ("'a b'", "'a  b'")),
    ];
    for &(language, path, base, (from, to)) in changes {
        assert!(
            reported(language, path, base, &base.replacen(from, to, 1)),
            "{language}: {from:?} -> {to:?} changed no key"
        );
    }
}

// A declaration with no body keeps value edits out of its signature key. A
// YAML section's signature (`section server`) spells no source, so the
// parser's signature is compared; a Go field's (`B []int`) does, so the
// source prefix that spells it is keyed, skipping comments.
#[test]
fn bodyless_declarations_report_value_edits_as_body_changes() {
    let base = "server:\n  timeout: 10\n";
    let replies = parse(
        "YAML",
        "a.yaml",
        &[base.to_owned(), base.replacen("10", "20", 1)],
    );
    let key = |reply: &Reply| reply.entities[0].2.clone();
    let (old, new) = (key(&replies[0]), key(&replies[1]));
    assert_eq!(replies[0].entities[0].1, "server");
    assert_eq!(old["signature"], new["signature"]);
    assert_ne!(old["body"], new["body"]);
}

#[test]
fn bodyless_signature_prefix_ignores_comments_and_keeps_type_edits() {
    let base = "package p\n\ntype T struct {\n\tB []int\n}\n";
    let field = |reply: &Reply| {
        reply
            .entities
            .iter()
            .find(|(kind, _, _)| kind == "field")
            .unwrap()
            .2
            .clone()
    };
    let replies = parse(
        "Go",
        "a.go",
        &[
            base.to_owned(),
            base.replacen("B []int", "B /* c */ []int", 1),
            base.replacen("B []int", "B []string", 1),
        ],
    );
    assert_eq!(field(&replies[0]), field(&replies[1]), "comment-only edit");
    assert_ne!(
        field(&replies[0])["signature"],
        field(&replies[2])["signature"],
        "type edit"
    );
}

// One row per verified language: a literal whose text looks like a comment
// changes, and the keys must see it. Both sides must be keyed, so a row
// cannot pass by falling back to the host's text comparison.
#[test]
fn literal_that_looks_like_a_comment_is_content_in_every_verified_language() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("Go", "a.go", "package p\n\nfunc F() string {\n\treturn \"a // OLD\"\n}\n"),
        ("TypeScript", "a.ts", "export function f(): string {\n  return `a /* OLD */`;\n}\n"),
        ("JavaScript", "a.js", "function f() {\n  return '/* OLD */';\n}\n"),
        ("Bash", "a.sh", "f() {\n  echo \"a # OLD\"\n}\n"),
        ("Zsh", "a.zsh", "f() {\n  echo 'a # OLD'\n}\n"),
        ("Python", "a.py", "def f():\n    return \"a # OLD\"\n"),
        ("Rust", "a.rs", "fn f() -> &'static str {\n    \"a // OLD\"\n}\n"),
        ("Perl", "a.pl", "sub f {\n    return \"a # OLD\";\n}\n"),
        ("Ruby", "a.rb", "def f\n  \"a # OLD\"\nend\n"),
        ("Objective-C", "a.m", "int f(void) {\n    puts(\"a // OLD\");\n    return 0;\n}\n"),
        ("Clojure", "a.clj", "(defn f []\n  \"a ; OLD\")\n"),
        ("ClojureScript", "a.cljs", "(defn f []\n  \"a ; OLD\")\n"),
        ("C#", "a.cs", "class C {\n    string M() {\n        return \"a // OLD\";\n    }\n}\n"),
        ("CUE", "a.cue", "package p\n\na: \"x // OLD\"\n"),
        ("Dart", "a.dart", "String f() {\n  return 'a // OLD';\n}\n"),
        ("Elixir", "a.ex", "defmodule M do\n  def f do\n    \"a # OLD\"\n  end\nend\n"),
        ("Erlang", "a.erl", "-module(a).\n\nf() ->\n    \"a % OLD\".\n"),
        ("F#", "a.fs", "module M\n\nlet f () =\n    \"a // OLD\"\n"),
        ("Haskell", "a.hs", "module A where\n\nf :: String\nf = \"a -- OLD\"\n"),
        ("HCL", "a.tf", "resource \"a\" \"b\" {\n  x = \"y # OLD\"\n}\n"),
        ("Java", "a.java", "class C {\n    String m() {\n        return \"a // OLD\";\n    }\n}\n"),
        ("Julia", "a.jl", "function f()\n    return \"a # OLD\"\nend\n"),
        ("Kotlin", "a.kt", "fun f(): String {\n    return \"a // OLD\"\n}\n"),
        ("Lua", "a.lua", "function f()\n  return \"a -- OLD\"\nend\n"),
        ("OCaml", "a.ml", "let f () =\n  \"a (* OLD *)\"\n"),
        ("PHP", "a.php", "<?php\nfunction f() {\n    return \"a // OLD\";\n}\n"),
        ("R", "a.R", "f <- function() {\n  \"a # OLD\"\n}\n"),
        ("Scala", "a.scala", "object O {\n  def f(): String = \"a // OLD\"\n}\n"),
        ("SQL", "a.sql", "CREATE VIEW v AS SELECT 'a -- OLD' AS y;\n"),
        ("Swift", "a.swift", "func f() -> String {\n    return \"a // OLD\"\n}\n"),
        ("Zig", "a.zig", "fn f() []const u8 {\n    return \"a // OLD\";\n}\n"),
        ("C", "a.c", "const char *f(void) {\n    return \"a /* OLD */\";\n}\n"),
        ("C++", "a.cpp", "const char *f() {\n    return \"a // OLD\";\n}\n"),
        ("Solidity", "a.sol", "pragma solidity ^0.8.0;\n\ncontract C {\n    function f() public pure returns (string memory) {\n        return \"a // OLD\";\n    }\n}\n"),
        ("YAML", "a.yaml", "a:\n  x: \"y # OLD\"\n"),
        ("Protocol Buffers", "a.proto", "syntax = \"proto3\";\n\nmessage A {\n  string x = 1 [json_name = \"a // OLD\"];\n}\n"),
        ("Apex", "Foo.cls", "public class Foo {\n    public String m() {\n        return 'a // OLD';\n    }\n}\n"),
        ("Verilog", "a.v", "module a;\n  initial $display(\"a // OLD\");\nendmodule\n"),
        ("SystemVerilog", "a.sv", "module a;\n  initial $display(\"a /* OLD */\");\nendmodule\n"),
        ("Common Lisp", "a.lisp", "(defun f () (list \"a ; OLD\" '|b ; c| #\\;))\n"),
        ("Pascal", "a.pas", "unit A;\ninterface\nimplementation\nfunction M: string;\nbegin\n  Result := 'C:\\' + ' // OLD';\nend;\nend.\n"),
        ("Fortran", "a.f90", "module demo\ncontains\n  function f() result(r)\n    character(len=8) :: r\n    r = 'a ! OLD'\n  end function f\nend module demo\n"),
        ("COBOL", "a.cob", "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DEMO.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           DISPLAY \"A *> OLD\".\n"),
        ("Visual Basic .NET", "a.vb", "Class C\n    Function M() As String\n        Return \"a ' OLD\"\n    End Function\nEnd Class\n"),
        ("GDScript", "a.gd", "func f():\n\treturn \"a # OLD\"\n"),
        ("Robot Framework", "a.robot", "*** Keywords ***\nDo One\n    Log    a # OLD\n"),
    ];
    let mut failures = Vec::new();
    for &(language, path, base) in rows {
        let edited = base.replacen("OLD", "NEW", 1);
        match &try_parse(language, path, &[base.to_owned(), edited])[..] {
            [Some(before), Some(after)]
                if before.module != after.module || !changed(before, after).is_empty() => {}
            [Some(_), Some(_)] => failures.push(format!("{language}: the edit changed no key")),
            _ => failures.push(format!("{language}: not keyed")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// What the tokenizer cannot read with certainty keeps the host's comparison:
// an unclosed literal or comment, Visual Basic interpolation, curly quotes or
// XML literals, and a tree with syntax errors.
#[test]
fn uncertain_sources_get_no_keys() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str)] = &[
        ("Apex", "Foo.cls", "public class Foo {\n    public String m() {\n        return 'a // b;\n    }\n}\n"),
        ("Apex", "Foo.cls", "public class Foo {\n    /* never closed\n    public Integer m() { return 1; }\n}\n"),
        ("Pascal", "a.pas", "unit A;\nimplementation\nfunction M: string;\nbegin\n  Result := '''\n  // text\n  ''';\nend;\nend.\n"),
        ("Visual Basic .NET", "a.vb", "Class C\n    Function M() As String\n        Return $\"{x}' b\"\n    End Function\nEnd Class\n"),
        ("Visual Basic .NET", "a.vb", "Class C\n    Function M() As Object\n        Return <a>it's</a>\n    End Function\nEnd Class\n"),
        ("Common Lisp", "a.lisp", "(defun f () #| never closed\n  1)\n"),
        ("Robot Framework", "a.robot", "*** Keywords ***\nDo One\n    Log    a\\    # b\n"),
        ("Go", "a.go", "package p\n\nfunc F() int {\n\treturn (1\n}\n"),
    ];
    for &(language, path, source) in cases {
        let replies = try_parse(language, path, &[source.to_owned()]);
        assert!(
            replies[0].is_none(),
            "{language}: keyed an uncertain source: {source:?}"
        );
    }
}

// Inner doc comments, Robot cell text, Verilog synthesis pragmas, tool keys
// such as `typed:` and fixed-form Fortran are content; prose comments such as
// a multi-line doc block, `TODO:`, a URL or a first word like `Type` are not
// directives.
#[test]
fn tool_comments_cells_and_inner_docs() {
    #[rustfmt::skip]
    let real: &[(&str, &str, &str, (&str, &str))] = &[
        ("Rust", "lib.rs", "//! old crate docs\n\npub fn f() {}\n", ("old", "new")),
        ("Robot Framework", "a.robot", "*** Keywords ***\nDo One\n    Log    hello !\n", ("hello !", "hello!")),
        ("Verilog", "a.v", "module a;\n  // synopsys translate_off\n  wire w;\n  // synopsys translate_on\nendmodule\n", ("translate_off", "translate_on")),
        ("SystemVerilog", "a.sv", "module a;\n  /* synopsys full_case */\n  wire w;\nendmodule\n", ("full_case", "parallel_case")),
        ("Fortran", "a.f", "      PROGRAM P\n      X = 1 +\n     !    2\n      END\n", ("2", "3")),
        ("Common Lisp", "a.lisp", "(defun f () '(foo-bar))\n", ("foo-bar", "foo - bar")),
        ("COBOL", "a.cob", "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DEMO.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           COMPUTE X = A-B.\n", ("A-B", "A - B")),
        ("Ruby", "a.rb", "# typed: true\ndef f\n  1\nend\n", ("true", "strict")),
        ("Ruby", "a.rb", "# shareable_constant_value: none\ndef f\n  1\nend\n", ("none", "literal")),
        ("Python", "a.py", "def f():\n    return g()  # pyright: ignore\n", ("pyright", "ruff")),
        ("Lua", "a.lua", "function f()\n  -- luacheck: ignore\n  return 1\nend\n", ("ignore", "push")),
    ];
    for &(language, path, base, (from, to)) in real {
        assert!(
            reported(language, path, base, &base.replacen(from, to, 1)),
            "{language}: {from:?} -> {to:?} changed no key"
        );
    }
    // Fixed-form Fortran is keyed by its own column rules.
    assert!(try_parse("Fortran", "a.f", &["      END\n".to_owned()])[0].is_some());
    #[rustfmt::skip]
    let prose: &[(&str, &str, &str, (&str, &str))] = &[
        ("Java", "a.java", "class C {\n    int m() {\n        /**\n         * Old words.\n         */\n        return 1;\n    }\n}\n", ("Old", "New")),
        ("Go", "a.go", "package p\n\nfunc F() int {\n\t// TODO: old\n\treturn 1\n}\n", ("old", "new")),
        ("Python", "a.py", "def f():\n    # see https://one.example/old\n    return 1\n", ("old", "new")),
        ("Go", "a.go", "package p\n\nfunc F() int {\n\t// Type alias for the old node\n\treturn 1\n}\n", ("old", "new")),
        ("Python", "a.py", "def f():\n    # Coverage of old cases\n    return 1\n", ("old", "new")),
    ];
    for &(language, path, base, (from, to)) in prose {
        let replies = parse(
            language,
            path,
            &[base.to_owned(), base.replacen(from, to, 1)],
        );
        assert_eq!(
            replies[0].module, replies[1].module,
            "{language}: {from:?} -> {to:?}"
        );
        assert_eq!(
            changed(&replies[0], &replies[1]),
            Vec::<&str>::new(),
            "{language}"
        );
    }
}

// SQL executable comments and optimizer hints, symbols that start with
// punctuation, every colon-less tool word (each in a Python comment that is
// added), and prose labels that are only comments.
#[test]
fn hints_symbols_tool_words_and_prose_labels() {
    #[rustfmt::skip]
    let real: &[(&str, &str, &str, (&str, &str))] = &[
        ("SQL", "a.sql", "CREATE VIEW v AS SELECT 1 /*!80000 + 1 */ AS y;\n", ("+ 1", "+ 2")),
        ("SQL", "a.sql", "CREATE VIEW v AS SELECT /*+ INDEX(t i) */ x FROM t;\n", ("INDEX(t i)", "FULL(t)")),
        ("SQL", "a.sql", "CREATE VIEW v AS SELECT --+ INDEX(t i)\n x FROM t;\n", ("INDEX(t i)", "FULL(t)")),
        ("Common Lisp", "a.lisp", "(defun f () (list *global* 1))\n", ("*global*", "* global*")),
        ("Common Lisp", "a.lisp", "(defun f () (g -1))\n", ("-1", "- 1")),
        ("Common Lisp", "a.lisp", "(defun f (&optional x) x)\n", ("&optional x", "& optional x")),
        ("Common Lisp", "a.lisp", "(defun f (xs) `(,@xs))\n", (",@xs", ", @xs")),
        ("COBOL", "a.cob", "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DEMO.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           COMPUTE X = A-1.\n", ("A-1", "A - 1")),
        ("COBOL", "a.cob", "IDENTIFICATION DIVISION.\nPROGRAM-ID. DEMO.\nPROCEDURE DIVISION.\nMAIN-PARA.\n    COMPUTE X = A\n      * B.\n", ("* B", "* C")),
    ];
    for &(language, path, base, (from, to)) in real {
        assert!(
            reported(language, path, base, &base.replacen(from, to, 1)),
            "{language}: {from:?} -> {to:?} changed no key"
        );
    }
    let tool_words = [
        "noqa",
        "nolint",
        "nosec",
        "type: ignore",
        "eslint-disable-next-line no-console",
        "prettier-ignore",
        "istanbul ignore next",
        "pragma: no cover",
        "fmt: off",
        "rustfmt::skip",
        "clang-format off",
        "NOLINT(bugprone)",
        "noinspection PyUnresolved",
        "shellcheck disable=SC2086",
        "coverage:ignore",
        "sourceMappingURL=a.map",
        "pylint: disable=x",
        "mypy: ignore-errors",
        "ruff: noqa",
        "yapf: disable",
        "c8 ignore next",
        "ktlint-disable",
        "NOSONAR",
        "ReSharper disable once x",
        "deno-lint-ignore",
        "biome-ignore lint",
        "stylelint-disable",
    ];
    let base = "def f():\n    return 1\n";
    for word in tool_words {
        let edited = format!("def f():\n    return 1  # {word}\n");
        assert!(
            reported("Python", "a.py", base, &edited),
            "# {word} changed no key"
        );
    }
    #[rustfmt::skip]
    let prose: &[(&str, &str, &str)] = &[
        ("Rust", "a.rs", "fn f() -> i32 {\n    // SAFETY: old\n    1\n}\n"),
        ("Go", "a.go", "package p\n\nfunc F() int {\n\t// Why: old\n\treturn 1\n}\n"),
        ("Python", "a.py", "def f():\n    # Note: old\n    return 1\n"),
        ("Python", "a.py", "def f():\n    # Summary: old\n    return 1\n"),
        ("TypeScript", "a.ts", "export function f(): number {\n  // Global cache for old values\n  return 1;\n}\n"),
        ("JavaScript", "a.js", "function f() {\n  // flow of old data\n  return 1;\n}\n"),
    ];
    for &(language, path, base) in prose {
        let replies = parse(
            language,
            path,
            &[base.to_owned(), base.replacen("old", "new", 1)],
        );
        assert_eq!(replies[0].module, replies[1].module, "{language}: {base:?}");
        assert_eq!(
            changed(&replies[0], &replies[1]),
            Vec::<&str>::new(),
            "{language}"
        );
    }
}

// Spacing around an operator or next to a bracket is not a change in the
// verified table languages; only whitespace that splits or joins a token is.
#[test]
fn operator_spacing_is_not_a_change() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str, (&str, &str))] = &[
        ("Pascal", "a.pas", "unit A;\ninterface\nimplementation\nfunction M: Integer;\nbegin\n  Result := 2-1;\nend;\nend.\n", ("2-1", "2 - 1")),
        ("Visual Basic .NET", "a.vb", "Class C\n    Function M() As Integer\n        Return a+1\n    End Function\nEnd Class\n", ("a+1", "a + 1")),
        ("Apex", "Foo.cls", "public class Foo {\n    public Integer m() {\n        return a*2;\n    }\n}\n", ("a*2", "a * 2")),
        ("Fortran", "a.f90", "program p\n  x=y+1\nend program p\n", ("x=y+1", "x = y + 1")),
        ("Common Lisp", "a.lisp", "(defun f (x) (+ x 1))\n", ("(+ x 1)", "( +  x   1 )")),
    ];
    for &(language, path, base, (from, to)) in cases {
        let replies = parse(
            language,
            path,
            &[base.to_owned(), base.replacen(from, to, 1)],
        );
        assert_eq!(
            replies[0].module, replies[1].module,
            "{language}: {from:?} -> {to:?}"
        );
        assert_eq!(
            changed(&replies[0], &replies[1]),
            Vec::<&str>::new(),
            "{language}"
        );
    }
}

// Co-declared bindings share one span and both report an edit to it; ESLint
// globals in lowercase block comments are directives.
#[test]
fn co_declared_bindings_and_eslint_globals() {
    let base = "package p\n\nvar A, B int\n";
    let replies = parse(
        "Go",
        "a.go",
        &[base.to_owned(), base.replacen("int", "string", 1)],
    );
    let mut got = changed(&replies[0], &replies[1]);
    got.sort();
    assert_eq!(got, vec!["A", "B"]);
    for comment in [
        "/* global window */",
        "/*global window*/",
        "/* exported foo */",
    ] {
        let base = "function f() {\n  return 1;\n}\n";
        let edited = format!("{comment}\nfunction f() {{\n  return 1;\n}}\n");
        assert!(
            reported("JavaScript", "a.js", base, &edited),
            "{comment} changed no key"
        );
    }
}

// Newly keyed markup, template and table languages: a real edit inside text
// that looks like a comment (an attribute value, a literal, a raw element,
// a code block, an escaped or conditional comment) is still reported.
#[test]
fn comment_lookalikes_in_markup_templates_groovy_dreammaker_and_fixed_fortran() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("Vue", "a.vue", "<template>\n  <p title=\"<!-- OLD -->\">x</p>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n  },\n};\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <p>{{ '<!-- OLD -->' }}</p>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n  },\n};\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <p>x</p>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return '// OLD';\n    },\n  },\n};\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <pre>a  OLD</pre>\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n  },\n};\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <!--[if IE]>OLD<![endif]-->\n</template>\n\n<script>\nexport default {\n  methods: {\n    m() {\n      return 1;\n    },\n  },\n};\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <p>x</p>\n</template>\n<style>\n/* OLD */ p { color: red; }\n</style>\n<script>\nexport default { methods: { m() { return 1; } } };\n</script>\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() {\n    return \"<!-- OLD -->\";\n  }\n</script>\n<p>x</p>\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() { return 1; }\n</script>\n<p>{'<!-- OLD -->'}</p>\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() { return 1; }\n</script>\n<p title={`<!-- ${x} OLD -->`}>x</p>\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() { return 1; }\n</script>\n<textarea><!-- OLD --></textarea>\n"),
        ("Astro", "a.astro", "---\nconst a = \"<!-- OLD -->\";\nfunction m() { return a; }\n---\n<p>x</p>\n"),
        ("Astro", "a.astro", "---\nfunction m() { return 1; }\n---\n<p>{\"<!-- OLD -->\"}</p>\n"),
        ("Astro", "a.astro", "---\nfunction m() { return 1; }\n---\n<script>\n  const s = '<!-- OLD -->';\n</script>\n"),
        ("Astro", "a.astro", "---\nfunction m() { return 1; }\n---\n<p data-x='<!-- OLD -->'>x</p>\n"),
        ("Razor", "a.cshtml", "@functions {\n    string M() {\n        return \"@* OLD *@\";\n    }\n}\n<p>x</p>\n"),
        ("Razor", "a.cshtml", "@{\n    var s = \"<!-- OLD -->\";\n}\n<p>@s</p>\n"),
        ("Razor", "a.cshtml", "@foreach (var x in xs)\n{\n    var s = \"<!-- OLD -->\";\n}\n"),
        ("Razor", "a.cshtml", "<p>@@* OLD *@</p>\n"),
        ("Razor", "a.cshtml", "<script>\n  var s = '<!-- OLD -->';\n</script>\n"),
        ("Blade", "a.blade.php", "@section('one')\n  {{ '<!-- OLD -->' }}\n@endsection\n"),
        ("Blade", "a.blade.php", "@section('one')\n  @{{-- OLD --}}\n@endsection\n"),
        ("Blade", "a.blade.php", "@section('one')\n  @php $a = '{{-- OLD --}}'; @endphp\n@endsection\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  {{ '<!-- OLD -->' }}\n{% endcapture %}\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  {% raw %}{% comment %}OLD{% endcomment %}{% endraw %}\n{% endcapture %}\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  {% assign x = '{% # OLD %}' %}\n{% endcapture %}\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  <p title=\"<!-- OLD -->\">x</p>\n{% endcapture %}\n"),
        ("MSBuild Project", "a.csproj", "<Project>\n  <Target Name=\"A\">\n    <Message Text=\"<!-- OLD -->\" />\n  </Target>\n</Project>\n"),
        ("MSBuild Project", "a.csproj", "<Project>\n  <PropertyGroup>\n    <A>a  OLD</A>\n  </PropertyGroup>\n</Project>\n"),
        ("MSBuild Project", "a.csproj", "<Project>\n  <PropertyGroup>\n    <A><![CDATA[<!-- OLD -->]]></A>\n  </PropertyGroup>\n</Project>\n"),
        ("MSBuild Project", "a.csproj", "<?xml version=\"1.0\" OLD?>\n<Project>\n</Project>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <TextBlock Text='<!-- OLD -->' />\n</Window>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <TextBlock>OLD text</TextBlock>\n</Window>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <TextBlock xml:space=\"preserve\">a  OLD</TextBlock>\n</Window>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <Button Content=\"a\"/><!--[if x]>OLD<![endif]-->\n</Window>\n"),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return \"a ${x ? \"// OLD\" : 1}\"\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return (/a \\/\\/ OLD/)\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        def r = /a // OLD/\n        return r\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return a / b // c\n        + OLD\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return '''/* OLD */'''\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    String m() {\n        return $/ a // OLD /$\n    }\n}\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn \"a [g(\"// OLD\")] b\"\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn {\"\n// OLD\n\"}\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn 'icons/OLD//x.dmi'\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\t/* a /* b */ c */ return OLD\n"),
        ("DreamMaker", "a.dm", "#define X \"// OLD\"\n/proc/f()\n\treturn X\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      X = 1 +\n     !    OLD\n      END\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      PRINT *, 'A ! OLD'\n      END\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      PRINT 10\n   10 FORMAT (5H! OLD)\n      END\n"),
        ("Fortran", "a.f", "C$OMP PARALLEL OLD\n      PROGRAM P\n      END\n"),
        ("Fortran", "a.f", "CDIR$ IVDEP OLD\n      PROGRAM P\n      END\n"),
        ("Fortran", "a.f", "      PROGRAM P\nD     PRINT *, OLD\n      END\n"),
        ("Astro", "a.astro", "---\nconst a = `\n---\n<!-- OLD -->`;\nfunction m() { return a; }\n---\n<p>x</p>\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() { return 1; }\n</script>\n{@html \"<!-- OLD -->\"}\n"),
        ("Svelte", "a.svelte", "<script>\n  function m() { return 1; }\n</script>\n<style>\n  /* OLD */ p { color: red; }\n</style>\n"),
        ("Vue", "a.vue", "<template>\n  <p :title=\"'<!-- OLD -->'\">x</p>\n</template>\n<script setup lang=\"ts\">\nconst x: number = 1;\n</script>\n"),
        ("Vue", "a.vue", "<template>\n  <p>x</p>\n</template>\n<script setup lang=\"ts\">\nconst x: string = '// OLD';\n</script>\n"),
        ("Razor", "a.cshtml", "@code {\n    char c = '}';\n    string s = \"<!-- OLD -->\";\n}\n"),
        ("Razor", "a.cshtml", "@code {\n    string s = $\"{x} <!-- OLD -->\";\n}\n"),
        ("Razor", "a.cshtml", "@if (x)\n{\n    <p>it's</p>\n    var s = \"@* OLD *@\";\n}\n"),
        ("Blade", "a.blade.php", "@section('one')\n  @if($x == '<!-- OLD -->') a @endif\n@endsection\n"),
        ("Blade", "a.blade.php", "@section('one')\n  {!! '<!-- OLD -->' !!}\n@endsection\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  {%- comment -%}a{%- endcomment -%}OLD\n{% endcapture %}\n"),
        ("Liquid", "a.liquid", "{% capture one %}\n  {% liquid\n  # note\n  assign x = 'OLD'\n  %}\n{% endcapture %}\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <TextBlock Text=\"{Binding OLD}\" />\n</Window>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <TextBlock Text=\"a&gt;OLD\" />\n</Window>\n"),
        ("MSBuild Project", "a.csproj", "<Project>\n  <Target Name=\"A\" Condition=\"'$(X)' == 'OLD'\" />\n</Project>\n"),
        ("MSBuild Project", "a.csproj", "<Project>\n  <ItemGroup><C Include=\"a;OLD\" /></ItemGroup>\n</Project>\n"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return x ?/a // OLD/ : y\n    }\n}\n"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return \"\"\"\n// OLD\n\"\"\"\n    }\n}\n"),
        ("Groovy", "a.groovy", "#!/usr/bin/env OLD\nclass C {}\n"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        def s = \"${ '}' } // OLD\"\n        return s\n    }\n}\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn \"[ \"]\" ] // OLD\"\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn \"[f('x')] // OLD\"\n"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn \"a\\\" // OLD\"\n"),
        ("DreamMaker", "a.dm", "/obj/item\n\tvar/name = \"// OLD\"\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      CHARACTER*20 S\n      S = 'IT''S ! OLD'\n      END\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      X = 1\n     &  + OLD\n      END\n"),
        ("Fortran", "a.f", "*$OMP BARRIER OLD\n      PROGRAM P\n      END\n"),
        ("Fortran", "a.f", "      PROGRAM P\n      PRINT 10\n   10 FORMAT (3H!AB, 'OLD')\n      END\n"),
    ];
    let mut failures = Vec::new();
    for &(language, path, base) in rows {
        if !reported(language, path, base, &base.replacen("OLD", "NEW", 1)) {
            failures.push(format!("{language}: {base:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// A member's doc comment reports the member only, never its container too;
// a file-level GDScript class with one function reports the function.
#[test]
fn member_doc_comments_and_single_member_files_report_the_member_only() {
    #[rustfmt::skip]
    let cases: &[(&str, &str, &str, (&str, &str), &str)] = &[
        ("Solidity", "a.sol", "pragma solidity ^0.8.0;\n\ncontract C {\n    /// @notice Old words.\n    function m() public pure returns (uint) {\n        return 1;\n    }\n}\n", ("Old", "New"), "C.m"),
        ("Dart", "a.dart", "class C {\n  /// Old [x]\n  int m() => 1;\n}\n", ("Old", "New"), "C.m"),
        ("Kotlin", "a.kt", "class C {\n    /** Old @param x */\n    fun m(x: Int): Int = x\n}\n", ("Old", "New"), "C.m"),
        ("Swift", "a.swift", "class C {\n    /// Old\n    func m() -> Int { return 1 }\n}\n", ("Old", "New"), "C.m"),
        ("Scala", "a.scala", "class C {\n  /** Old @return x */\n  def m(): Int = 1\n}\n", ("Old", "New"), "C.m"),
        ("PHP", "a.php", "<?php\nclass C {\n    /** Old @return int */\n    function m() { return 1; }\n}\n", ("Old", "New"), "C.m"),
        ("Java", "a.java", "class C {\n    /** Old @return x */\n    int m() { return 1; }\n}\n", ("Old", "New"), "C.m"),
        ("GDScript", "a.gd", "func f():\n\treturn 1\n", ("1", "2"), "a.f"),
    ];
    for &(language, path, base, (from, to), name) in cases {
        let replies = parse(
            language,
            path,
            &[base.to_owned(), base.replacen(from, to, 1)],
        );
        assert_eq!(changed(&replies[0], &replies[1]), vec![name], "{language}");
    }
}

// Review cases on markup, script regions, Groovy newlines and hostile input.
#[test]
fn markup_scripts_groovy_newlines_and_hostile_input() {
    #[rustfmt::skip]
    let real: &[(&str, &str, &str, (&str, &str))] = &[
        // Template engines run code inside HTML comments.
        ("Blade", "a.blade.php", "@section('one')\n  <!-- {{ $a }} -->\n@endsection\n", ("$a", "$b")),
        ("Razor", "a.cshtml", "<p>x</p>\n<!-- @Model.A -->\n", ("Model.A", "Model.B")),
        ("Liquid", "a.liquid", "{% capture one %}\n  <!-- {{ a }} -->\n{% endcapture %}\n", ("{{ a }}", "{{ b }}")),
        // Statement boundaries in script regions.
        ("Svelte", "a.svelte", "<script>\n  function f() { return 1; }\n</script>\n<p>x</p>\n", ("return 1;", "return\n1;")),
        ("Vue", "a.vue", "<template>\n  <p>x</p>\n</template>\n<script>\nexport default { methods: { m() { a++\n b } } };\n</script>\n", ("a++\n b", "a\n ++b")),
        // Whitespace between HTML text and tags renders.
        ("Vue", "a.vue", "<template>\n  <p>Hello <b>world</b></p>\n</template>\n<script>\nexport default {};\n</script>\n", ("Hello <b>", "Hello<b>")),
        ("Svelte", "a.svelte", "<p><span>a</span> <span>b</span></p>\n", ("</span> <span>", "</span><span>")),
        // Comments a tool reads.
        ("Vue", "a.vue", "<template>\n  <!--#include virtual=\"a.html\" -->\n</template>\n<script>\nexport default {};\n</script>\n", ("a.html", "b.html")),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <!-- ko if: a -->\n  <Button />\n</Window>\n", ("if: a", "if: b")),
        // Groovy ends statements at newlines.
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return x\n    }\n}\n", ("return x", "return\n        x")),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        a + b\n    }\n}\n", ("a + b", "a\n        + b")),
    ];
    for &(language, path, base, (from, to)) in real {
        assert!(
            reported(language, path, base, &base.replacen(from, to, 1)),
            "{language}: {from:?} -> {to:?} changed no key"
        );
    }
    // An inline comment inside MSBuild text joins the text around it.
    let base =
        "<Project>\n  <PropertyGroup>\n    <Data>ab</Data>\n  </PropertyGroup>\n</Project>\n";
    let replies = parse(
        "MSBuild Project",
        "a.csproj",
        &[base.to_owned(), base.replacen("ab", "a<!-- note -->b", 1)],
    );
    assert_eq!(replies[0].module, replies[1].module);
    assert_eq!(changed(&replies[0], &replies[1]), Vec::<&str>::new());
    // A comment against a tag leaves the tokens as they were without it.
    for (language, path, base, edited) in [
        ("Vue", "a.vue", "<template>\n  <p><b>x</b></p>\n</template>\n<script>\nexport default {};\n</script>\n", "<template>\n  <p><!-- c --><b>x</b></p>\n</template>\n<script>\nexport default {};\n</script>\n"),
        ("XAML", "a.xaml", "<Window x:Class=\"A.Main\">\n  <A/><B/>\n</Window>\n", "<Window x:Class=\"A.Main\">\n  <A/><!-- c --><B/>\n</Window>\n"),
        ("Svelte", "a.svelte", "<p>x</p>\n", "<p><!-- c -->x</p>\n"),
    ] {
        let replies = parse(language, path, &[base.to_owned(), edited.to_owned()]);
        assert_eq!(replies[0].module, replies[1].module, "{language}");
    }
    // A regex in a Svelte expression is not modelled: the edit is reported.
    let svelte = "<p>{/[}]/.test('}') ? '<!-- old -->' : ''}</p>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        svelte,
        &svelte.replacen("old", "new", 1)
    ));
    // Razor control blocks and Astro expressions that hold markup are not
    // modelled, so a comment-only edit beside them is reported.
    for (language, path, base, comment) in [
        (
            "Razor",
            "a.cshtml",
            "@foreach (var x in xs) {\n    <li>@x</li>\n}\n<p>y</p>\n",
            "@* c *@",
        ),
        (
            "Astro",
            "a.astro",
            "---\nconst items = [1];\n---\n<ul>{items.map(i => <li>{i}</li>)}</ul>\n<p>y</p>\n",
            "<!-- c -->",
        ),
    ] {
        let edited = base.replacen("<p>y</p>", &format!("{comment}\n<p>y</p>"), 1);
        assert!(reported(language, path, base, &edited), "{language}");
    }
    // Svelte block tags are plain code: a comment-only edit beside them
    // changes no key.
    let svelte = "<ul>{#each items as i}<li>{i}</li>{/each}</ul>\n<p>y</p>\n";
    let edited = svelte.replacen("<p>y</p>", "<!-- c -->\n<p>y</p>", 1);
    let replies = parse("Svelte", "a.svelte", &[svelte.to_owned(), edited]);
    assert_eq!(replies[0].module, replies[1].module);
    // A regex in a Svelte block tag is not modelled: the edit is reported.
    let svelte = "{#if /[}]/.test('}') && value === '<!-- old -->'}<p>x</p>{/if}\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        svelte,
        &svelte.replacen("old", "new", 1)
    ));
    // Liquid trim markers on a comment change the output.
    let liquid = "{% capture one %}\nA {% comment %}ignored{% endcomment %} B\n{% endcapture %}\n";
    let trimmed = liquid.replacen(
        "{% comment %}ignored{% endcomment %}",
        "{%- comment -%}ignored{%- endcomment -%}",
        1,
    );
    assert!(reported("Liquid", "a.liquid", liquid, &trimmed));
    // Editing only a trim-marked Liquid comment's text changes nothing.
    for comment in ["{%- comment -%}old{%- endcomment -%}", "{%- # old -%}"] {
        let base = format!("{{% capture one %}}\nA {comment} B\n{{% endcapture %}}\n");
        let replies = parse(
            "Liquid",
            "a.liquid",
            &[base.clone(), base.replacen("old", "new", 1)],
        );
        assert_eq!(replies[0].module, replies[1].module, "{comment}");
    }
    // A cgo preamble is found with any whitespace before "C".
    let go = "package p\n\n/* int value = 1; */\nimport\t\"C\"\n\nfunc F() {}\n";
    assert!(reported("Go", "a.go", go, &go.replacen("= 1", "= 2", 1)));
    // Preserved whitespace between XAML tags counts.
    let xaml = "<Window x:Class=\"A.Main\">\n  <TextBlock xml:space=\"preserve\"><Run Text=\"a\"/> <Run Text=\"b\"/></TextBlock>\n</Window>\n";
    assert!(reported(
        "XAML",
        "a.xaml",
        xaml,
        &xaml.replacen("/> <Run", "/><Run", 1)
    ));
    // cgo preambles in every import form go/build accepts.
    for import in ["import \"C\"", "import\"C\"", "import (\"C\")"] {
        let go = format!("package p\n\n/* int value = 1; */\n{import}\n\nfunc F() {{}}\n");
        assert!(
            reported("Go", "a.go", &go, &go.replacen("= 1", "= 2", 1)),
            "{import}"
        );
    }
    let grouped = "package p\n\nimport (\n\t/* int value = 1; */\n\t\"C\"\n)\n\nfunc F() {}\n";
    assert!(reported(
        "Go",
        "a.go",
        grouped,
        &grouped.replacen("= 1", "= 2", 1)
    ));
    // `</textareax>` does not close a textarea.
    let vue = "<template>\n  <textarea></textareax><!-- old --></textarea>\n</template>\n<script>\nexport default {};\n</script>\n";
    assert!(reported(
        "Vue",
        "a.vue",
        vue,
        &vue.replacen("old", "new", 1)
    ));
    // A Lisp single escape keeps a space inside a symbol.
    let lisp = "(defun f () '(foo\\ bar))\n";
    assert!(reported(
        "Common Lisp",
        "a.lisp",
        lisp,
        &lisp.replacen("\\ bar", "\\  bar", 1)
    ));
    // Only xml:space="preserve" makes XML whitespace count.
    let xaml = "<Window x:Class=\"A.Main\" xml:space=\"default\">\n  <A/>\n  <B/>\n</Window>\n";
    let replies = parse(
        "XAML",
        "a.xaml",
        &[xaml.to_owned(), xaml.replacen("  <B/>", "\n    <B/>", 1)],
    );
    assert_eq!(replies[0].module, replies[1].module);
    // A capitalised Svelte component is template text, not a script.
    let svelte = "<Script>// old\n</Script>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        svelte,
        &svelte.replacen("old", "new", 1)
    ));
    // xml:space with whitespace around `=` still preserves whitespace.
    let xaml = "<Window x:Class=\"A.Main\">\n  <TextBlock xml:space = \"preserve\"><Run Text=\"a\"/> <Run Text=\"b\"/></TextBlock>\n</Window>\n";
    assert!(reported(
        "XAML",
        "a.xaml",
        xaml,
        &xaml.replacen("/> <Run", "/><Run", 1)
    ));
    // A non-JavaScript script body is data and keeps every byte.
    let svelte = "<svelte:head>\n  <script type=\"text/plain\">// old\n</script>\n</svelte:head>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        svelte,
        &svelte.replacen("old", "new", 1)
    ));
    let vue = "<template>\n  <p>x</p>\n</template>\n<script type=\"application/json\">{\"a\": \"// old\"}</script>\n";
    assert!(reported(
        "Vue",
        "a.vue",
        vue,
        &vue.replacen("old", "new", 1)
    ));
    // A C# interpolation hole holds its own literals in a Razor block.
    let razor = "@{\n    var s = $\"{string.Concat(\"}\")} @* old *@\";\n}\n<p>x</p>\n";
    assert!(reported(
        "Razor",
        "a.cshtml",
        razor,
        &razor.replacen("old", "new", 1)
    ));
    // An unquoted script type is read whole.
    let vue = "<template>\n  <p>x</p>\n</template>\n<script type=text/javascript>\nexport default { m() { return 1; } };\n</script>\n";
    let replies = parse(
        "Vue",
        "a.vue",
        &[
            vue.to_owned(),
            vue.replacen("return 1;", "// c\n  return 1;", 1),
        ],
    );
    assert_eq!(replies[0].module, replies[1].module);
    // Macro arguments may be stringified: whitespace presence counts there.
    let c = "#define S(x) #x\nconst char *f(void) {\n    return S(a + b);\n}\n";
    assert!(reported("C", "a.c", c, &c.replacen("a + b", "a+b", 1)));
    let replies = parse(
        "C",
        "a.c",
        &[
            c.to_owned(),
            c.replacen("return S(a + b);", "return  S(a + b) ;", 1),
        ],
    );
    assert_eq!(
        replies[0].module, replies[1].module,
        "spacing outside arguments"
    );
    // A C# verbatim string takes a backslash literally.
    let razor = "@{\n    var a = @\"\\\"; var b = \"@*\"; Evil(); var c = \"*@\";\n}\n<p>x</p>\n";
    assert!(reported(
        "Razor",
        "a.cshtml",
        razor,
        &razor.replacen("Evil()", "Other()", 1)
    ));
    // A Razor comment holding a brace does not end the code block.
    let razor =
        "@{ @* } *@ var a = \"@*\"; System.Console.WriteLine(1); var b = \"*@\"; }\n<p>x</p>\n";
    assert!(reported(
        "Razor",
        "a.cshtml",
        razor,
        &razor.replacen("WriteLine(1)", "WriteLine(2)", 1)
    ));
    // A comment opener against a token is not read with certainty.
    let apex = "public class Foo {\n    public Integer m() {\n        return 1/* note // */ + 2;\n    }\n}\n";
    assert!(reported(
        "Apex",
        "Foo.cls",
        apex,
        &apex.replacen("+ 2", "+ 3", 1)
    ));
    // Spacing in an ordinary C call is not a change; in a possible macro it is.
    let c = "#define S(x) #x\nint g(int a, int b) { return a; }\nint f(int a, int b) {\n    g(a+b, a);\n    return LOG( a ,b );\n}\n";
    let replies = parse(
        "C",
        "a.c",
        &[c.to_owned(), c.replacen("g(a+b, a)", "g(a + b,a)", 1)],
    );
    assert_eq!(replies[0].module, replies[1].module, "plain call spacing");
    let replies = parse(
        "C",
        "a.c",
        &[c.to_owned(), c.replacen("LOG( a ,b )", "LOG(a, b)", 1)],
    );
    assert_eq!(
        replies[0].module, replies[1].module,
        "spacing next to parens and commas"
    );
    // Inside a macro argument, spacing beside nested brackets and commas counts.
    let c = "#define S(x) #x\nconst char *f(void) {\n    return S((a) + b);\n}\nconst char *g(void) {\n    return S(h(a, b));\n}\n";
    assert!(reported("C", "a.c", c, &c.replacen("(a) + b", "(a)+b", 1)));
    assert!(reported("C", "a.c", c, &c.replacen("h(a, b)", "h(a,b)", 1)));
    // COBOL with a decimal comma is not read with certainty.
    let cobol = "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. DEMO.\n       ENVIRONMENT DIVISION.\n       CONFIGURATION SECTION.\n       SPECIAL-NAMES. DECIMAL-POINT IS COMMA.\n       PROCEDURE DIVISION.\n       MAIN-PARA.\n           DISPLAY 1,5.\n";
    assert!(reported(
        "COBOL",
        "a.cob",
        cobol,
        &cobol.replacen("1,5", "1, 5", 1)
    ));
    // A regex after a keyword is read as a regex in a Svelte expression.
    let svelte = "<p>{typeof /[}]/ === 'object' ? '<!-- old -->' : ''}</p>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        svelte,
        &svelte.replacen("old", "new", 1)
    ));
    // A `/` in a Groovy interpolation hole gives the file no keys.
    for groovy in [
        "class C {\n    def m() {\n        return \"${ (/}/) + \" // old \" }\"\n    }\n}\n",
        "class C {\n    def m() {\n        def a = \"${ u.replaceAll(/x:\\//, '') }\"\n        def r = /}/ + \" // x \"; old()\n    }\n}\n",
    ] {
        assert!(reported("Groovy", "a.groovy", groovy, &groovy.replacen("old", "new", 1)), "{groovy}");
    }
    // A comment in a Groovy interpolation hole (here holding a brace) gives
    // the file no keys, so the edit is still reported.
    let groovy =
        "class C {\n    def m() {\n        return \"${ /* } */ \" // old \" }\"\n    }\n}\n";
    assert!(reported(
        "Groovy",
        "a.groovy",
        groovy,
        &groovy.replacen("old", "new", 1)
    ));
    // A comment in a DreamMaker embedded expression may hold the closing `]`.
    let dm = "/proc/f()\n\treturn \"[g(1) /* ] */] // old\"\n";
    assert!(reported(
        "DreamMaker",
        "a.dm",
        dm,
        &dm.replacen("old", "new", 1)
    ));
    // Embedded expressions are not modelled: the file falls back.
    let keyed = try_parse("DreamMaker", "a.dm", &[dm.to_owned()]);
    assert!(
        keyed[0].is_none(),
        "DreamMaker embedded expression falls back"
    );
    // Rust macros that may stringify their tokens keep spacing; others do not.
    for body in ["stringify!(a + b)", "assert!(a + b == 2)", "show!(a + b)"] {
        let src = format!("macro_rules! show {{ ($e:expr) => {{ stringify!($e) }} }}\nfn f(a: i32, b: i32) -> &'static str {{\n    {body};\n    \"\"\n}}\n");
        assert!(
            reported("Rust", "lib.rs", &src, &src.replacen("a + b", "a+b", 1)),
            "{body}"
        );
    }
    for body in [
        "println!(\"{}\", stringify!(a + b))",
        "let _ = vec![stringify!(a + b)]",
        "concat!(stringify!(a + b))",
    ] {
        let src = format!("fn f(a: i32, b: i32) {{\n    {body};\n}}\n");
        assert!(
            reported("Rust", "lib.rs", &src, &src.replacen("a + b", "a+b", 1)),
            "{body}"
        );
    }
    let println = "fn f(a: i32, b: i32) {\n    println!(\"{}\", a + b);\n}\n";
    let replies = parse(
        "Rust",
        "lib.rs",
        &[println.to_owned(), println.replacen("a + b", "a+b", 1)],
    );
    assert_eq!(replies[0].module, replies[1].module);
    // Svelte's preserveWhitespace keeps template whitespace.
    let pre =
        "<svelte:options preserveWhitespace={true} /><p style=\"white-space: pre\">a  b</p>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        pre,
        &pre.replacen("a  b", "a b", 1)
    ));
    // preserveWhitespace counts only when set in <svelte:options>.
    for off in [
        "<svelte:options preserveWhitespace={false} />",
        "<script>let s = 'preserveWhitespace';</script>",
    ] {
        let src = format!("{off}<p>a  b</p>\n");
        let replies = parse(
            "Svelte",
            "a.svelte",
            &[src.clone(), src.replacen("a  b", "a b", 1)],
        );
        assert_eq!(replies[0].module, replies[1].module, "{off}");
    }
    // A `/` after `++` in a Svelte expression is not modelled.
    for operand in ["café", "a\u{a0}", "a\x0b"] {
        let src = format!("<p>{{{operand}++ / '/' + '}}' + '<!--' + f('x') + '-->'}}</p>\n");
        assert!(
            reported(
                "Svelte",
                "a.svelte",
                &src,
                &src.replacen("f('x')", "f('evil')", 1)
            ),
            "{operand:?}"
        );
    }
    // A `/` in a Svelte expression is not modelled, whatever precedes it.
    for lead in ["\u{a0}", "(\x0b"] {
        let src = format!("<p>{{{lead}/}}/.source + '<!--' + f('x') + '-->'}}</p>\n");
        assert!(
            reported(
                "Svelte",
                "a.svelte",
                &src,
                &src.replacen("f('x')", "f('evil')", 1)
            ),
            "{lead:?}"
        );
    }
    // A long attribute of template openers scans in linear time.
    let long = format!("<a href=\"{}\">x</a>\n", "{{ a }}".repeat(100_000));
    let started = std::time::Instant::now();
    try_parse("Blade", "a.blade.php", &[long]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "attribute scan is linear"
    );
    // Closed template code in a quoted attribute keeps keys.
    for (language, path, src) in [
        (
            "Blade",
            "a.blade.php",
            "<a href=\"{{ url('/') }}\">x</a>\n<p>y</p>\n",
        ),
        (
            "Liquid",
            "a.liquid",
            "<a href=\"{{ page.url }}\">x</a>\n<p>y</p>\n",
        ),
        (
            "Razor",
            "a.cshtml",
            "<a href=\"@(Model.Url)\">x</a>\n<p>y</p>\n",
        ),
    ] {
        assert!(
            try_parse(language, path, &[src.to_owned()])[0].is_some(),
            "{language}"
        );
    }
    // Template code in a quoted Razor attribute may hold the quote.
    let razor = "<input value=\"@(\"a  b\")\" />\n";
    assert!(reported(
        "Razor",
        "a.cshtml",
        razor,
        &razor.replacen("a  b", "a b", 1)
    ));
    // A Vue custom block is not HTML.
    let i18n = "<template>\n  <p>hi</p>\n</template>\n<i18n lang=\"json\">{\"en\":{\"message\":\"<!-- old -->\"}}</i18n>\n";
    assert!(reported(
        "Vue",
        "a.vue",
        i18n,
        &i18n.replacen("old", "new", 1)
    ));
    // A known macro after `::` is still expanded.
    let qualified = "#define S(x) g(#x)\nnamespace ns { const char *g(const char *s) { return s; } }\nconst char *f(int a, int b) {\n    return ns::S(a + b);\n}\n";
    assert!(reported(
        "C++",
        "a.cpp",
        qualified,
        &qualified.replacen("a + b", "a+b", 1)
    ));
    // A `/` after `}` may divide an object literal.
    let object = "<p>{({} / 2 + '/' + '}' + '<!-- old -->')}</p>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        object,
        &object.replacen("old", "new", 1)
    ));
    // A raw string may take any delimiter.
    let raw = "/proc/f()\n\treturn @| // old|\n";
    assert!(reported(
        "DreamMaker",
        "a.dm",
        raw,
        &raw.replacen("old", "new", 1)
    ));
    // A nested block comment in a hole is not modelled.
    let nested = "/proc/f()\n\treturn \"[world.name /* /* */ ] */ + \" // old \" ]\"\n";
    assert!(
        try_parse("DreamMaker", "a.dm", &[nested.to_owned()])[0].is_none(),
        "nested hole comment gets no keys"
    );
    assert!(reported(
        "DreamMaker",
        "a.dm",
        nested,
        &nested.replacen("old", "new", 1)
    ));
    // Any other lowercase callee is taken to be a function, header or not.
    for header in ["#include \"render.h\"\n", "#include <glib.h>\n"] {
        let c = format!("{header}int f(int a) {{\n    return helper(a+1);\n}}\n");
        let replies = parse("C", "a.c", &[c.clone(), c.replacen("a+1", "a + 1", 1)]);
        assert_eq!(replies[0].module, replies[1].module, "{header}");
    }
    // Word parts, not substrings: `checksum` is a function.
    let c = "#include <stdint.h>\nint f(int a) {\n    return checksum(a+1);\n}\n";
    let replies = parse("C", "a.c", &[c.to_owned(), c.replacen("a+1", "a + 1", 1)]);
    assert_eq!(replies[0].module, replies[1].module);
    // Scala 2 and Groovy decode unicode escapes before comments too.
    let scala = "object A {\n  def m(): Int = {\n    // note \\u000a evil()\n    0\n  }\n}\n";
    assert!(reported(
        "Scala",
        "A.scala",
        scala,
        &scala.replacen("evil", "other", 1)
    ));
    let groovy = "def m() {\n    // note \\u000a evil()\n    0\n}\n";
    assert!(reported(
        "Groovy",
        "a.groovy",
        groovy,
        &groovy.replacen("evil", "other", 1)
    ));
    // A quoted attribute value never names the script type.
    let head = "<svelte:head><script data-note=' type=\"text/javascript\"' type=\"text/plain\">// old\n</script></svelte:head>\n";
    assert!(reported(
        "Svelte",
        "a.svelte",
        head,
        &head.replacen("old", "new", 1)
    ));
    // Java decodes unicode escapes before comments.
    let java = "class A {\n    int m() {\n        // note \\u000a return 1;\n        return 0;\n    }\n}\n";
    assert!(reported(
        "Java",
        "A.java",
        java,
        &java.replacen("return 1", "return 2", 1)
    ));
    // A `>` in XAML text is text, not a tag end.
    let xaml = "<TextBlock>a> <Run Text=\"b\"/></TextBlock>\n";
    assert!(reported(
        "XAML",
        "a.xaml",
        xaml,
        &xaml.replacen("a> <", "a><", 1)
    ));
    // Library calls, prototyped functions, lambdas passed to a qualified
    // callee and free-form Verilog statements keep spacing insignificant.
    for (language, path, base, from, to) in [
        ("C", "a.c", "#include <stdio.h>\nint f(int a) {\n    printf(\"%d\", a+1);\n    return a;\n}\n", "a+1", "a + 1"),
        ("C", "a.c", "int g(int, int);\nint f(int a) {\n    return g(a+1, a);\n}\n", "a+1", "a + 1"),
        ("C++", "a.cpp", "int f(int *v) {\n    std::sort(v, v + 2, [](int a, int b) { return a<b; });\n    return 0;\n}\n", "a<b", "a < b"),
        ("C++", "a.cpp", "int f(int *v) {\n    sort(v, v + 2, [](int a, int b) { return a<b; });\n    return 0;\n}\n", "a<b", "a < b"),
        ("C", "a.c", "int f(int a) {\n    return helper(a+1, a);\n}\n", "a+1", "a + 1"),
        ("Verilog", "a.v", "module a(input x, output y);\n  assign y =\n    x;\nendmodule\n", "=\n    x", "= x"),
        ("Verilog", "a.v", "module a(input x, output y);\n  assign y = `W\n    & x;\nendmodule\n", "`W\n    &", "`W &"),
    ] {
        let replies = parse(language, path, &[base.to_owned(), base.replacen(from, to, 1)]);
        assert_eq!(replies[0].module, replies[1].module, "{base}");
    }
    // Verilog directives end at a line end.
    let verilog = "module a(input x, output y);\n  `define UNUSED\n  assign y = x;\nendmodule\n";
    assert!(reported(
        "Verilog",
        "a.v",
        verilog,
        &verilog.replacen("UNUSED\n  assign", "UNUSED assign", 1)
    ));
    let continued =
        "module a(input x, output y);\n  `define W 1 \\\n    + 1\n  assign y = x;\nendmodule\n";
    assert!(reported(
        "SystemVerilog",
        "a.sv",
        continued,
        &continued.replacen("+ 1\n  assign", "+ 1 assign", 1)
    ));
    // A template in another language is not read as HTML.
    let pug = "<template lang=\"pug\">\np= '<!-- old -->'\n</template>\n";
    assert!(
        try_parse("Vue", "a.vue", &[pug.to_owned()])[0].is_none(),
        "Pug template gets no keys"
    );
    assert!(reported(
        "Vue",
        "a.vue",
        pug,
        &pug.replacen("old", "new", 1)
    ));
    // A continued directive followed by many blank lines scans in linear time.
    let blank = format!(
        "module a;\n  `define W \\\n{}endmodule\n",
        "\n".repeat(200_000)
    );
    let started = std::time::Instant::now();
    try_parse("Verilog", "a.v", &[blank]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "continued directive scan is linear"
    );
    // A lambda passed to a possible macro may be stringified with it.
    let lambda = "#define S(x) #x\nconst char *f() {\n    return S([] { return 1 + 2; });\n}\n";
    assert!(reported(
        "C++",
        "a.cpp",
        lambda,
        &lambda.replacen("1 + 2", "1+2", 1)
    ));
    // Callees spelled like stringifying macros keep spacing.
    for call in [
        "ASSERT_EQ(a+1, 2);",
        "ck_assert(a+1);",
        "g_assert(a+1);",
        "xstr(a+1);",
        "CHECK(a+1);",
        "g_return_if_fail(a+1);",
        "assertEquals(a+1);",
    ] {
        let c = format!("void f(int a) {{\n    {call}\n}}\n");
        assert!(
            reported("C", "a.c", &c, &c.replacen("a+1", "a + 1", 1)),
            "{call}"
        );
    }
    // A callee spelled like a stringifying macro keeps spacing.
    let c = "const char *f(void) {\n    return stringify(a + b);\n}\n";
    assert!(reported("C", "a.c", c, &c.replacen("a + b", "a+b", 1)));
    // Dollar-slashy escapes keep a Groovy literal whole.
    let groovy = "class C {\n    def m() {\n        return $/a $/$$ // old /$\n    }\n}\n";
    assert!(reported(
        "Groovy",
        "a.groovy",
        groovy,
        &groovy.replacen("old", "new", 1)
    ));
    // An empty script element is keyed and does not stall the scan.
    for (language, path) in [
        ("Vue", "a.vue"),
        ("Svelte", "a.svelte"),
        ("Astro", "a.astro"),
    ] {
        // A Vue file's top-level elements are blocks, so its markup sits in
        // a template.
        let source = if language == "Vue" {
            "<script src=\"x.js\"></script>\n<template><p>x</p></template>\n"
        } else {
            "<script src=\"x.js\"></script>\n<p>x</p>\n"
        };
        assert!(
            try_parse(language, path, &[source.to_owned()])[0].is_some(),
            "{language}"
        );
    }
    // Deep nesting and absurd Hollerith counts give no keys, not a crash.
    let groovy = format!("class C {{ def s = \"{}\" }}\n", "${\"".repeat(20_000));
    assert!(try_parse("Groovy", "a.groovy", &[groovy])[0].is_none());
    let svelte = format!("<p>{{`{}`}}</p>\n", "${`".repeat(20_000));
    assert!(try_parse("Svelte", "a.svelte", &[svelte])[0].is_none());
    let fortran =
        "      PROGRAM P\n      PRINT 10\n   10 FORMAT (18446744073709551615HX)\n      END\n";
    assert!(try_parse("Fortran", "a.f", &[fortran.to_owned()])[0].is_none());
    let doctype = "<!DOCTYPE x [ <!ENTITY e \"<!-- a -->\"> ]>\n<Window x:Class=\"A.Main\" />\n";
    assert!(try_parse("XAML", "a.xaml", &[doctype.to_owned()])[0].is_none());
    let nested = "{% capture one %}\n  {% comment %}a {% comment %}b{% endcomment %} c{% endcomment %}\n{% endcapture %}\n";
    assert!(try_parse("Liquid", "a.liquid", &[nested.to_owned()])[0].is_none());
    // A large XAML file with many tags keys in one pass.
    let xaml = format!(
        "<Window x:Class=\"A.Main\">\n{}</Window>\n",
        "  <Button Content=\"a\" Tag=\"b\" />\n".repeat(20_000)
    );
    assert!(try_parse("XAML", "a.xaml", &[xaml])[0].is_some());
}

// The fail-safe property: changing any letter or digit of a fixture's code
// (none of the fixture bases holds a comment) is never reported as no change.
// Either the keys differ, or a side has none and the host compares bytes.
#[test]
fn mutating_any_code_byte_is_never_reported_as_no_change() {
    let mut failures = Vec::new();
    for case in CASES {
        let bytes = case.base.as_bytes();
        let mut sources = vec![case.base.to_owned()];
        let mut positions = Vec::new();
        for (at, &b) in bytes.iter().enumerate() {
            let other = match b {
                b'a'..=b'z' => b'a' + (b - b'a' + 1) % 26,
                b'A'..=b'Z' => b'A' + (b - b'A' + 1) % 26,
                b'0'..=b'9' => b'0' + (b - b'0' + 1) % 10,
                _ => continue,
            };
            let mut mutated = bytes.to_vec();
            mutated[at] = other;
            sources.push(String::from_utf8(mutated).unwrap());
            positions.push(at);
        }
        let replies = try_parse(case.language, case.path, &sources);
        let Some(base) = &replies[0] else {
            continue;
        };
        for (k, at) in positions.iter().enumerate() {
            let Some(mutated) = &replies[k + 1] else {
                continue;
            };
            if base.module == mutated.module && base.entities == mutated.entities {
                failures.push(format!(
                    "{}: byte {at} ({:?}) changed no key",
                    case.language,
                    &case.base[case.base[..*at].rfind('\n').map_or(0, |p| p + 1)..]
                        .lines()
                        .next()
                        .unwrap_or("")
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// Constructs the tokenizers do not model, or model only when plain, each as
// a pair: the real change is reported, whether the file stays keyed or falls
// back to its bytes.
#[test]
fn unmodelled_and_plain_template_constructs_report_real_changes() {
    let rows: &[(&str, &str, &str, &str, &str)] = &[
        // Two Razor expressions in one quoted attribute.
        ("Razor", "a.cshtml", "<input value=\"@(1)@System.String.Concat(\"a  b\")\" />\n", "a  b", "a b"),
        // An implicit Razor call with a string argument.
        ("Razor", "a.cshtml", "<a class=\"@GetClass(\"a b\")\">x</a>\n", "a b", "a  b"),
        // Razor code whose literals hold markup and comment openers.
        ("Razor", "a.cshtml", "<a title=\"@Foo(\"x>@*\", Evil(), \"*@\")\">x</a>\n", "Evil()", "Other()"),
        // A Groovy `/` after a postfix increment.
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        def x = 1; return x++ / 2 + '/' + ' // old ';\n    }\n}\n", "old", "new"),
        // A `/` after a byte JavaScript reads as whitespace.
        ("Svelte", "a.svelte", "<p>{\u{a0}/}/.source + '<!--' + f('x') + '-->'}</p>\n", "f('x')", "f('evil')"),
        ("Svelte", "a.svelte", "<p>{(\u{b}/}/.source + '<!--' + f('x') + '-->'}</p>\n", "f('x')", "f('evil')"),
        // A Razor expression whose literal holds the attribute's quote.
        ("Razor", "a.cshtml", "<input value=\"@(\"a  b\")\" />\n", "a  b", "a b"),
        // Non-ASCII and vertical-tab operands before `++`.
        ("Svelte", "a.svelte", "<p>{café++ / '/' + '}' + '<!--' + f('x') + '-->'}</p>\n", "f('x')", "f('evil')"),
        ("Svelte", "a.svelte", "<p>{a\u{b}++ / '/' + '}' + '<!--' + f('x') + '-->'}</p>\n", "f('x')", "f('evil')"),
        // Svelte's preserveWhitespace.
        ("Svelte", "a.svelte", "<svelte:options preserveWhitespace={true} /><p style=\"white-space: pre\">a  b</p>\n", "a  b", "a b"),
        // A lone carriage return before a prefix `++`.
        ("Svelte", "a.svelte", "<p>{(() => { let a = 1; a\r++/}}/.lastIndex; return \"<!--x \" && f('x') && \" -->\" })()}</p>\n", "f('x')", "f('evil')"),
        // A Vue custom block.
        ("Vue", "a.vue", "<template>\n  <p>hi</p>\n</template>\n<i18n lang=\"json\">{\"en\":{\"message\":\"<!-- old -->\"}}</i18n>\n", "old", "new"),
        // Comments beside `++`.
        ("Svelte", "a.svelte", "<p>{(() => { let a = 1; return a/**/++ / '/' + '}' + '<!--' + f('x') + '-->' })()}</p>\n", "f('x')", "f('evil')"),
        ("Svelte", "a.svelte", "<p>{(() => { let a = 1; return a++/**/ / '/' + '}' + '<!--' + f('x') + '-->' })()}</p>\n", "f('x')", "f('evil')"),
        // A prefix `++` after `)` or a line break.
        ("Svelte", "a.svelte", "<p>{(() => { if (c) ++/}}/.lastIndex; return \"<!--x \" && f('x') && \" -->\" })()}</p>\n", "f('x')", "f('evil')"),
        ("Svelte", "a.svelte", "<p>{(() => { a\n++/}}/.lastIndex; return \"<!--x \" && f('x') && \" -->\" })()}</p>\n", "f('x')", "f('evil')"),
        // Prefix and `+++` ambiguity, `}` before `/`.
        ("Svelte", "a.svelte", "<p>{a+++/}/.source + '<!--' + f('x') + '-->'}</p>\n", "f('x')", "f('evil')"),
        ("Svelte", "a.svelte", "<p>{({} / 2 + '/' + '}' + '<!-- old -->')}</p>\n", "old", "new"),
        // Groovy slashy and dollar-slashy strings, GString holes.
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return x ?/a // old/ : y\n    }\n}\n", "old", "new"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        return $/a $/$$ // old /$\n    }\n}\n", "old", "new"),
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        def s = \"${ '}' } // old\"\n        return s\n    }\n}\n", "old", "new"),
        // DreamMaker embedded expressions and raw strings.
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn \"[world.name /* /* */ ] */ + \" // old \" ]\"\n", "old", "new"),
        ("DreamMaker", "a.dm", "/proc/f()\n\treturn @| // old|\n", "old", "new"),
        // GDScript node paths, where spacing around `/` changes the meaning.
        ("GDScript", "a.gd", "func m():\n\treturn $Root/Child\n", "$Root/Child", "$Root / Child"),
        // Template code inside a raw-text element may hold its end tag.
        ("Razor", "a.cshtml", "<script>var a = @Foo(\"</script>\", \"@*\", Evil(), \"*@\");</script>\n", "Evil()", "Other()"),
        ("Blade", "a.blade.php", "<script>@php $a = '</script>{{--'; evil(); $b = '--}}'; @endphp</script>\n", "evil()", "other()"),
        // Razor's `?.` and `!.` continue an implicit expression.
        ("Razor", "a.cshtml", "<p>@Model?.Foo(\"@*\", Evil(), \"*@\")</p>\n", "Evil()", "Other()"),
        // A Groovy slashy string straight after a block comment.
        ("Groovy", "a.groovy", "class C {\n    def m() {\n        def x = /* c *//ab /*2; evil() /* x */\n    }\n}\n", "evil()", "other()"),
        // Text joined across a dropped comment could form a character reference.
        ("Vue", "a.vue", "<template><p>&a<!-- note -->mp;</p></template>\n", "<!-- note -->", ""),
        // A token crossing a declaration boundary in a Razor code block.
        ("Razor", "a.cshtml", "@functions { int M(){return 1;}int F(){return 2;} }\n<p>x</p>\n", "return 1", "return 3"),
        // A Pascal comment holding another comment opener may nest.
        ("Pascal", "a.pas", "{$mode objfpc}{$nestedcomments on}\nfunction F: Integer;\nbegin\n  (* outer (* inner *) // outer *) Result := 1;\nend;\n", "Result := 1", "Result := 2"),
        // A Hollerith constant in a free-form FORMAT.
        ("Fortran", "a.f90", "program p\n  print 10\n10 format(5H !old)\nend program p\n", "old", "new"),
        // SystemVerilog macro stringification.
        ("SystemVerilog", "a.sv", "`define S(x) `\"x`\"\nmodule a;\n  string s = `S(a + b);\nendmodule\n", "a + b", "a+b"),
    ];
    let mut failures = Vec::new();
    for &(language, path, base, from, to) in rows {
        assert!(base.contains(from), "{base:?} lacks {from:?}");
        if !reported(language, path, base, &base.replacen(from, to, 1)) {
            failures.push(format!("{language}: {base:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

// A token never crosses a declaration boundary: the edited method's own
// keys change, or the file falls back to its bytes.
#[test]
fn an_edit_reaches_the_method_or_the_file_falls_back() {
    let razor = "@functions { int M(){return 1;}int F(){return 2;} }\n<p>x</p>\n";
    let replies = try_parse(
        "Razor",
        "a.cshtml",
        &[razor.to_owned(), razor.replacen("return 1", "return 3", 1)],
    );
    if let [Some(before), Some(after)] = &replies[..] {
        let keys = |r: &Reply| {
            r.entities
                .iter()
                .find(|(_, n, _)| n.ends_with('M'))
                .map(|(_, _, k)| k.clone())
        };
        assert_ne!(keys(before), keys(after), "M's keys did not change");
    }
}

// Template code the scanner models exactly keeps the file keyed: a
// comment-only edit beside it changes no key.
#[test]
fn plain_template_code_stays_keyed() {
    for (language, path, base, comment) in [
        (
            "Blade",
            "a.blade.php",
            "<input value=\"{{ \"a  b\" }}\" />\n<p>y</p>\n",
            "{{-- c --}}",
        ),
        (
            "Blade",
            "a.blade.php",
            "<a href=\"{{ url('/') }}\">x</a>\n<p>y</p>\n",
            "{{-- c --}}",
        ),
        (
            "Liquid",
            "a.liquid",
            "<a href=\"{{ page.url }}\">x</a>\n<p>y</p>\n",
            "{% comment %}c{% endcomment %}",
        ),
        (
            "Razor",
            "a.cshtml",
            "<a href=\"@(Model.Url)\" class=\"@GetClass(\"a b\")\">x</a>\n<p>y</p>\n",
            "@* c *@",
        ),
        (
            "Svelte",
            "a.svelte",
            "<p class=\"a {b}\">{count + 1}</p>\n<p>y</p>\n",
            "<!-- c -->",
        ),
        (
            "Vue",
            "a.vue",
            "<template>\n  <p :title=\"a / b\">{{ \"a}\" }}</p>\n  <p>y</p>\n</template>\n",
            "<!-- c -->",
        ),
    ] {
        let edited = base.replacen("<p>y</p>", &format!("{comment}\n<p>y</p>"), 1);
        let replies = parse(language, path, &[base.to_owned(), edited]);
        assert_eq!(replies[0].module, replies[1].module, "{language}: {base:?}");
    }
    // A Blade comment is stripped before anything else, inside an attribute
    // too.
    let blade = "@section('one')\n  <p title=\"{{-- OLD --}}\">x</p>\n@endsection\n";
    let replies = parse(
        "Blade",
        "a.blade.php",
        &[blade.to_owned(), blade.replacen("OLD", "NEW", 1)],
    );
    assert_eq!(replies[0].module, replies[1].module);
}

// Text joined across many dropped comments scans in linear time.
#[test]
fn text_joined_across_many_comments_scans_in_linear_time() {
    let vue = format!(
        "<template><p>{}</p></template>\n",
        "a<!---->".repeat(200_000)
    );
    let started = std::time::Instant::now();
    try_parse("Vue", "a.vue", &[vue]);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "comment joins are linear"
    );
}

// Reordering a container's members changes the container's keys; an edit
// inside one member still changes only that member.
#[test]
fn reordering_members_changes_the_container() {
    let go = "package p\n\ntype T struct {\n\tA int\n\tB string\n}\n";
    let replies = parse(
        "Go",
        "p.go",
        &[
            go.to_owned(),
            go.replacen("\tA int\n\tB string", "\tB string\n\tA int", 1),
        ],
    );
    let container = |r: &Reply| {
        r.entities
            .iter()
            .find(|(_, n, _)| n == "T")
            .map(|(_, _, k)| k.clone())
    };
    assert_ne!(container(&replies[0]), container(&replies[1]));
    // The documented exception: renaming a member also changes the container,
    // since the member's name marks its place.
    let renamed = parse(
        "Go",
        "p.go",
        &[go.to_owned(), go.replacen("\tA int", "\tC int", 1)],
    );
    assert_ne!(container(&renamed[0]), container(&renamed[1]));
    // An edit inside a member's body leaves the container alone.
    let java = "class T {\n    int m() {\n        return 1;\n    }\n}\n";
    let edited = parse(
        "Java",
        "T.java",
        &[java.to_owned(), java.replacen("return 1", "return 2", 1)],
    );
    assert_eq!(container(&edited[0]), container(&edited[1]));
}

// Many Svelte block tags scan in linear time.
#[test]
fn many_svelte_block_tags_scan_in_linear_time() {
    let svelte = "{#if x}<p>y</p>{/if}\n".repeat(20_000);
    let started = std::time::Instant::now();
    let keyed = try_parse("Svelte", "a.svelte", &[svelte]);
    assert!(keyed[0].is_some());
    assert!(
        started.elapsed() < std::time::Duration::from_secs(5),
        "block tag scan is linear"
    );
}

// Re-saving a decoded file in another encoding changes its module key, so
// the diff still reports it.
#[test]
fn a_new_encoding_changes_the_module_key() {
    let text = "package p\n\nfunc F() int {\n\treturn 1\n}\n";
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let mut input = Vec::new();
    for source in [text.as_bytes(), &utf16[..]] {
        for field in [&b"p.go"[..], b"Go", source] {
            input.extend((field.len() as u32).to_le_bytes());
            input.extend(field);
        }
    }
    let mut output = Vec::new();
    serve(&input[..], &mut output).unwrap();
    let modules: Vec<String> = serde_json::Deserializer::from_slice(&output)
        .into_iter::<Value>()
        .map(|reply| {
            reply.unwrap()["change"]["module"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_ne!(modules[0], modules[1]);
    // The encoding, not the file's first bytes, goes into the key: a comment
    // at the top of a UTF-16 file is no change.
    let commented = format!("// note\n{text}");
    let mut input = Vec::new();
    for source in [text, commented.as_str()] {
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(source.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        for field in [&b"p.go"[..], b"Go", &utf16] {
            input.extend((field.len() as u32).to_le_bytes());
            input.extend(field);
        }
    }
    let mut output = Vec::new();
    serve(&input[..], &mut output).unwrap();
    let modules: Vec<String> = serde_json::Deserializer::from_slice(&output)
        .into_iter::<Value>()
        .map(|reply| {
            reply.unwrap()["change"]["module"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect();
    assert_eq!(modules[0], modules[1]);
}

// Markdown: editing the text of a comment that stands as its own HTML block
// changes no key, and both sides stay keyed, so the host does not fall back.
#[test]
fn markdown_comment_text_edits_change_no_key() {
    #[rustfmt::skip]
    let rows: &[(&str, (&str, &str))] = &[
        ("# T\n\n## One\n\n<!-- old -->\n\nAlpha.\n", ("old", "new")),
        ("# T\n\n## One\n\nAlpha.\n<!-- old -->\nBeta.\n", ("old", "new words")),
        ("# T\n\n## One\n\n<!--\nold\n\nlines\n-->\n\nAlpha.\n", ("old\n", "new\nand more\n")),
        ("# T\n\n## One\n\n- item\n\n  <!-- old -->\n\n  more\n", ("old", "new")),
        ("# T\r\n\r\n## One\r\n\r\n<!-- old -->\r\n\r\nAlpha.\r\n", ("old", "new")),
        ("# T\n\n```md\n<!-- kept -->\n```\n\n<!-- old -->\n", ("old", "new")),
        ("# T\n\nUse `<!-- x -->` here.\n\n<!-- old -->\n", ("old", "new")),
    ];
    for &(base, (from, to)) in rows {
        let edited = base.replacen(from, to, 1);
        let replies = try_parse("Markdown", "a.md", &[base.to_owned(), edited.clone()]);
        let [Some(before), Some(after)] = &replies[..] else {
            panic!("{base:?}: not keyed");
        };
        assert_eq!(changed(before, after), Vec::<&str>::new(), "{base:?}");
        assert_eq!(before.module, after.module, "{base:?} module");
    }
}

// An edit to `<!-- -->` text inside an inline code span or a fence is a real
// change: one body change, the section's, with both sides keyed.
#[test]
fn markdown_comment_lookalike_in_code_reports_one_body_change() {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        ("# T\n\n## One\n\nUse `<!-- old -->` here.\n", "One"),
        ("# T\n\n## One\n\nUse ``a ` <!-- old -->`` here.\n", "One"),
        ("# T\n\n## One\n\n```html\n<!-- old -->\n```\n", "One"),
        ("# T\n\n## One\n\n~~~~\n<!-- old -->\n~~~\n~~~~\n", "One"),
        // Control: plain text.
        ("# T\n\n## One\n\nold text.\n", "One"),
    ];
    for &(base, edited) in rows {
        let after = base.replacen("old", "new", 1);
        let replies = try_parse("Markdown", "a.md", &[base.to_owned(), after]);
        let [Some(before), Some(after)] = &replies[..] else {
            panic!("{base:?}: not keyed");
        };
        assert_eq!(changed(before, after), vec![edited], "{base:?}");
    }
}

// Adversarial Markdown pairs: in each, the edited text renders or may render,
// so the edit must be reported (by the keys or by the host's byte fallback).
#[test]
fn markdown_text_that_only_looks_like_a_comment_is_reported() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str, &str)] = &[
        // Adding or removing a comment block.
        ("a.md", "# T\n\nAlpha.\n", "Alpha.\n", "Alpha.\n\n<!-- old -->\n"),
        ("a.md", "# T\n\n<!-- old -->\n\nAlpha.\n", "<!-- old -->\n", ""),
        // A comment in a list item whose later lines leave the item.
        ("a.md", "# T\n\n- a\n\n  <!-- x\nold -->\n", "old", "new"),
        // A comment that interrupts a paragraph, over several lines.
        ("a.md", "# T\n\nAlpha\n<!-- x\nold -->\n", "old", "new"),
        // Fences inside list items and quotes, and an indented fence.
        ("a.md", "# T\n\n- ```\n  <!-- old -->\n  ```\n", "old", "new"),
        ("a.md", "# T\n\n> ```\n> <!-- old -->\n> ```\n", "old", "new"),
        ("a.md", "# T\n\n- a\n\n   ```\n   x\n```\n\n<!-- old -->\n", "old", "new"),
        // An unclosed fence runs to the end.
        ("a.md", "# T\n\n```\ncode\n\n<!-- old -->\n", "old", "new"),
        // Raw-text elements and HTML blocks.
        ("a.md", "# T\n\n<pre>\n\n<!-- old -->\n\n</pre>\n", "old", "new"),
        ("a.md", "# T\n\n<script>\nlet a = 1;\n\n<!-- old -->\n</script>\n", "old", "new"),
        ("a.md", "# T\n\nType <textarea>\n\n<!-- old -->\n", "old", "new"),
        ("a.md", "# T\n\n<div title=\"\n\n<!-- old -->\n\n\">x</div>\n", "old", "new"),
        // Escaped, inline, quoted and indented lookalikes.
        ("a.md", "# T\n\n\\<!-- old -->\n", "old", "new"),
        ("a.md", "# T\n\nAlpha <!-- old --> beta.\n", "old", "new"),
        ("a.md", "# T\n\n> <!-- old -->\n", "old", "new"),
        ("a.md", "# T\n\n\t<!-- old -->\n", "old", "new"),
        ("a.md", "# T\n\nAlpha.\n\n    <!-- old -->\n", "old", "new"),
        // Text after the closer, and comments HTML ends elsewhere.
        ("a.md", "# T\n\n<!-- x --> old\n", "old", "new"),
        ("a.md", "# T\n\n<!-- a -- old -->\n", "old", "new"),
        ("a.md", "# T\n\n<!-- a --!> old -->\n", "old", "new"),
        ("a.md", "# T\n\n<!--> old -->\n", "old", "new"),
        ("a.md", "# T\n\n<!---> old -->\n", "old", "new"),
        ("a.md", "# T\n\n<!-- old --->\n", "old", "new"),
        ("a.md", "# T\n\n<!-- old\n", "old", "new"),
        // Front matter and math are data.
        ("a.md", "---\nk: <!-- old -->\n---\n\n# T\n", "old", "new"),
        ("a.md", "---\nk: 1\n\n<!-- old -->\n\n---\n\n# T\n", "old", "new"),
        ("a.md", "# T\n\n$$\nx\n\n<!-- old -->\n\n$$\n", "old", "new"),
        // A carriage return alone ends a line.
        ("a.md", "# T\n\n- a\n\n  <!-- x\rold -->\n", "old", "new"),
        ("a.md", "<!-- x -->\r- a\r\r  <!-- y\rold -->\r", "old", "new"),
        // Other dialects read comments their own way.
        ("a.mdx", "# T\n\n<!-- old -->\n", "old", "new"),
        // A comment a tool reads.
        ("a.md", "# T\n\n<!-- markdownlint-disable MD001 -->\n", "MD001", "MD002"),
        ("a.md", "# T\n\n<!--[if IE]> old <![endif]-->\n", "old", "new"),
    ];
    for &(path, base, from, to) in rows {
        let edited = base.replacen(from, to, 1);
        assert_ne!(base, edited, "{base:?}");
        assert!(
            reported("Markdown", path, base, &edited),
            "{path} {base:?}: {from:?} -> {to:?} reported no change"
        );
    }
}

// PowerShell: comment-only edits change no key, around literals whose
// escapes a backslash-only reader gets wrong.
#[test]
fn powershell_comment_edits_change_no_key() {
    #[rustfmt::skip]
    let rows: &[(&str, (&str, &str))] = &[
        ("function M {\n    # old\n    return 1\n}\n", ("old", "new")),
        ("function M {\n    <# old\n    lines #>\n    return 1\n}\n", ("old", "new")),
        ("function M {\n    return 1 # old\n}\n", ("old", "new")),
        ("function M {\n    return \"a`\"b\" # old\n}\n", ("old", "new")),
        ("function M {\n    return 'it''s' # old\n}\n", ("old", "new")),
        ("function M {\n    return \"a\"\"b\" <# old #>\n}\n", ("old", "new")),
        ("function M {\n    $s = @\"\nhere \"quoted\" # kept\n\"@ # old\n    return $s\n}\n", ("old", "new")),
        ("function M {\n    $s = @'\nit's # kept\n'@\n    # old\n    return $s\n}\n", ("old", "new")),
        ("function M {\n    Write-Output a `\n        b # old\n}\n", ("old", "new")),
        ("function M {\n    # it's \"x\" old\n    return 1\n}\n", ("old", "new")),
    ];
    for &(base, (from, to)) in rows {
        let edited = base.replacen(from, to, 1);
        let replies = try_parse("PowerShell", "a.ps1", &[base.to_owned(), edited]);
        let [Some(before), Some(after)] = &replies[..] else {
            panic!("{base:?}: not keyed");
        };
        assert_eq!(changed(before, after), Vec::<&str>::new(), "{base:?}");
        assert_eq!(before.module, after.module, "{base:?} module");
    }
}

// Adversarial PowerShell pairs: the edited text is code or literal text,
// so the edit must be reported (by the keys or by the host's byte fallback).
#[test]
fn powershell_literal_and_escape_edits_are_reported() {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        // A backtick-escaped quote, then `#` inside the string.
        ("function M {\n    return \"a`\"# old\"\n}\n", "old", "new"),
        ("function M {\n    return \"a\"\"# old\"\n}\n", "old", "new"),
        ("function M {\n    return 'a''# old'\n}\n", "old", "new"),
        ("function M {\n    return \"a\n# old\"\n}\n", "old", "new"),
        // A backtick outside a literal escapes `#` and the space before it.
        ("function M {\n    Write-Output a `#old\n}\n", "old", "new"),
        ("function M {\n    Write-Output a` #old\n}\n", "old", "new"),
        ("function M {\n    Write-Output a#old\n}\n", "old", "new"),
        ("function M {\n    Write-Output (#old\n    )\n}\n", "old", "new"),
        // Here-strings hold comment lookalikes, and end only at a line start.
        ("function M {\n    return @\"\n# old\n\"@\n}\n", "old", "new"),
        ("function M {\n    return @'\n<# old #>\n'@\n}\n", "old", "new"),
        ("function M {\n    return @\"\na \"@ # old\n\"@\n}\n", "old", "new"),
        ("function M {\n    return @\"\na `\n\"@ # old\n\"@\n}\n", "old", "new"),
        ("function M {\n    return @\" # x\nold\n\"@\n}\n", "old", "new"),
        // Subexpressions, braced names, stop-parsing and curly quotes.
        ("function M {\n    return \"a $(\"b\" # old\n    ) c\"\n}\n", "old", "new"),
        ("function M {\n    return ${a#old}\n}\n", "old", "new"),
        ("function M {\n    cmd --% a #old\n}\n", "old", "new"),
        ("function M {\n    return \u{2018}a # old\u{2019}\n}\n", "old", "new"),
        ("function M {\n    return \u{201c}a # old\u{201d}\n}\n", "old", "new"),
        // Comments tools read: #Requires, help and signatures.
        ("#Requires -Modules Old\nfunction M {\n    return 1\n}\n", "Old", "New"),
        ("function M {\n    <#\n    .SYNOPSIS\n    old\n    #>\n    return 1\n}\n", "old", "new"),
        ("function M {\n    # .SYNOPSIS\n    # old\n    return 1\n}\n", "old", "new"),
        ("function M {\n    return 1\n}\n# SIG # Begin signature block\n# MIIold\n# SIG # End signature block\n", "old", "new"),
        // Block comments that nest, and a continuation over CRLF that joins
        // the next line's `#` to a word.
        ("function M {\n    <# outer <# inner #>\n    #> Write-Output old\n}\n", "old", "new"),
        ("Write-Output a`\r\n#old\r\nfunction M {\r\n    return 1\r\n}\r\n", "old", "new"),
        ("Write-Output a`\r\n<#old#>\r\nfunction M {\r\n    return 1\r\n}\r\n", "old", "new"),
        // A carriage return alone ends a comment.
        ("function M {\n    # note\r    Write-Output old\n}\n", "old", "new"),
        // Whitespace that separates command arguments.
        ("function M {\n    Write-Output a -b\n}\n", "a -b", "a-b"),
        ("function M {\n    Write-Output a .b\n}\n", "a .b", "a.b"),
        ("function M {\n    Write-Output 'a' 'b'\n}\n", "'a' 'b'", "'a''b'"),
        // Control: code.
        ("function M {\n    return 1\n}\n", "1", "2"),
    ];
    for &(base, from, to) in rows {
        let edited = base.replacen(from, to, 1);
        assert_ne!(base, edited, "{base:?}");
        assert!(
            reported("PowerShell", "a.ps1", base, &edited),
            "{base:?}: {from:?} -> {to:?} reported no change"
        );
    }
}

// The Python coding-line check reads the file's first two lines once, however
// many comments mention `coding`; an encoding comment past line two is prose.
#[test]
fn python_coding_line_check_reads_the_prefix_once() {
    let mut src = String::from("# first\n# second\n");
    for i in 0..400 {
        src.push_str(&format!(
            "def f{i}():\n    # coding note {i}\n    return {i}\n"
        ));
    }
    crate::syntax::change::CODING_BYTES_READ.with(|n| n.set(0));
    let replies = parse("Python", "a.py", &[src.clone()]);
    assert_eq!(replies[0].entities.len(), 400);
    let read = crate::syntax::change::CODING_BYTES_READ.with(|n| n.get());
    assert_eq!(read, "# first\n# second\n".len(), "bytes read");
    // Line three and later: a comment, so editing it is no change.
    let replies = parse(
        "Python",
        "a.py",
        &[
            src.clone(),
            src.replacen("coding note 7", "coding note 8", 1),
        ],
    );
    assert_eq!(changed(&replies[0], &replies[1]), Vec::<&str>::new());
    assert_eq!(replies[0].module, replies[1].module);
}

// The cgo preamble scan reads a run of comments before `import "C"` once,
// not once per comment, and does not run at all without a `"C"`.
#[test]
fn cgo_preamble_scan_reads_each_comment_run_once() {
    let mut src = String::from("package p\n\n");
    for i in 0..300 {
        src.push_str(&format!("// #define N{i} {i}\n"));
    }
    src.push_str("import \"C\"\n\nfunc F() {}\n");
    crate::syntax::change::CGO_STEPS.with(|n| n.set(0));
    let replies = parse(
        "Go",
        "a.go",
        &[src.clone(), src.replacen("N7 7", "N7 8", 1)],
    );
    let steps = crate::syntax::change::CGO_STEPS.with(|n| n.get());
    // Two sources, each scanning its 300 comment ends and the import once.
    assert!(steps <= 2 * 302, "{steps} steps");
    assert_ne!(replies[0].module, replies[1].module, "preamble edit");
    let plain = src.replace("import \"C\"\n", "");
    crate::syntax::change::CGO_STEPS.with(|n| n.set(0));
    let replies = parse(
        "Go",
        "a.go",
        &[plain.clone(), plain.replacen("N7 7", "N7 8", 1)],
    );
    assert_eq!(crate::syntax::change::CGO_STEPS.with(|n| n.get()), 0);
    assert_eq!(replies[0].module, replies[1].module, "plain comment edit");
}

// The keys read the declaration parser's tree when it is the tree of the
// file's own bytes, and parse again only otherwise.
#[test]
fn change_keys_reuse_the_declaration_parse_tree() {
    let count = |language: &str, path: &str, src: &str| {
        crate::syntax::change::KEY_PARSES.with(|n| n.set(0));
        let replies = try_parse(language, path, &[src.to_owned()]);
        assert!(replies[0].is_some(), "{language}: not keyed");
        crate::syntax::change::KEY_PARSES.with(|n| n.get())
    };
    assert_eq!(
        count("Go", "a.go", "package p\n\nfunc F() int {\n\treturn 1\n}\n"),
        0
    );
    assert_eq!(count("Python", "a.py", "def f():\n    return 1\n"), 0);
    assert_eq!(count("Lua", "a.lua", "function f()\n  return 1\nend\n"), 0);
    // The C declaration walk also hands its tree to the change-key pass.
    assert_eq!(count("C", "a.c", "int f(void) {\n    return 1;\n}\n"), 0);
}

#[test]
fn blood_decoration_change_is_reported() {
    let base = "namespace app\n\n@derive(Eq)\nstruct Item {\n    val: i32,\n}\n";
    let edited = "namespace app\n\n@derive(Eq, Hash)\nstruct Item {\n    val: i32,\n}\n";
    let replies = parse("Blood", "a.blood", &[base.to_owned(), edited.to_owned()]);
    assert!(
        changed(&replies[0], &replies[1]).contains(&"app.Item"),
        "expected @derive change to be reported on app.Item"
    );
}

// A backtick escapes the line end after it, LF or CRLF, so a `#` that opens
// the continued line is joined to the word before it, not a comment: the
// PowerShell table must not drop it (it gives the file no keys instead).
#[test]
fn powershell_continued_line_marker_is_not_dropped_as_a_comment() {
    let syntax = crate::syntax::change::lexical::syntax("PowerShell").unwrap();
    for src in [
        "Write-Output a`\n#old\n",
        "Write-Output a`\r\n#old\r\n",
        "Write-Output a`\r\n<#old#>\r\n",
        "Write-Output a` #old\r\n",
    ] {
        let kept = crate::syntax::change::lexical::tokens(&syntax, src.as_bytes())
            .is_none_or(|tokens| tokens.iter().any(|t| src[t.clone()].contains("old")));
        assert!(kept, "{src:?}: the continued line was dropped");
    }
}
