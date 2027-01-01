// A chain of OCaml modules of any length, includes, aliases, opens, local
// opens, functor applications or nested modules, completes on a small
// stack, and the rest of the file still binds (trail #3642). A test binary
// of its own: a long chain takes seconds to parse, and the parse budget
// counts the whole process's time, so these must not share a process with
// the other tests.
use graph_core::{snapshot, Profile};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

/// How many nested scopes a lookup walks; beyond, it cannot tell.
const NESTING: usize = 64;

/// A file of `n` links chained one to the next in a shape, a call `z`
/// through the end of the chain and a call `tail` after it. One link per
/// line, as a file of very long lines is taken as minified, and short
/// names, so a chain of 100,000 stays below the 4 MiB read for a file.
fn chain(shape: &str, n: usize) -> String {
    let mut out = String::from("module M0=struct let f x=x end\n");
    match shape {
        "include" => {
            for i in 1..=n {
                out += &format!("module M{i}=struct include M{} end\n", i - 1);
            }
            out += &format!("let z()=M{n}.f()\n");
        }
        "alias" => {
            for i in 1..=n {
                out += &format!("module M{i}=M{}\n", i - 1);
            }
            out += &format!("let z()=M{n}.f()\n");
        }
        // Each module opens the one before: an open brings names in, it
        // does not provide them, so only `M1.g` sees `f`.
        "open" => {
            out += "module M1=struct open M0 let g()=f() end\n";
            for i in 2..=n {
                out += &format!("module M{i}=struct open M{} end\n", i - 1);
            }
            out += &format!("let z()=M{n}.f()\n");
        }
        // `f` is only in the outermost open.
        "let open" => {
            out += "module M1=struct let h x=x end\nlet z()=let open M0 in\n";
            out += &"let open M1 in\n".repeat(n);
            out += "f()\n";
        }
        "application" => {
            out += "module F(X:sig end)=struct let f x=x end\n";
            out += &format!("module A=\n{}M0\n{}\n", "F(\n".repeat(n), ")\n".repeat(n));
            out += "let z()=A.f()\n";
        }
        // One `module rec ... and` group: its modules share a span and are
        // one level deep.
        "group" => {
            out += "module rec A1:sig end=struct end\n";
            for i in 2..n {
                out += &format!("and A{i}:sig end=struct end\n");
            }
            out += &format!("and A{n}:sig end=struct let f x=x let g()=f() end\n");
            out += "let z()=M0.f()\n";
        }
        "nested" => {
            for i in 1..=n {
                out += &format!("module N{i}=struct\n");
            }
            out += "let f x=x let y()=f()\n";
            out += &"end\n".repeat(n);
            out += "let z()=M0.f()\n";
        }
        _ => unreachable!("{shape}"),
    }
    out + "let tail()=M0.f()\n"
}

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A repository whose one commit holds the source as `chain.ml`.
fn repository(name: &str, source: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ocaml-chains-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("chain.ml"), source).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "chain.ml"]);
    git(&repo, &["commit", "-q", "-m", "chain"]);
    repo
}

/// Every CALLS edge of the snapshot as `caller -> callee`, computed on a
/// thread with a 1 MiB stack, so a lookup that recurses once per link of
/// a chain overflows it; and whether the file was parsed whole.
fn calls(repo: &Path, profile: Profile) -> (Vec<String>, Vec<String>) {
    let repo = repo.to_owned();
    let thread = std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(move || {
            let mut out = Vec::new();
            snapshot(&repo, profile, &mut out).unwrap();
            out
        });
    let out = thread.unwrap().join().unwrap();
    let short = |id: &Value| {
        let id = id.as_str().unwrap_or_default();
        id.rsplit_once(":OCaml:").map_or(id, |(_, s)| s).to_owned()
    };
    let mut edges = Vec::new();
    let mut failures = Vec::new();
    for row in serde_json::Deserializer::from_slice(&out).into_iter::<Value>() {
        let row = row.unwrap();
        if row["record_type"] == "relation" && row["type"] == "CALLS" {
            edges.push(format!(
                "{} -> {}",
                short(&row["from_id"]),
                short(&row["to_id"])
            ));
        }
        for f in row["partial_failures"].as_array().into_iter().flatten() {
            failures.push(f["code"].as_str().unwrap_or_default().to_owned());
        }
    }
    edges.sort();
    (edges, failures)
}

