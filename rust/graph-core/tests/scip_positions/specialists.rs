use super::{check, measured};

#[test]
fn julia_direct_calls_ignore_comments_strings_and_declarations() {
    let src = "module Example\ntarget(x) = x\nfunction run(x)\n \"λ target(x)\"; target(x); target(x) # target(x)\nend\nend\n";
    let rows = measured(&[("Sample.jl", "Julia", src)]);
    check(&rows, "Example.target", &[[3, 17, 3, 23], [3, 28, 3, 34]]);
}

#[test]
fn erlang_local_calls_ignore_comments_and_strings() {
    let src = "-module(demo).\ntarget(X) -> X.\nrun(X) -> \"λ target(X)\", target(X), target(X). % target(X)\n";
    let rows = measured(&[("demo.erl", "Erlang", src)]);
    check(&rows, "target", &[[2, 26, 2, 32], [2, 37, 2, 43]]);
}

#[test]
fn haskell_applications_exclude_callback_arguments() {
    let src = "module Demo where\ntarget x = x\nrun x = (\"λ target x\", target x, target x, map target [x]) -- target x\n";
    let rows = measured(&[("Demo.hs", "Haskell", src)]);
    check(&rows, "target", &[[2, 24, 2, 30], [2, 34, 2, 40]]);
}

#[test]
fn ocaml_applications_exclude_callable_arguments() {
    let src = "let target x = x\nlet run x = (\"λ target x\", target x, target x, List.map target [x]) (* target x *)\nlet shadow target x = target x\n";
    let rows = measured(&[("demo.ml", "OCaml", src)]);
    check(&rows, "target", &[[1, 28, 1, 34], [1, 38, 1, 44]]);
}

#[test]
fn ocaml_shadowing_stops_at_scope_boundaries() {
    let src = r#"let helper x = x
let via_match v = match v with
  | Some helper when helper 1 -> helper 2
  | _ -> helper 3
let via_fun () =
  List.iter (fun helper -> helper ()) [];
  helper 4
let via_let () =
  let helper = helper 5 in
  helper 6
let via_for () =
  for helper = helper 7 to 10 do
    helper 8
  done
"#;
    let rows = measured(&[("demo.ml", "OCaml", src)]);
    check(
        &rows,
        "helper",
        // Site groups follow caller ID order: via_for, via_fun, via_let, via_match.
        &[
            [11, 15, 11, 21],
            [6, 2, 6, 8],
            [8, 15, 8, 21],
            [3, 9, 3, 15],
        ],
    );
}

#[test]
fn applications_respect_parameter_bindings_and_qualified_names() {
    let ml = measured(&[
        (
            "demo.ml",
            "OCaml",
            "let run x = Other.target x\nlet shadow target x = target x\n",
        ),
        ("other.ml", "OCaml", "let target x = x\n"),
    ]);
    check(&ml, "target", &[[0, 18, 0, 24]]);
    let hs = measured(&[
        ("Demo.hs", "Haskell", "module Demo where\nimport qualified Other as O\nrun x = O.target x\nshadow target x = target x\n"),
        ("Other.hs", "Haskell", "module Other where\ntarget x = x\n"),
    ]);
    check(&hs, "target", &[[2, 10, 2, 16]]);
    let erl = measured(&[
        (
            "demo.erl",
            "Erlang",
            "-module(demo).\nrun(X) -> other:target(X), unknown:target(X).\n",
        ),
        ("other.erl", "Erlang", "-module(other).\ntarget(X) -> X.\n"),
    ]);
    check(&erl, "target", &[[1, 16, 1, 22]]);
    let jl = measured(&[(
        "demo.jl",
        "Julia",
        "target(x) = x\nrun(x) = target(x)\nshadow(target, x) = target(x)\n",
    )]);
    check(&jl, "target", &[[1, 9, 1, 15]]);
}

#[test]
fn erlang_arity_siblings_do_not_share_sites() {
    let src = "-module(demo).\ntarget(X) -> X.\ntarget(X, Y) -> X + Y.\nrun(X) -> target(X), target(X, X).\n";
    let files = [("demo.erl", "Erlang", src)];
    let native = super::provider(&files, false);
    let rows = measured(&files);
    assert_eq!(rows.len(), 2);
    // Each application must target the declaration with the matching arity.
    for (signature, start) in [("target(X)", 10), ("target(X, Y)", 21)] {
        let target = native
            .iter()
            .find(|row| row["symbol"]["signature"] == signature)
            .unwrap();
        let id = target["symbol"]["id"].as_str().unwrap();
        check(&rows, id, &[[3, start, 3, start + 6]]);
    }
    for row in rows {
        assert_eq!(row["sites_omitted"], 0);
        assert_eq!(row["sites_dropped"], 0);
    }
}

#[test]
fn julia_nearest_overload_is_a_native_hint_only() {
    let source = "target(x) = x\ntarget(x,y) = x+y\nrun(x) = target(x) + target(x,x) # target(x)\n";
    let files = [("main.jl", "Julia", source)];
    let native = super::provider(&files, false);
    let calls: Vec<_> = native.iter().filter(|row| row["type"] == "CALLS").collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["resolution"], "name_only");
    assert_eq!(calls[0]["relation_scope"], "file");
    let rows = measured(&files);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["to_id"], calls[0]["to_id"]);
    assert_eq!(rows[0]["sites_omitted"], 2);
    assert!(rows[0]["sites"].as_array().unwrap().is_empty());

    // Module overloads are blocked before any native relation exists.
    let module = format!("module Example\n{source}end\n");
    let files = [("main.jl", "Julia", module.as_str())];
    assert!(!super::provider(&files, false)
        .iter()
        .any(|r| r["type"] == "CALLS"));
    assert!(measured(&files).is_empty());
}

#[test]
fn julia_globally_unique_name_only_calls_keep_their_sites() {
    let rows = measured(&[
        ("main.jl", "Julia", "run(x) = target(x)\n"),
        ("other.jl", "Julia", "target(x) = x\n"),
    ]);
    check(&rows, "target", &[[0, 9, 0, 15]]);
}
