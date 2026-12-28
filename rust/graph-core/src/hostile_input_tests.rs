//! Malformed files must never abort the engine. Each case runs through the full
//! populate-and-resolve path; a panic fails the test, and a file either parses
//! or is reported as a partial failure.
use crate::model::*;

const FILES: &[(&str, &str)] = &[
    ("a.vue", "Vue"),
    ("a.svelte", "Svelte"),
    ("a.cshtml", "Razor"),
    ("a.blade.php", "Blade"),
    ("a.liquid", "Liquid"),
    ("a.graphql", "GraphQL"),
    ("a.md", "Markdown"),
    ("a.gd", "GDScript"),
    ("a.dm", "DreamMaker"),
    ("a.lisp", "Common Lisp"),
    ("a.cbl", "COBOL"),
    ("a.cpy", "COBOL"),
    ("a.f90", "Fortran"),
    ("a.pas", "Pascal"),
    ("a.tf", "HCL"),
    ("docker-compose.yml", "YAML"),
    (".github/workflows/w.yml", "YAML"),
    ("a.vb", "Visual Basic .NET"),
    ("a.xaml", "XAML"),
    ("a.vbproj", "MSBuild Project"),
    ("a.c", "C"),
    ("a.m", "MATLAB"),
    ("a.blood", "Blood"),
];

fn bodies() -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = [
        "",
        "\n\n\n",
        "<",
        "<template><",
        "{{ {% @include( <x-",
        "# \n## \n```\n",
        "type T {",
        "class_name\nextends \"\nvar x = preload(\"",
        "/datum/proc/(\n/obj/verb/\n",
        "(defun (",
        "       IDENTIFICATION DIVISION.\n      -    '\n       PROCEDURE DIVISION.\n",
        "end block\nmodule m\n  type, public ::\ncall\n",
        "{$IFDEF FPC}{$MODE(*\nunit ;",
        "resource \"a\" {\n  x = module.\n",
        "services:\n  a:\n    environment:\n    - =\n    image: \"\n",
        "Module M\nSub S(\nEnd Module\n",
        "<Window x:Class=\"\" xmlns:x=\"\">&amp;",
        "<Project><PropertyGroup><RootNamespace>",
        "int f( { \"\n",
        "function [a, ...\nclassdef (\n%{\nhelp end \"x\\\" ...\n x.( end ] function\nend end\n",
    ]
    .iter()
    .map(|s| s.as_bytes().to_vec())
    .collect();
    out.push(vec![0xff, 0xfe, b'<', 0x80, b'\n', 0]);
    out.push("\u{feff}é<ü/>\u{2028}".repeat(50).into_bytes());
    out
}

#[test]
fn malformed_files_never_panic() {
    for body in bodies() {
        let mut inv = Inventory {
            full: true,
            files: FILES
                .iter()
                .map(|&(path, language)| File {
                    id: format!("file:{path}"),
                    path: path.into(),
                    language: language.into(),
                    content: body.clone(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate_with_options(&mut inv, 1, false);
        let mut edges = Vec::new();
        crate::resolve_base_relations(&mut inv, |r| edges.push(r));
        assert!(inv.failures.iter().all(|f| !f.file_path.is_empty()));
    }
}

#[test]
fn deeply_nested_blood_reports_depth_exceeded_without_stack_overflow() {
    let cases = [
        format!(
            "fn main() -> i32 {{ {}1{} }}",
            "(".repeat(600),
            ")".repeat(600)
        ),
        format!(
            "fn main() -> i32 {{ {}1{} }}",
            "{ ".repeat(600),
            " }".repeat(600)
        ),
        format!(
            "fn main(x: {}u64{}) -> i32 {{ 0 }}",
            "Option<".repeat(600),
            ">".repeat(600)
        ),
    ];
    for (idx, body) in cases.into_iter().enumerate() {
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || {
                let mut inv = Inventory {
                    full: true,
                    files: vec![File {
                        id: format!("file:deep_{idx}.blood"),
                        path: format!("deep_{idx}.blood"),
                        language: "Blood".into(),
                        content: body.into_bytes(),
                        ..Default::default()
                    }],
                    ..Default::default()
                };
                crate::populate_with_options(&mut inv, 1, false);
                let mut edges = Vec::new();
                crate::resolve_base_relations(&mut inv, |r| edges.push(r));
                assert!(
                    inv.failures
                        .iter()
                        .any(|f| f.code == "E_PARSE_DEPTH_EXCEEDED"),
                    "case {idx}: expected E_PARSE_DEPTH_EXCEEDED, got {:?}",
                    inv.failures
                );
            })
            .expect("spawn 2 MiB worker thread");
        handle.join().expect("deeply nested Blood panicked");
    }
}