fn assert_calls(name: &str, source: &str, check: impl Fn(&[String])) {
    let repo = repository(name, source);
    for profile in [Profile::Fast, Profile::Full] {
        let (edges, failures) = calls(&repo, profile);
        // A nesting deeper than the parser walks is reported and its
        // declarations are not extracted; anything else, such as a parse
        // timeout, would leave the file without symbols.
        let other = failures.iter().any(|f| f != "E_PARSE_DEPTH_EXCEEDED");
        assert!(!other, "{name}: {failures:?}");
        check(&edges);
    }
    let _ = std::fs::remove_dir_all(&repo);
}

/// What `z` binds at the end of a chain: a chain of includes, aliases or
/// applications of any length binds through to its end, followed in a
/// loop or through paths resolved in source order; local opens nested
/// deeper than NESTING cannot tell.
fn assert_chain(shape: &str, n: usize) {
    let target = match shape {
        "include" | "alias" => Some("M0.f"),
        "application" => Some("F.f"),
        "let open" if n < NESTING => Some("M0.f"),
        _ => None,
    };
    let mut expected = vec!["chain.ml:function:tail -> chain.ml:method:M0.f".to_owned()];
    if let Some(target) = target {
        expected.push(format!("chain.ml:function:z -> chain.ml:method:{target}"));
    }
    if shape == "open" {
        expected.push("chain.ml:method:M1.g -> chain.ml:method:M0.f".to_owned());
    }
    expected.sort();
    let name = format!("{}-{n}", shape.replace(' ', "-"));
    assert_calls(&name, &chain(shape, n), |edges| {
        assert_eq!(edges, expected, "{shape} of {n}");
    });
}

const SHAPES: [&str; 5] = ["include", "alias", "open", "let open", "application"];

// One test, one chain at a time, so no parse shares the budget.
#[test]
fn chains_complete_on_a_small_stack() {
    assert!(graph_core::PARSER_EXECUTABLE
        .set(env!("CARGO_BIN_EXE_standalone-graph").into())
        .is_ok());
    for shape in SHAPES {
        assert_chain(shape, 10);
    }
    // The outermost of NESTING - 1 local opens still provides the name;
    // the code inside NESTING + 1 of them gets no edge.
    assert_chain("let open", NESTING - 2);
    assert_chain("let open", NESTING);
    for n in [20_000, 100_000] {
        for shape in SHAPES {
            assert_chain(shape, n);
        }
    }
    for n in [2, NESTING + 6, 20_000] {
        assert_calls(&format!("group-{n}"), &chain("group", n), |edges| {
            // The group's symbols are named after its first module.
            let inside = edges
                .iter()
                .any(|e| e.ends_with(".g -> chain.ml:method:A1.f"));
            assert!(inside, "group {n}: {edges:?}");
            let tail = "chain.ml:function:tail -> chain.ml:method:M0.f".to_owned();
            assert!(edges.contains(&tail), "group {n}: {edges:?}");
        });
    }
    // Modules nested deeper than NESTING cannot tell what a bare name in
    // them binds; the rest of the file still binds. The parser walks 5000
    // levels, so the nesting stays below.
    for (n, inside) in [
        (10, true),
        (NESTING, true),
        (NESTING + 1, false),
        (1_000, false),
    ] {
        assert_calls(&format!("nested-{n}"), &chain("nested", n), |edges| {
            for caller in ["tail", "z"] {
                let edge = format!("chain.ml:function:{caller} -> chain.ml:method:M0.f");
                assert!(edges.contains(&edge), "nested {n}: {edges:?}");
            }
            let y = edges.iter().any(|e| e.contains(".y -> "));
            assert_eq!(y, inside, "nested {n}: {edges:?}");
        });
    }
}
