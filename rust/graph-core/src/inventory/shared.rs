//! Extensions that two languages share. The extension picks the parsed
//! language; the content can move the file to an inventory-only language
//! when it carries that language's markers and none of the default's.
use regex::Regex;
use std::sync::LazyLock;

macro_rules! re {
    ($pattern:literal) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

pub(super) fn classify(path: &str, language: &str, data: &[u8]) -> Option<&'static str> {
    let (_, ext) = path.rsplit_once('.')?;
    match language {
        "Objective-C" if ext.eq_ignore_ascii_case("m") => {
            matlab(&String::from_utf8_lossy(data)).then_some("MATLAB")
        }
        "F#" if ext.eq_ignore_ascii_case("fs") => fs_alternative(&String::from_utf8_lossy(data)),
        "JavaScript" if ext.eq_ignore_ascii_case("gs") => {
            gs_alternative(&String::from_utf8_lossy(data))
        }
        "BitBake" if ext.eq_ignore_ascii_case("bb") => {
            babashka(&String::from_utf8_lossy(data)).then_some("Clojure")
        }
        _ => None,
    }
}

// Blanks the spans a pattern matches, keeping their line breaks so that
// line-anchored markers keep their positions.
fn blank(text: &str, pattern: &Regex) -> String {
    pattern
        .replace_all(text, |m: &regex::Captures| {
            m[0].chars().filter(|c| *c == '\n').collect::<String>()
        })
        .into_owned()
}

// C comments, and the strings and comments of F#, which can quote markers.
fn c_comments(text: &str) -> String {
    blank(text, re!(r"(?s)/\*.*?\*/|//[^\n]*"))
}

