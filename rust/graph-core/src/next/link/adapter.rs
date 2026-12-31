//! The admission and ownership decisions for a mixed request's unselected
//! producers. They share the matcher and the link transaction, but never
//! read a selected backend's dispatch table.
use super::{
    families, Extent, FilePass, Names, Receivers, Recursion, Rules, Script, Sibling, Stage,
};

fn scans(language: &str) -> bool {
    matches!(
        language,
        "Bash"
            | "C#"
            | "Clojure"
            | "ClojureScript"
            | "Dart"
            | "Elixir"
            | "Erlang"
            | "F#"
            | "Go"
            | "Groovy"
            | "Haskell"
            | "Java"
            | "JavaScript"
            | "Julia"
            | "Kotlin"
            | "Lua"
            | "Objective-C"
            | "Objective-C++"
            | "OCaml"
            | "Perl"
            | "PHP"
            | "Python"
            | "R"
            | "Ruby"
            | "Rust"
            | "Scala"
            | "SQL"
            | "Swift"
            | "TypeScript"
            | "Vue"
            | "Svelte"
            | "Astro"
            | "Zig"
            | "Zsh"
    )
}

pub(super) fn policy(language: &str) -> (bool, Rules) {
    let mut rules = Rules::default();
    match language {
        "Go" => {
            rules.pass = FilePass::Go;
            rules.recursion = Recursion::Direct;
            rules.sibling = Sibling::Package;
        }
        "C" => {
            rules.pass = FilePass::Native;
            rules.recursion = Recursion::C;
        }
        "C++" => {
            rules.pass = FilePass::Native;
            rules.receivers = Receivers::NativeAndShared;
        }
        "Rust" => {
            rules.mask = Some(families::rust_mask);
            rules.augment = Some(families::rust_augment);
            rules.recursion = Recursion::Generic;
        }
        "Python" => {
            rules.names = Names::Python;
            rules.mask = Some(families::python_mask);
            rules.recursion = Recursion::Direct;
            rules.stubs = Some(families::python_stubs);
        }
        "COBOL" | "Fortran" => rules.project = Some(Stage::Legacy),
        "Visual Basic .NET" | "XAML" | "MSBuild Project" => rules.project = Some(Stage::Dotnet),
        "C#" => rules.candidate = Some(families::constructor_candidate),
        "Common Lisp" | "Robot Framework" | "GDScript" | "DreamMaker" => {
            rules.project = Some(Stage::Scripts)
        }
        "Verilog" | "SystemVerilog" => rules.project = Some(Stage::Verilog),
        "MATLAB" => rules.project = Some(Stage::Matlab),
        "Blood" => rules.project = Some(Stage::Blood),
        "Solidity" => rules.project = Some(Stage::Solidity),
        "Markdown" => rules.project = Some(Stage::Markdown),
        "JavaScript" => rules.script = Script::Dynamic,
        "TypeScript" => {
            rules.script = Script::Typed;
            rules.candidate = Some(families::typescript_candidate);
        }
        "Vue" => rules.script = Script::Vue,
        "Svelte" | "Astro" => rules.script = Script::Component,
        "Java" => rules.java_receivers = true,
        "F#" => rules.pass = FilePass::FSharp,
        "Objective-C" => rules.receivers = Receivers::Messages,
        "Objective-C++" => rules.pass = FilePass::ObjCpp,
        "Elixir" => rules.receivers = Receivers::MaskedDirect,
        "Erlang" => rules.pass = FilePass::Erlang,
        "Haskell" => rules.pass = FilePass::Haskell,
        "OCaml" => rules.pass = FilePass::Ocaml,
        "Apex" => rules.pass = FilePass::Apex,
        "Pascal" => rules.pass = FilePass::Pascal,
        "PowerShell" => rules.pass = FilePass::PowerShell,
        "Blade" | "Liquid" => rules.pass = FilePass::Template,
        "Razor" => rules.pass = FilePass::TemplateImports,
        "SQL" => rules.pass = FilePass::Sql,
        "Scala" => rules.names = Names::Scala,
        "Ruby" => {
            rules.mask = Some(families::ruby_mask);
            rules.augment = Some(families::ruby_augment);
        }
        "Julia" => rules.names = Names::Julia,
        "PHP" => rules.names = Names::Namespaced,
        "Dart" => {
            rules.names = Names::Dart;
            rules.sibling = Sibling::Directory;
        }
        "Zig" => {
            rules.names = Names::Zig;
            rules.mask = Some(families::zig_mask);
        }
        "Bash" | "Zsh" => rules.augment = Some(families::shell_augment),
        _ => {}
    }
    if rules.script != Script::None {
        rules.stubs = Some(families::script_stubs);
    }
    if matches!(language, "Blood" | "MATLAB" | "Verilog" | "SystemVerilog") {
        rules.pass = FilePass::ProjectOnly;
    }
    rules.file_scope = match language {
        "PHP" | "C++" => Some("namespace"),
        "Go" | "Python" => Some("variable"),
        "Lua" => Some("module"),
        _ => None,
    };
    rules.extent = match language {
        "Julia" | "OCaml" | "Dart" | "C#" | "C" | "C++" | "Clojure" | "ClojureScript"
        | "Kotlin" | "Scala" | "PHP" | "SQL" => Extent::Bytes,
        "Lua" => Extent::Members,
        "Ruby" | "Zig" => Extent::Tasks,
        _ if rules.script != Script::None => Extent::StaticBlocks,
        _ => Extent::Lines,
    };
    rules.routes = matches!(
        language,
        "Go" | "JavaScript" | "TypeScript" | "C#" | "PHP" | "Ruby" | "Java" | "Python"
    );
    rules.extensions = matches!(language, "C#" | "Kotlin");
    rules.methods = matches!(
        language,
        "Java"
            | "C#"
            | "C++"
            | "Dart"
            | "Elixir"
            | "Groovy"
            | "Kotlin"
            | "Scala"
            | "Ruby"
            | "Swift"
            | "Rust"
    );
    (scans(language), rules)
}
