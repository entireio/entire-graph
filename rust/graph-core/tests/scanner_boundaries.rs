// Exercise the production parser worker and both extraction routes. A clean
// parse alone is insufficient: a lost delimiter can turn string data into code.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn scan(files: &[(String, &str, String)], check: impl Fn(&[Value], &[Value])) {
    let mut input = Vec::new();
    writeln!(
        input,
        "{}",
        json!({"version":2,"key":"test","profile":"full","workers":1})
    )
    .unwrap();
    for (path, language, text) in files {
        writeln!(input,"{}",json!({"id":format!("file:{path}"),"path":path,"size":text.len(),"language":language,"skip":false,"cached":null})).unwrap();
        input.extend_from_slice(text.as_bytes());
    }
    input.extend_from_slice(b"null\n");
    for next in [false, true] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_standalone-graph"));
        cmd.env_remove("ENTIRE_GRAPH_NEXT");
        if next {
            cmd.env("ENTIRE_GRAPH_NEXT", "all");
        }
        let mut child = cmd
            .arg("--provider-v2")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let out = std::thread::scope(|scope| {
            let bytes = &input;
            scope.spawn(move || stdin.write_all(bytes).unwrap());
            child.wait_with_output().unwrap()
        });
        assert!(out.status.success(), "next={next}: {}", out.status);
        let rows: Vec<Value> = serde_json::Deserializer::from_slice(&out.stdout)
            .into_iter()
            .map(Result::unwrap)
            .collect();
        let failures = rows.last().unwrap()["failures"].as_array().unwrap();
        check(&rows, failures);
    }
}

fn names<'a>(rows: &'a [Value], path: &str) -> Vec<&'a str> {
    rows.iter()
        .filter_map(|row| row.get("symbol"))
        .filter(|s| s["file_path"] == path)
        .filter_map(|s| s["name"].as_str())
        .collect()
}

#[test]
fn ruby_strings_keep_methods_and_calls() {
    let cases = [
        "append",
        "twice",
        "leading",
        "nested",
        "empty",
        "inline",
        "leadindent",
        "collision",
        "emptyinterp",
        "emptyesc",
        "param",
        "receiver",
        "shadow",
        "sequential",
        "stacked",
        "mixed",
        "placed",
        "prior",
        "append_scope",
        "apostrophe",
    ];
    let files: Vec<_> = cases
        .iter()
        .map(|name| {
            let path = format!("{name}.rb");
            let text = std::fs::read_to_string(format!("tests/testdata/scanners/{path}")).unwrap();
            (path, "Ruby", text)
        })
        .collect();
    scan(&files, |rows, failures| {
        assert!(failures.is_empty(), "{failures:?}");
        for name in cases {
            let make = format!("make_{name}");
            let run = format!("run_{name}");
            assert_eq!(
                names(rows, &format!("{name}.rb")),
                [make.as_str(), run.as_str()]
            );
            assert!(
                rows.iter().any(|r| r["type"] == "CALLS"
                    && r["from_id"].as_str().is_some_and(|s| s.ends_with(&run))
                    && r["to_id"].as_str().is_some_and(|s| s.ends_with(&make))),
                "{run} -> {make}"
            );
        }
    });
}

#[test]
fn ruby_heredoc_text_cannot_open_or_close_scopes() {
    let cases = [
        ("literal_end", "real"),
        ("literal_class", "Real"),
        ("literal_open", "literal_open"),
        ("parameter_scope", "parameter_scope"),
        ("block_scope", "block_scope"),
        ("recovered_loop", "recovered_loop"),
    ];
    let files: Vec<_> = cases
        .iter()
        .map(|(name, _)| {
            let path = format!("{name}.rb");
            let text = std::fs::read_to_string(format!("tests/testdata/scanners/{path}")).unwrap();
            (path, "Ruby", text)
        })
        .collect();
    scan(&files, |rows, failures| {
        assert!(failures.is_empty(), "{failures:?}");
        for (name, expected) in cases {
            assert_eq!(names(rows, &format!("{name}.rb")), [expected], "{name}");
        }
    });
}