fn fsharp_literals(text: &str) -> String {
    blank(
        text,
        re!(r#"(?s)/\*.*?\*/|//[^\n]*|\(\*.*?\*\)|""".*?"""|"(?:[^"\\\n]|\\.)*""#),
    )
}

// A `.m` file is MATLAB by its content, strongest evidence first. A C
// preprocessor line, an Objective-C directive or a C comment keeps it
// Objective-C; a MATLAB comment, function or class definition makes it
// MATLAB. Without either, statements decide: C code (a brace opening or
// closing a body, a method or typed declaration, an Objective-C literal or
// message, outside C comments) keeps it Objective-C, and an assignment, a
// control line or `end`, which C allows only inside a braced body, makes it
// a MATLAB script. A call alone names neither language: `X(red)` is also a
// C macro table. A file with neither, empty for one, stays Objective-C. Octave's `#`
// comments name no directive. MATLAB markers inside a C block comment, and
// C markers inside a MATLAB `%{ ... %}` block, do not count.
fn matlab(text: &str) -> bool {
    m_content(text) == Some(true)
}

// What a `.m` file's content decides: Some(true) for MATLAB, Some(false)
// for Objective-C, None where it names neither (see `matlab`).
pub(super) fn m_content(text: &str) -> Option<bool> {
    let c_family = re!(
        r"(?m)^[ \t]*(?:#[ \t]*(?:import|include|define|undef|if|ifdef|ifndef|elif|else|endif|pragma)\b|@(?:interface|implementation|protocol|class|end|import|property|synthesize)\b|//|/\*)"
    );
    let matlab =
        re!(r"(?m)^[ \t]*(?:%|function(?:[ \t]+[A-Za-z_\[]|[ \t]*\[)|classdef[ \t]+[A-Za-z_(])");
    let block = re!(r"(?ms)^[ \t]*%\{[ \t]*\r?$.*?^[ \t]*%\}[ \t]*\r?$");
    let code = blank(text, block);
    if c_family.is_match(&code) {
        return Some(false);
    }
    let text = blank(text, re!(r"(?s)/\*.*?\*/"));
    if matlab.is_match(&text) {
        return Some(true);
    }
    let c_code = re!(
        r#"(?m)[)\w][ \t]*\{[ \t]*\r?$|^[ \t]*\}[ \t]*(?:else\b|while\b|\r?$)|^[ \t]*[-+][ \t]*\([ \t]*\w|@["\[{]|\^[ \t]*\{|^[ \t]*\[\[|^[ \t]*case\b[^\n]*:[ \t]*\r?$|@(?:autoreleasepool|selector|encode|try|catch|finally|throw|synchronized|dynamic|optional|required)\b|^[ \t]*(?:typedef|struct|enum|union)[ \t]+\w|^[ \t]*return[ \t]+[^;\s%]|^[ \t]*(?:(?:unsigned|signed|const|static|extern|volatile|inline)[ \t]+)*(?:void|char|short|int|long|float|double|bool|id|[A-Za-z_]\w*_t|[A-Z]\w*)[ \t*]+[A-Za-z_]\w*[ \t]*[;=(\[,]|^[ \t]*\[[A-Za-z_]\w*[ \t]+[A-Za-z_]\w*(?::[^\]\n]*)?\][ \t]*;"#
    );
    let statement = re!(
        r"(?m)^[ \t]*(?:end[ \t]*[;,]?[ \t]*\r?$|(?:if|elseif|while|for|parfor|switch|case|otherwise|try|catch|else)\b|\[[^\]\n=]*\][ \t]*=[^=]|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*|\([^()\n]*\)|\{[^{}\n]*\})*[ \t]*=[^=])"
    );
    // A trailing C comment can hide the brace that ends a line.
    if c_code.is_match(&c_comments(&code)) {
        Some(false)
    } else {
        statement.is_match(&text).then_some(true)
    }
}

// GLSL allows only comments before `#version`, so a version line inside an
// F# string or comment does not count. Otherwise any F# declaration outside
// a C comment keeps the default, and GLSL or Forth needs a marker of its own
// outside comments and F# strings.
fn fs_alternative(text: &str) -> Option<&'static str> {
    if re!(r"\A(?:\s|//[^\n]*(?:\n|\z)|/\*(?s:.*?)\*/)*#[ \t]*version\b")
        .is_match(text.trim_start_matches('\u{feff}'))
    {
        return Some("GLSL");
    }
    let fsharp = re!(
        r"(?m)^[ \t]*(?:(?:module|namespace)[ \t]+[A-Za-z_]|open[ \t]+[A-Za-z_]|let[ \t]+(?:rec[ \t]+|mutable[ \t]+|inline[ \t]+|private[ \t]+)*[A-Za-z_(]|type[ \t]+[A-Za-z_][^\n]*[=(]|\[<|\(\*|#(?:light|nowarn|r|load|I)\b)"
    );
    if fsharp.is_match(&c_comments(text)) {
        return None;
    }
    let code = fsharp_literals(text);
    let glsl = re!(
        r"(?m)^[ \t]*(?:(?:precision|uniform|varying|attribute)[ \t]+[A-Za-z_]|layout[ \t]*\(|void[ \t]+main[ \t]*\()|\bgl_(?:FragColor|FragCoord|Position|FragData)\b"
    );
    if glsl.is_match(&code) {
        return Some("GLSL");
    }
    // A colon definition at the margin, a backslash comment or a stack
    // comment such as `( n -- n )`.
    let forth = re!(r"(?m)^(?::[ \t]+\S|\\(?:[ \t]|$)|[ \t]*\([ \t][^)\n]*--[^)\n]*\))");
    forth.is_match(&code).then_some("Forth")
}

// A regular expression literal starts where an operand is expected, so a
// quote or backtick inside it opens no string.
fn js_literals(text: &str) -> String {
    blank(
        text,
        re!(
            r#"(?ms)/\*.*?\*/|//[^\n]*|(?:^|[=(,:\[!&|?{};+\-*%<>~^])[ \t]*/(?:[^/\\\n\[]|\\.|\[(?:[^\]\\\n]|\\.)*\])+/[A-Za-z]*|"(?:[^"\\\n]|\\.)*"|'(?:[^'\\\n]|\\.)*'|`(?:[^`\\]|\\.)*`"#
        ),
    )
}

