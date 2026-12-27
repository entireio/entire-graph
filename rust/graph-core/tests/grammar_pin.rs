// Pin the vendored grammars to a corpus of valid constructs. Every file in
// tests/testdata/grammar-pin must index without a partial failure and keep each
// declaration named by a "pin: <kind> <qualified name>" comment. A grammar
// can also lose a declaration without an error node, so the pins matter as
// much as the failures: a grammar update that drops either fails here.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn language(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "c" => "C",
        "clj" => "Clojure",
        "cpp" => "C++",
        "cs" => "C#",
        "cue" => "CUE",
        "dart" => "Dart",
        "erl" => "Erlang",
        "ex" => "Elixir",
        "fs" => "F#",
        "go" => "Go",
        "hs" => "Haskell",
        "java" => "Java",
        "jl" => "Julia",
        "js" | "jsx" => "JavaScript",
        "kt" => "Kotlin",
        "lua" | "luau" => "Lua",
        "m" => "Objective-C",
        "ml" => "OCaml",
        "php" => "PHP",
        "pl" => "Perl",
        "proto" => "Protocol Buffers",
        "ps1" => "PowerShell",
        "py" => "Python",
        "r" => "R",
        "rb" => "Ruby",
        "rs" => "Rust",
        "scala" => "Scala",
        "sh" => "Bash",
        "sol" => "Solidity",
        "sql" => "SQL",
        "swift" => "Swift",
        "tf" => "HCL",
        "ts" | "tsx" | "ets" => "TypeScript",
        "zig" => "Zig",
        "zsh" => "Zsh",
        other => panic!("{}: no language for extension {other:?}", path.display()),
    }
}

#[test]
fn grammar_pin_corpus_parses_cleanly() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/testdata/grammar-pin");
    let mut files: Vec<_> = std::fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let mut child = Command::new(env!("CARGO_BIN_EXE_standalone-graph"))
        .arg("--provider-v2")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let header = json!({"version":2,"key":"pin","profile":"full","workers":2});
    writeln!(input, "{header}").unwrap();
    let mut pins = BTreeMap::new();
    let mut languages = BTreeSet::new();
    for path in &files {
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let text = std::fs::read_to_string(path).unwrap();
        let wanted: BTreeSet<(String, String)> = text
            .lines()
            .filter_map(|line| line.split_once("pin: "))
            .map(|(_, pin)| {
                let mut words = pin.split_whitespace();
                let kind = words.next().unwrap().to_owned();
                (kind, words.next().unwrap().to_owned())
            })
            .collect();
        assert!(!wanted.is_empty(), "{name}: no pins");
        languages.insert(language(path));
        pins.insert(name.clone(), wanted);
        let file = json!({"id":format!("file:{name}"),"path":name,"size":text.len(),"language":language(path),"skip":false,"cached":null});
        writeln!(input, "{file}").unwrap();
        input.write_all(text.as_bytes()).unwrap();
    }
    writeln!(input, "null").unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let frames: Vec<Value> = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .map(Result::unwrap)
        .collect();
    let mut found: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    for symbol in frames.iter().filter_map(|f| f.get("symbol")) {
        found
            .entry(symbol["file_path"].as_str().unwrap().to_owned())
            .or_default()
            .insert((
                symbol["kind"].as_str().unwrap().to_owned(),
                symbol["qualified_name"].as_str().unwrap().to_owned(),
            ));
    }
    let mut problems = Vec::new();
    for failure in frames.last().unwrap()["failures"].as_array().unwrap() {
        problems.push(format!(
            "{}: {} {}",
            failure["file_path"].as_str().unwrap_or_default(),
            failure["code"].as_str().unwrap_or_default(),
            failure["detail"].as_str().unwrap_or_default()
        ));
    }
    for (name, wanted) in &pins {
        let empty = BTreeSet::new();
        let have = found.get(name).unwrap_or(&empty);
        for (kind, qualified) in wanted.difference(have) {
            problems.push(format!("{name}: missing {kind} {qualified}"));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // Each vendored grammar family keeps a corpus file.
    assert!(languages.len() >= 35, "{languages:?}");
}