#[test]
fn delimiter_state_round_trips() {
    let mut files = Vec::new();
    for (i, text) in [
        "puts <<~\"\"\nhello\n  \n",
        "puts <<-''\nhello\n\t\n",
        "puts <<~\" \tEND\"\nhello\n   \tEND\n",
        &format!("items = []\n{}", "items <<\"text\"\n".repeat(256)),
    ]
    .iter()
    .enumerate()
    {
        files.push((
            format!("extra{i}.rb"),
            "Ruby",
            format!("{text}def after; end\n"),
        ));
    }
    for n in [
        127, 128, 129, 254, 255, 256, 257, 300, 1000, 1011, 1012, 1018, 1019, 1020, 1023, 1024,
        1025, 1200,
    ] {
        let w = "A".repeat(n);
        files.push((
            format!("a{n}.rb"),
            "Ruby",
            format!("puts <<{w}\ndef fake; end\n{w}\ndef after; end\n"),
        ));
        files.push((
            format!("a{n}.tf"),
            "HCL",
            format!("locals {{\n  message = <<{w}\nhello\n{w}\n}}\n"),
        ));
    }
    for n in [127, 128, 129, 255, 256] {
        let h = "#".repeat(n);
        files.push((
            format!("s{n}.swift"),
            "Swift",
            format!("let text = {h}\"value \\{h}(1)\"{h}\nfunc after() {{}}\n"),
        ));
    }
    for (i, (open, close)) in [("<<'é'", "é"), ("<<~été", "  été"), ("<<'雪'", "雪")]
        .iter()
        .enumerate()
    {
        files.push((
            format!("wide{i}.rb"),
            "Ruby",
            format!("puts {open}\ndef fake; end\n{close}\ndef after; end\n"),
        ));
    }
    files.push((
        "siblings.rb".into(),
        "Ruby",
        "puts <<A, <<B\ndef fake; end\nA\ndef other; end\nB\ndef after; end\n".into(),
    ));
    scan(&files, |rows, failures| {
        assert!(failures.is_empty(), "{failures:?}");
        for (path, language, _) in &files {
            let want = if *language == "HCL" {
                "locals"
            } else {
                "after"
            };
            assert_eq!(names(rows, path), [want], "{path}");
        }
    });
}

#[test]
fn broken_classes_recover_at_statement_boundaries() {
    let mut files = Vec::new();
    for (ext, language) in [
        ("ts", "TypeScript"),
        ("tsx", "TypeScript"),
        ("js", "JavaScript"),
    ] {
        for (name, body) in [
            ("flat", "x=/[;".repeat(40)),
            ("lines", "x=/[;\n".repeat(40)),
            ("middle", "x=/[; function middle() {} x=/[;".into()),
            ("middle_prefix", "x=/a[; function middle() {}".into()),
            ("middle_escape", r"x=/\d[; function middle() {}".into()),
            ("middle_sep", "x=/[;\u{2028}function middle() {}".into()),
            (
                "middle_array",
                "oops = ;\nlet a = [function middle() { before() },\n  3];".into(),
            ),
            ("valid_prefix", r"const ok = /a[;\/\]]/;".into()),
            ("valid", r"const ok = /[;\/\]]/;".into()),
        ] {
            files.push((
                format!("{name}.{ext}"),
                language,
                format!("function before() {{}}\n{body}\nfunction after() {{}}\n"),
            ));
        }
    }
    scan(&files, |rows, failures| {
        assert_eq!(
            failures.len(),
            files
                .iter()
                .filter(|(path, _, _)| !path.starts_with("valid"))
                .count(),
            "{failures:?}"
        );
        for (path, _, _) in &files {
            let found = names(rows, path);
            assert!(
                found.contains(&"before")
                    && found.contains(&"after")
                    && (!path.starts_with("middle") || found.contains(&"middle")),
                "{path}: {found:?}"
            );
            assert_eq!(
                failures
                    .iter()
                    .any(|f| f["file_path"] == *path && f["code"] == "E_PARSE_ERROR"),
                !path.starts_with("valid"),
                "{path}"
            );
        }
    });
}
