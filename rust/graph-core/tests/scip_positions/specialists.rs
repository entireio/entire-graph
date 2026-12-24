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
fn erlang_ambiguous_arity_siblings_do_not_share_sites() {
    let src = "-module(demo).\ntarget(X) -> X.\ntarget(X, Y) -> X + Y.\nrun(X) -> target(X), target(X, X).\n";
    let rows = measured(&[("demo.erl", "Erlang", src)]);
    // Two application heads, not four (two candidate targets per head).
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["sites"].as_array().unwrap().is_empty());
    assert_eq!(rows[0]["sites_omitted"], 2);
}