// `.gs` is Google Apps Script unless markers outside comments and strings
// name GLSL, Genie or Gosu. JavaScript cannot follow `void main()` with a
// block, and has no `uses` or `package` statement.
fn gs_alternative(text: &str) -> Option<&'static str> {
    if re!(r"\A(?:\s|//[^\n]*(?:\n|\z)|/\*(?s:.*?)\*/)*#[ \t]*version\b")
        .is_match(text.trim_start_matches('\u{feff}'))
    {
        return Some("GLSL");
    }
    let code = js_literals(text);
    if re!(
        r"(?m)^[ \t]*(?:(?:precision|uniform|varying|attribute)[ \t]+[A-Za-z_]|void[ \t]+main[ \t]*\([ \t]*(?:void)?[ \t]*\)[ \t]*\{)|\bgl_(?:FragColor|FragCoord|Position|FragData)\b"
    )
    .is_match(&code)
    {
        return Some("GLSL");
    }
    if re!(r"(?m)^[ \t]*\[indent=\d+\]|^init[ \t]*\r?$").is_match(&code) {
        return Some("Genie");
    }
    re!(r"(?m)^[ \t]*(?:uses[ \t]+[A-Za-z_][\w.]*(?:\.\*)?|package[ \t]+[A-Za-z_][\w.]*)[ \t]*;?[ \t]*\r?$")
        .is_match(&code)
        .then_some("Gosu")
}

