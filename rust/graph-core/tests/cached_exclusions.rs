// Exercise the private transport with the same source and symbol metadata
// on a cold run and a fully reused run, including zero-symbol importers.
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
        json!({"version":2,"key":"test","profile":"full","workers":3})
    )
    .unwrap();
    let mut rows = cached.unwrap_or_default().iter().skip(1);
    for (path, language, text) in files {
        let count = cached.map(|_| rows.next().unwrap()["count"].as_u64().unwrap());
        writeln!(input,"{}",json!({"id":format!("file:{path}"),"path":path,"size":text.len(),"language":language,"skip":false,"cached":count})).unwrap();
        input.write_all(text.as_bytes()).unwrap();
        for row in rows.by_ref().take(count.unwrap_or_default() as usize) {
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

#[test]
fn cached_symbols_keep_call_exclusions() {
    let cold = provider(None, false);
    assert_eq!(cold.last().unwrap()["failures"], json!([]));
    let warm = provider(Some(&cold), false);
    assert_eq!(warm[0], json!([2, 9, 9]));
    assert_eq!(warm[1..], cold[1..]);
}

#[test]
fn cached_diagnostics_are_owned_by_host() {
    let cold = provider(None, true);
    let mut warm = provider(Some(&cold), true);
    let failures = &cold.last().unwrap()["failures"];
    assert_eq!(failures.as_array().unwrap().len(), 1);
    assert_eq!(failures[0]["file_path"], "broken.ts");
    let cached = &mut warm.last_mut().unwrap()["failures"];
    assert_eq!(*cached, json!([]));
    // The host appends the diagnostics stored alongside cached symbols.
    *cached = failures.clone();
    assert_eq!(cold[1..], warm[1..]);
}
