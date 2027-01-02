// Exercise the private transport with the same source and symbol metadata
// on a cold run and a fully reused run, including zero-symbol importers.
// Diagnostic-bearing sources are never published into the extraction pack.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn provider(cached: Option<&[Value]>, malformed: bool) -> Vec<Value> {
    let mut files = vec![
        ("lib.h","C","int target(void);\n"),
        ("lib.c","C","int target(void) { return 0; }\nint fake(void) { return 0; target(); }\nint real(void) { return target(); }\n"),
        ("lib.clj","Clojure","(ns lib)\n(defn target [] 1)\n(defn fake [] '(target))\n(defn real [] (target))\n"),
        ("App.kt","Kotlin","class App {\n fun target() {}\n fun fake() { list.forEach { target -> target() } }\n fun real() { target() }\n}\n"),
        ("app.php","PHP","<?php\nfunction target() {}\nfunction fake() { return target(...); }\nfunction real() { target(); }\n"),
        ("a.go","Go","package a\ntype T struct{ r interface{ target() int } }\nfunc target() int { return 0 }\nfunc fake(target func() int) int { return target() }\nfunc real() int { return target() }\n"),
        ("app.ts","TypeScript","// import('./fake')\nimport('./real');\n"),
        ("fake.ts","TypeScript","export const fake=1;\n"),
        ("real.ts","TypeScript","export const real=1;\n"),
    ];
    if malformed {
        files.push((
            "broken.ts",
            "TypeScript",
            "// import('./fake')\nfunction broken( {\n",
        ));
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_standalone-graph"))
        .arg("--provider-v2")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(
        input,
        "{}",
        json!({"version":2,"key":"test","profile":"full","workers":3,"capture_facts":cached.is_none()})
    )
    .unwrap();
    let mut rows = cached.unwrap_or_default().iter().skip(1);
    for (path, language, text) in files {
        let declarations = cached.map_or(0, |_| rows.next().unwrap()["count"].as_u64().unwrap());
        let facts = cached
            .and_then(|cold| {
                cold.iter()
                    .find(|row| row["record_type"] == "facts" && row["path"] == path)
            })
            .map(|row| &row["facts"]);
        if cached.is_some() {
            assert_eq!(facts.is_some(), path != "broken.ts", "{path}");
        }
        let count = facts.map(|_| declarations);
        writeln!(input,"{}",json!({"id":format!("file:{path}"),"path":path,"size":text.len(),"language":language,"skip":false,"cached":count,"facts":facts})).unwrap();
        input.write_all(text.as_bytes()).unwrap();
        for row in rows.by_ref().take(declarations as usize) {
            if count.is_none() {
                continue;
            }
            // The host echoes each symbol alongside its private fields.
            let cached = json!({
                "Symbol":row["symbol"], "Local":row["local"], "Bodyless":row["bodyless"],
                "Start":row["start"],"End":row["end"],"Line":row["line"],"Declaration":row["declaration"],
                "Params":row["params"],"Types":row["types"], "Linkage":row["linkage"],"Definition":row["definition"],"js_block":[0,0]
            });
            writeln!(input, "{cached}").unwrap();
        }
    }
    writeln!(input, "null").unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let frames: Vec<Value> = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .map(Result::unwrap)
        .collect();

    frames
}

fn replay(cold: &[Value], malformed: bool) {
    let warm = provider(Some(cold), malformed);
    assert_eq!(cold[0], json!([2, if malformed { 10 } else { 9 }]));
    assert_eq!(warm[0], json!([2, if malformed { 10 } else { 9 }, 9]));
    let mut captured = 0;
    let expected: Vec<_> = cold[1..]
        .iter()
        .filter(|row| {
            if row["record_type"] == "facts" {
                captured += 1;
                false
            } else {
                true
            }
        })
        .collect();
    assert_eq!(captured, 9);
    assert_eq!(warm[1..].iter().collect::<Vec<_>>(), expected);
}

#[test]
fn cached_symbols_keep_call_exclusions() {
    let cold = provider(None, false);
    assert_eq!(cold.last().unwrap()["failures"], json!([]));
    replay(&cold, false);
}

#[test]
fn uncached_diagnostics_survive_sibling_reuse() {
    let cold = provider(None, true);
    let failures = &cold.last().unwrap()["failures"];
    assert_eq!(failures.as_array().unwrap().len(), 1);
    assert_eq!(failures[0]["file_path"], "broken.ts");
    replay(&cold, true);
}