// A Babashka script names `bb` in its shebang or opens with a form; a
// BitBake recipe's first line is an assignment, a directive or a `#` comment.
fn babashka(text: &str) -> bool {
    let mut lines = text.trim_start_matches('\u{feff}').lines().map(str::trim);
    let mut first = lines.next();
    if let Some(line) = first.filter(|line| line.starts_with("#!")) {
        if re!(r"^#!\S*(?:/|[ \t]+)(?:bb|clojure)(?:[ \t]|$)").is_match(line) {
            return true;
        }
        first = lines.next();
    }
    std::iter::once(first)
        .flatten()
        .chain(lines)
        .find(|line| !line.is_empty() && !line.starts_with(';'))
        .is_some_and(|line| {
            // A discard (`#_`) or reader conditional (`#?`) also opens a form.
            line.starts_with('(') || line.starts_with("#_") || line.starts_with("#?")
        })
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn m_files_split_matlab_from_objective_c() {
        for (source, want) in [
            ("function y = foo(x)\n  y = bar(x);\nend\n", Some("MATLAB")),
            ("% script\nx = 1;\nplot(x)\n", Some("MATLAB")),
            ("function [a, b] = pair(x)\na = x; b = x;\n", Some("MATLAB")),
            ("classdef Account < handle\nend\n", Some("MATLAB")),
            (
                "# Octave comment\nfunction r = f(x)\n r = x;\nend\n",
                Some("MATLAB"),
            ),
            // Controls: Objective-C and plain C stay with the extension.
            (
                "#import <Foundation/Foundation.h>\n@implementation Foo\n@end\n",
                None,
            ),
            ("@interface Foo : NSObject\n- (void)run;\n@end\n", None),
            ("int add(int a, int b) { return a + b; }\n", None),
            ("/*\n% not MATLAB\n*/\nint x;\n", None),
            ("// function y = f(x)\nint f(int x) { return x; }\n", None),
            ("#include \"a.h\"\nfunction f;\n", None),
            ("int function = 3;\n", None),
            // A MATLAB marker inside a C block comment that opens mid-line.
            ("int x; /* usage:\nfunction y = f(x)\n% returns y\n*/\nint f(int x) { return x; }\n", None),
            // A C marker inside a MATLAB block comment.
            ("%{\n#include \"mex.h\"\n// C side\n%}\nfunction y = f(x)\n  y = x;\nend\n", Some("MATLAB")),
            ("", None),
            ("\n\n", None),
            // A script of statements alone, with no comment or definition.
            ("data = [3 1 2];\ns = sort(data);\nfprintf('%d\\n', s);\n", Some("MATLAB")),
            ("x = 1;\nplot(x)\n", Some("MATLAB")),
            ("[a, b] = deal(1, 2);\nr.total = a + b;\n", Some("MATLAB")),
            ("for k = 1:3\n  disp(k)\nend\n", Some("MATLAB")),
            ("c = {\n  'a', 'b'\n};\nshow(c)\n", Some("MATLAB")),
            // Statements beside C code stay with the extension.
            ("x = 1;\nint f(void) {\n  return x;\n}\n", None),
            ("static int count = 0;\n", None),
            ("NSString *name = @\"x\";\n", None),
            ("- (void)run;\nx = 1;\n", None),
            ("typedef struct Point Point;\n", None),
            ("[self run];\nx = 1;\n", None),
            ("x = 1;\n}\n", None),
            ("@autoreleasepool\nx = f(1);\n", None),
            // A trailing comment does not hide C code.
            ("if (ready) { // go\n    count = count + 1;\n} // done\n", None),
            ("while (n > 0) { /* loop */\n    n = n - 1;\n}  /* end */\n", None),
            ("arr = @[a, b];\n", None),
            ("d = @{k: v};\n", None),
            ("dispatch_async(q, ^{\n  self.label.text = text;\n});\n", None),
            ("[[NSApp delegate] run];\nx = 1;\n", None),
            ("switch (k)\ncase 1:\n  x = 2;\n", None),
            // A MATLAB anonymous function is no Objective-C literal.
            ("f = @(x) x + 1;\ny = f(2);\n", Some("MATLAB")),
            // A call alone names neither language: a C macro table stays.
            ("X(red)\nX(green)\nX(blue)\n", None),
            ("plot(x)\n", None),
            // A bare name names neither language.
            ("NS_ASSUME_NONNULL_BEGIN\n", None),
        ] {
            assert_eq!(
                classify("lib/a.m", "Objective-C", source.as_bytes()),
                want,
                "{source:?}"
            );
        }
        // Only the .m extension is shared; the language must also match.
        let matlab = b"function y = foo(x)\nend\n";
        assert_eq!(classify("A.M", "Objective-C", matlab), Some("MATLAB"));
        assert_eq!(classify("a.h", "Objective-C", matlab), None);
        assert_eq!(classify("a.mm", "Objective-C++", matlab), None);
        assert_eq!(classify("a.m", "MATLAB", matlab), None);
        assert_eq!(classify("noext", "Objective-C", matlab), None);
    }

    #[test]
    fn gs_files_split_apps_script_from_glsl_genie_and_gosu() {
        for (source, want) in [
            ("function onOpen() {\n  SpreadsheetApp.getUi();\n}\n", None),
            ("const sheet = SpreadsheetApp.getActive();\n", None),
            ("#version 330\nvoid main() {}\n", Some("GLSL")),
            ("uniform float t;\nvoid main() { gl_FragColor = vec4(t); }\n", Some("GLSL")),
            ("[indent=4]\ninit\n    print \"hi\"\n", Some("Genie")),
            ("uses java.util.List\nclass A {}\n", Some("Gosu")),
            ("package acme.billing\nclass A {}\n", Some("Gosu")),
            // Markers quoted by Apps Script comments or strings do not decide.
            ("// uniform float t;\n/* package x\n[indent=4] */\nfunction f() { return 'gl_FragColor'; }\n", None),
            ("var shader = `\n#version 330\nuniform float t;\nvoid main() {}\n`;\n", None),
            ("var a = \"uses java.util\";\n", None),
            // A quote or backtick inside a regular expression literal opens no string.
            ("var re = /`/;\nvar s = `\nuses java.util\n`;\n", None),
            ("var re = /['\"]/g;\nvar s = \"package x\";\n", None),
            ("if (/`/.test(s)) {}\nvar t = `\n[indent=4]\n`;\n", None),
            // Division is not a regular expression.
            ("var a = b / c / d;\nuses java.util.List\n", Some("Gosu")),
        ] {
            assert_eq!(classify("Code.gs", "JavaScript", source.as_bytes()), want, "{source:?}");
        }
        let glsl = b"#version 330\nvoid main() {}\n";
        assert_eq!(classify("a.js", "JavaScript", glsl), None);
    }

    #[test]
    fn bb_files_split_bitbake_from_babashka() {
        for (source, want) in [
            (
                "SUMMARY = \"demo\"\nLICENSE = \"MIT\"\ninherit autotools\n",
                None,
            ),
            ("# (c) 2024 Example\nSUMMARY = \"demo\"\n", None),
            ("do_install() {\n    install -d ${D}${bindir}\n}\n", None),
            ("(ns tasks)\n(defn run [] (println 1))\n", Some("Clojure")),
            (
                ";; a script\n\n(require '[babashka.fs :as fs])\n",
                Some("Clojure"),
            ),
            ("#!/usr/bin/env bb\n(println 1)\n", Some("Clojure")),
            ("#!/usr/bin/env bb\n; only a comment\n", Some("Clojure")),
            ("#_(comment \"scratch\")\n(ns tasks)\n", Some("Clojure")),
            ("#?(:bb (require '[babashka.fs :as fs]))\n", Some("Clojure")),
            ("# _ is not a discard\nSUMMARY = \"x\"\n", None),
            // A parenthesis inside a BitBake value or comment does not decide.
            ("DESCRIPTION = \"(core) tools\"\n(\n", None),
            ("", None),
        ] {
            assert_eq!(
                classify("demo_1.0.bb", "BitBake", source.as_bytes()),
                want,
                "{source:?}"
            );
        }
    }

    #[test]
    fn fs_files_split_glsl_and_forth_from_fsharp() {
        for (source, want) in [
            (
                "#version 330 core\nout vec4 FragColor;\nvoid main() { FragColor = vec4(1.0); }\n",
                Some("GLSL"),
            ),
            (
                "precision mediump float;\nvoid main() { gl_FragColor = vec4(1.0); }\n",
                Some("GLSL"),
            ),
            ("uniform sampler2D tex;\nvoid main() {}\n", Some("GLSL")),
            (
                ": square ( n -- n ) dup * ;\n: cube dup square * ;\n",
                Some("Forth"),
            ),
            ("\\ Forth comment\nvariable x\n", Some("Forth")),
            // Controls: F# stays with the extension.
            ("module M\nlet f x = x + 1\n", None),
            ("namespace App\ntype Point = { X: int }\n", None),
            ("open System\n[<EntryPoint>]\nlet main _ = 0\n", None),
            ("(* comment *)\nlet x = 1\n", None),
            ("let main () =\n    printfn \"void main()\"\n", None),
            ("let f (x: int)\n    : int = x\n", None),
            // A version line after F# source, or in an F# comment, is not GLSL's.
            (
                "module Shaders\nlet frag = \"\"\"\n#version 330\nvoid main() {}\n\"\"\"\n",
                None,
            ),
            ("(*\n#version 330\n*)\nlet x = 1\n", None),
            // A line comment is whole: a version line quoted in it does not count.
            ("// Every shader starts with #version 330 core.\nmodule Game.Shaders\nlet compile (src: string) = src.Length\n", None),
            ("// #version 1.2\nnamespace Lib\ntype T = A | B\n", None),
            // A version line inside a block comment does not count.
            ("/* port of a shader with #version 330 */\nlet x = 1\n", None),
            // GLSL or Forth markers in F# strings and comments do not decide.
            ("printfn \"\"\"\n: not forth\nuniform float t;\n\"\"\"\n", None),
            ("printfn \"gl_FragColor\" // gl_Position\n", None),
            // An F# word in a GLSL comment does not keep the file F#.
            ("/*\n let the light fall off\n*/\nuniform float t;\nvoid main() {}\n", Some("GLSL")),
            // GLSL comments may precede the version line.
            (
                "// License\n/* MIT\n * text */\n\n#version 450\nvoid main() {}\n",
                Some("GLSL"),
            ),
            ("\u{feff}#version 300 es\nvoid main() {}\n", Some("GLSL")),
            ("// just a comment\n", None),
            ("", None),
        ] {
            assert_eq!(
                classify("src/a.fs", "F#", source.as_bytes()),
                want,
                "{source:?}"
            );
        }
        let glsl = b"#version 330\nvoid main() {}\n";
        assert_eq!(classify("A.FS", "F#", glsl), Some("GLSL"));
        assert_eq!(classify("a.fsx", "F#", glsl), None);
        assert_eq!(classify("a.fsi", "F#", glsl), None);
    }
}
