// Exercise the private transport with the same source and symbol metadata
// on a cold run and a fully reused run, including zero-symbol importers.
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

fn provider(cached: Option<&[Value]>) -> Vec<Value> {
    let files = [
        ("lib.h","C","int target(void);\n"),
        ("lib.c","C","int target(void) { return 0; }\nint fake(void) { return 0; target(); }\nint real(void) { return target(); }\n"),
        ("lib.clj","Clojure","(ns lib)\n(defn target [] 1)\n(defn fake [] '(target))\n(defn real [] (target))\n"),
        ("App.kt","Kotlin","class App {\n fun target() {}\n fun fake() { list.forEach { target -> target() } }\n fun real() { target() }\n}\n"),
        ("app.php","PHP","<?php\nfunction target() {}\nfunction fake() { return target(...); }\nfunction real() { target(); }\n"),
        ("app.ts","TypeScript","// import('./fake')\nimport('./real');\n"),
        ("fake.ts","TypeScript","export const fake=1;\n"),
        ("real.ts","TypeScript","export const real=1;\n"),
    ];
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
    assert_eq!(frames.last().unwrap()["failures"], json!([]));
    frames
}

#[test]
fn cached_symbols_keep_call_exclusions() {
    let cold = provider(None);
    let warm = provider(Some(&cold));
    assert_eq!(warm[0], json!([2, 8, 8]));
    assert_eq!(warm[1..], cold[1..]);
}
