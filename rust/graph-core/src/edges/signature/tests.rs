//! A name a declaration binds as a type parameter is never a repository type.
//! Each case declares real types named like the parameters, and a control
//! that uses the real types keeps its edges.
use crate::model::*;

fn type_edges(language: &str, files: &[(&str, &str)]) -> Vec<String> {
    type_edges_with(language, files, |to| to.name.clone())
}

fn type_edges_with(
    language: &str,
    files: &[(&str, &str)],
    target: impl Fn(&Symbol) -> String,
) -> Vec<String> {
    let mut inv = Inventory {
        full: true,
        ..Default::default()
    };
    for (path, text) in files {
        inv.files.push(File {
            path: (*path).into(),
            language: language.into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        });
    }
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
    let mut edges = Vec::new();
    super::resolve(&inv, &mut |r| {
        if !matches!(r.kind.as_str(), "USES_TYPE" | "PARAM_TYPE" | "RETURNS_TYPE") {
            return;
        }
        let from = symbols().find(|s| s.id == r.from_id).unwrap();
        let to = symbols().find(|s| s.id == r.to_id).unwrap();
        edges.push(format!("{} {} {}", from.qualified_name, r.kind, target(to)));
    });
    edges.sort();
    edges.dedup();
    edges
}

// The control's edges, as `type_edges` reports them.
fn control(from: &str, param: &str, result: &str) -> Vec<String> {
    let mut edges = vec![
        format!("{from} PARAM_TYPE {param}"),
        format!("{from} RETURNS_TYPE {result}"),
        format!("{from} USES_TYPE {param}"),
        format!("{from} USES_TYPE {result}"),
    ];
    edges.sort();
    edges
}

#[test]
fn ocaml_type_positions() {
    let edges = type_edges(
        "OCaml",
        &[(
            "types.ml",
            r#"
type t = int
type user = string
let f t = t + 1
let local x = let user = x in user
let labelled ~(user : string) = user
let generic (x : 't) = x
let scoped (type t) (x : t) = (x : t)
let after (type u) (x : t) = x
let poly : type t. t -> user = fun _ -> ""
let coerce ?(value = (1 :> t)) () = value
class printer = object
  method show (x : t) : user = string_of_int x
end
let control (x : t) : user = string_of_int x
let same (t : t) : t = t
let cast x = (x : user)
let variable x = let y : t = x in y
let pair ((x : t), y) = x + y
let labelled_type ~(value : user) = value
"#,
        )],
    );
    assert_eq!(
        edges,
        [
            "after PARAM_TYPE t",
            "after USES_TYPE t",
            "cast USES_TYPE user",
            "coerce USES_TYPE t",
            "control PARAM_TYPE t",
            "control RETURNS_TYPE user",
            "control USES_TYPE t",
            "control USES_TYPE user",
            "labelled_type PARAM_TYPE user",
            "labelled_type USES_TYPE user",
            "pair PARAM_TYPE t",
            "pair USES_TYPE t",
            "poly RETURNS_TYPE user",
            "poly USES_TYPE user",
            "printer.show PARAM_TYPE t",
            "printer.show RETURNS_TYPE user",
            "printer.show USES_TYPE t",
            "printer.show USES_TYPE user",
            "same PARAM_TYPE t",
            "same RETURNS_TYPE t",
            "same USES_TYPE t",
            "variable USES_TYPE t",
        ]
    );
}

#[test]
fn ocaml_binding_owners() {
    let edges = type_edges(
        "OCaml",
        &[(
            "a.ml",
            r#"
type t = int
type user = string
module M = struct
  let rec left t = t + 1 and right (x : t) = left x
end
let outer x = let inner (u : user) = u in inner x
let lambda = fun (x : t) -> x
let convert : t -> user = string_of_int
"#,
        )],
    );
    assert_eq!(
        edges,
        [
            "M.right PARAM_TYPE t",
            "M.right USES_TYPE t",
            "convert PARAM_TYPE t",
            "convert RETURNS_TYPE user",
            "convert USES_TYPE t",
            "convert USES_TYPE user",
            "lambda PARAM_TYPE t",
            "lambda USES_TYPE t",
            "outer USES_TYPE user",
        ]
    );
}

#[test]
fn ocaml_grouped_lambda_parameters_belong_to_the_binding() {
    let edges = type_edges(
        "OCaml",
        &[(
            "lambda.ml",
            r#"type t = int
let f = (fun (x : t) -> x)
let nested = ((fun (x : t) -> x))
let grouped = begin fun (x : t) -> x end
let typed = ((fun (x : t) -> x) : t -> t)
let callback xs = (List.map (fun (x : t) -> x) xs)
"#,
        )],
    );
    assert_eq!(
        edges,
        [
            "callback USES_TYPE t",
            "f PARAM_TYPE t",
            "f USES_TYPE t",
            "grouped PARAM_TYPE t",
            "grouped USES_TYPE t",
            "nested PARAM_TYPE t",
            "nested USES_TYPE t",
            "typed PARAM_TYPE t",
            "typed USES_TYPE t",
        ]
    );
}

#[test]
fn ocaml_repeated_type_paths_resolve_at_each_occurrence() {
    let edges = type_edges_with(
        "OCaml",
        &[(
            "scopes.ml",
            r#"module M = struct type t = int end
module Inner = struct module M = struct type t = string end end
let f x = (let module M = M in (0 : M.t)), (x : M.t)
let hidden x = let module M = M in (x : M.t)
let both (x : M.t) = (let open Inner in ("" : M.t)), (x : M.t)
"#,
        )],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "both PARAM_TYPE scopes.ml:1",
            "both USES_TYPE scopes.ml:1",
            "both USES_TYPE scopes.ml:2",
            "f USES_TYPE scopes.ml:1",
        ]
    );
}

#[test]
fn ocaml_qualified_annotations() {
    let edges = type_edges(
        "OCaml",
        &[
            (
                "a.ml",
                r#"
type t = int
module M = struct type item = int end
let ok (x : M.item) = x
let unknown (x : External.t) = x
let other (x : Other.user) = x
"#,
            ),
            ("other.ml", "type user = string\n"),
        ],
    );
    assert_eq!(
        edges,
        [
            "ok PARAM_TYPE item",
            "ok USES_TYPE item",
            "other PARAM_TYPE user",
            "other USES_TYPE user"
        ]
    );
}

#[test]
fn ocaml_recursive_module_opens_are_local_to_each_member() {
    let edges = type_edges_with(
        "OCaml",
        &[
            ("inner.ml", "type t = string\n"),
            ("other.ml", "module Inner = struct type t = int end\n"),
            (
                "group.ml",
                r#"module rec A : sig end = struct
  open Other
  let f (x : Inner.t) = x
end and B : sig end = struct
  let before (x : Inner.t) = x
  include Other
  let after (x : Inner.t) = x
end
let outside (x : Inner.t) = x
"#,
            ),
        ],
        |to| to.file_path.to_string(),
    );
    // Both members share a module symbol, but only the items in the
    // enclosing member before the annotation can change its target.
    assert_eq!(
        edges,
        [
            "A.after PARAM_TYPE other.ml",
            "A.after USES_TYPE other.ml",
            "A.before PARAM_TYPE inner.ml",
            "A.before USES_TYPE inner.ml",
            "A.f PARAM_TYPE other.ml",
            "A.f USES_TYPE other.ml",
            "outside PARAM_TYPE inner.ml",
            "outside USES_TYPE inner.ml",
        ]
    );
}

#[test]
fn ocaml_recursive_modules_keep_separate_type_owners() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "group.ml",
                r#"module rec A : sig type t module N : sig type u end type u end = struct
  type t = int
  module N = struct type u = int end
  include N
end
and B : sig type t end = struct
  type t = string
end
let f (x : A.t) = x
let g (x : B.t) = x
let nested (x : A.N.u) = x
let missing (x : B.N.u) = x
"#,
            ),
            (
                "client.ml",
                r#"let first (x : Group.A.t) = x
let second (x : Group.B.t) = x
let child (x : Group.A.N.u) = x
let exported (x : Group.A.u) = x
let leaked (x : Group.B.u) = x
let absent (x : Group.B.N.u) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "child PARAM_TYPE group.ml:3",
            "child USES_TYPE group.ml:3",
            "exported PARAM_TYPE group.ml:3",
            "exported USES_TYPE group.ml:3",
            "f PARAM_TYPE group.ml:2",
            "f USES_TYPE group.ml:2",
            "first PARAM_TYPE group.ml:2",
            "first USES_TYPE group.ml:2",
            "g PARAM_TYPE group.ml:7",
            "g USES_TYPE group.ml:7",
            "nested PARAM_TYPE group.ml:3",
            "nested USES_TYPE group.ml:3",
            "second PARAM_TYPE group.ml:7",
            "second USES_TYPE group.ml:7",
        ]
    );
}

#[test]
fn ocaml_module_type_owners() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "client.ml",
                r#"module M = struct
  module Id = struct type t = int end
  type t = { id : Id.t }
  let inner (x : Id.t) = x
end
module A = M
module B = struct include A end
let direct (x : M.t) = x
let alias (x : A.t) = x
let included (x : B.t) = x
let nested (x : M.Id.t) = x
let paired (x : Other.user) = x
let hidden (x : Other.t) = x
let exposed (x : Other.Hidden.t) = x
let api (x : Api.M.t) = x
let top (x : Types.t) = x
let inside (x : Types.Id.t) = x
let deep (x : Types.Id.Deep.t) = x
let sibling (x : Types.Sibling.t) = x
let private_type (x : Types.private_t) = x
"#,
            ),
            (
                "other.ml",
                "type user = string\nmodule Hidden = struct type t = int end\n",
            ),
            ("other.mli", "type user\nmodule Hidden : sig type t end\n"),
            ("api.mli", "module M : sig type t end\n"),
            (
                "types.mli",
                r#"type t
module Id : sig
  type t
  module Deep : sig type t end
end
module Sibling : sig type t end
module type S = sig type private_t end
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "M.inner PARAM_TYPE client.ml:2",
            "M.inner USES_TYPE client.ml:2",
            "alias PARAM_TYPE client.ml:3",
            "alias USES_TYPE client.ml:3",
            "api PARAM_TYPE api.mli:1",
            "api USES_TYPE api.mli:1",
            "deep PARAM_TYPE types.mli:4",
            "deep USES_TYPE types.mli:4",
            "direct PARAM_TYPE client.ml:3",
            "direct USES_TYPE client.ml:3",
            "exposed PARAM_TYPE other.ml:2",
            "exposed USES_TYPE other.ml:2",
            "included PARAM_TYPE client.ml:3",
            "included USES_TYPE client.ml:3",
            "inside PARAM_TYPE types.mli:3",
            "inside USES_TYPE types.mli:3",
            "nested PARAM_TYPE client.ml:2",
            "nested USES_TYPE client.ml:2",
            "paired PARAM_TYPE other.ml:1",
            "paired USES_TYPE other.ml:1",
            "sibling PARAM_TYPE types.mli:6",
            "sibling USES_TYPE types.mli:6",
            "top PARAM_TYPE types.mli:1",
            "top USES_TYPE types.mli:1",
        ]
    );
}

#[test]
fn ocaml_module_type_signatures_do_not_export_implementation_members() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "other.ml",
                r#"module M = struct
  type t = int
  module type S = sig type t type hidden end
end
let local (x : M.t) = x
let local_hidden (x : M.hidden) = x
type u = int
module type Outer = sig type u type secret end
"#,
            ),
            (
                "client.ml",
                r#"let remote (x : Other.M.t) = x
let remote_hidden (x : Other.M.hidden) = x
let root (x : Other.u) = x
let secret (x : Other.secret) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "local PARAM_TYPE other.ml:2",
            "local USES_TYPE other.ml:2",
            "remote PARAM_TYPE other.ml:2",
            "remote USES_TYPE other.ml:2",
            "root PARAM_TYPE other.ml:7",
            "root USES_TYPE other.ml:7",
        ]
    );
}

#[test]
fn ocaml_function_parameters_are_the_direct_case_patterns() {
    let edges = type_edges(
        "OCaml",
        &[(
            "cases.ml",
            r#"type t = int
module P = struct type u = int end
let f = function (x : t) -> x
let g = ((function Some (x : P.u) -> x | None -> 0))
let both = function Left (x : t) -> x | Right (y : P.u) -> y
let h = function t -> t + 1
let callback xs = List.map (function (x : t) -> x) xs
let body x = match x with (y : t) -> y
let check = function x when (x : t) > 0 -> (x : P.u) | _ -> 0
"#,
        )],
    );
    assert_eq!(
        edges,
        [
            "body USES_TYPE t",
            "both PARAM_TYPE t",
            "both PARAM_TYPE u",
            "both USES_TYPE t",
            "both USES_TYPE u",
            "callback USES_TYPE t",
            "check USES_TYPE t",
            "check USES_TYPE u",
            "f PARAM_TYPE t",
            "f USES_TYPE t",
            "g PARAM_TYPE u",
            "g USES_TYPE u",
        ]
    );
}

#[test]
fn ocaml_named_signatures_restrict_the_implementation_in_declaration_scope() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "api.ml",
                r#"module type S = sig type t end
module M : S = struct type t = int end
let f (x : M.t) = x
module type Alias = S
module A : Alias = struct type t = int type hidden = int end
module B : S with type t = int = struct type t = int end
module C : module type of A = struct type t = int type hidden = bool end
module D : sig include S end = struct type t = int end
module E : S with type t := int = struct type t = int end
module N : sig module Inner : S end = struct module Inner = A end
module T = struct module type Public = S end
module Group = struct include (struct type t = bool end : T.Public) end
module Earlier = struct include M include E end
module Unknown = struct include M include (A : Missing) end
module Late : Later = struct type t = int end
module type Later = S
module Outer = struct
  module type S = sig end
  module Private : S = struct type t = int end
  module Public : Alias = struct type t = int end
end
let named (x : A.t) = x
let eq (x : B.t) = x
let derived (x : C.t) = x
let included (x : D.t) = x
let removed (x : E.t) = x
let nested (x : N.Inner.t) = x
let leak (x : C.hidden) = x
let value t = t + 1
let shadowed (x : Outer.Private.t) = x
let captured (x : Outer.Public.t) = x
let grouped (x : Group.t) = x
let earlier (x : Earlier.t) = x
let ambiguous (x : Unknown.t) = x
let late (x : Late.t) = x
"#,
            ),
            (
                "client.ml",
                r#"let client (x : Api.A.t) = x
let private_type (x : Api.A.hidden) = x
let remote (x : Api.N.Inner.t) = x
let sealed (x : Api.Outer.Private.t) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    let expected: Vec<_> = [
        ("captured", 20),
        ("client", 5),
        ("derived", 7),
        ("earlier", 2),
        ("eq", 6),
        ("f", 2),
        ("grouped", 12),
        ("included", 8),
        ("named", 5),
        ("nested", 5),
        ("remote", 5),
    ]
    .into_iter()
    .flat_map(|(name, line)| {
        ["PARAM_TYPE", "USES_TYPE"].map(move |kind| format!("{name} {kind} api.ml:{line}"))
    })
    .collect();
    assert_eq!(edges, expected);
}

#[test]
fn ocaml_functor_parameter_scopes_cover_results_and_body_only() {
    let edges = type_edges_with(
        "OCaml",
        &[(
            "scope.ml",
            r#"module X = struct module type S = sig end end
module Arg = struct module type S = sig type t end end
module Make (X : sig module type S = sig type t end end) : X.S = struct type t = int end
module Out = Make(Arg)
let via (x : Out.t) = x
let direct (x : Make(Arg).t) = x
module Plain (X : sig end) : Arg.S = struct type t = int end
module Control = Plain(Arg)
let control (x : Control.t) = x
module Restored : X.S = struct type t = bool end
let restored (x : Restored.t) = x
module type P = sig module type S = sig type t end end
module Body = functor (X : P) -> struct module Inner : X.S = struct type t = int end end
module B = Body(Arg)
let nested (x : B.Inner.t) = x
module Dep (X : P) (Y : X.S) : module type of Y = struct type t = int end
module D = Dep(Arg)(Out)
let dependent (x : D.t) = x
module Hide (Arg : Missing) : Arg.S = struct type t = bool end
module H = Hide(Arg)
let unknown (x : H.t) = x
module Empty (Arg : sig module type S = sig end end) : Arg.S = struct type t = bool end
module E = Empty(X)
let private_type (x : E.t) = x
"#,
        )],
        |to| to.start_line.to_string(),
    );
    assert_eq!(
        edges,
        [
            "control PARAM_TYPE 7",
            "control USES_TYPE 7",
            "dependent PARAM_TYPE 16",
            "dependent USES_TYPE 16",
            "direct PARAM_TYPE 3",
            "direct USES_TYPE 3",
            "nested PARAM_TYPE 13",
            "nested USES_TYPE 13",
            "via PARAM_TYPE 3",
            "via USES_TYPE 3",
        ]
    );
}

#[test]
fn ocaml_explicit_functor_results_filter_the_applied_implementation() {
    let edges = type_edges_with(
        "OCaml",
        &[(
            "result.ml",
            r#"module Make : functor (X : sig end) -> sig type t end =
  functor (X : sig end) -> struct type t = int type hidden = int end
module M = Make(struct end)
let f (x : M.t) = x
let hidden (x : M.hidden) = x
module type S = sig type t end
module Named : functor (X : sig end) -> S with type t = int =
  functor (X : sig end) -> struct type t = int end
module N = Named(M)
let named (x : N.t) = x
module X = struct module type S = sig end end
module type P = sig module type S = sig type t end end
module Explicit : functor (X : P) -> X.S =
  functor (X : P) -> struct type t = int end
module Arg = struct module type S = S end
module A = Explicit(Arg)
let scoped (x : A.t) = x
let unapplied (x : Explicit.t) = x
"#,
        )],
        |to| to.start_line.to_string(),
    );
    assert_eq!(
        edges,
        [
            "f PARAM_TYPE 2",
            "f USES_TYPE 2",
            "named PARAM_TYPE 8",
            "named USES_TYPE 8",
            "scoped PARAM_TYPE 14",
            "scoped USES_TYPE 14",
        ]
    );
}

#[test]
fn ocaml_applied_includes_follow_order_and_export_limits() {
    let edges = type_edges_with(
        "OCaml",
        &[(
            "applied.ml",
            r#"module Make (X : sig end) = struct type t = int module Sub = struct type u = int end end
module M = struct include Make(struct end) end
let f (x : M.t) = x
let nested (x : M.Sub.u) = x
module Older = struct type t = bool end
module Later = struct include Older include Make(Older) end
let later (x : Later.t) = x
module Narrow = struct include Older include (Make(Older) : sig module Sub : sig type u end end) end
let fallback (x : Narrow.t) = x
let visible (x : Narrow.Sub.u) = x
module Block = struct include Older include Missing(Older) end
let unknown (x : Block.t) = x
module Result = Make(Older)
module Wrapped = struct include Result end
let wrapped (x : Wrapped.t) = x
module Sealed = struct include (Make(Older) : sig end) end
let hidden (x : Sealed.t) = x
"#,
        )],
        |to| to.start_line.to_string(),
    );
    assert_eq!(
        edges,
        [
            "f PARAM_TYPE 1",
            "f USES_TYPE 1",
            "fallback PARAM_TYPE 5",
            "fallback USES_TYPE 5",
            "later PARAM_TYPE 1",
            "later USES_TYPE 1",
            "nested PARAM_TYPE 1",
            "nested USES_TYPE 1",
            "visible PARAM_TYPE 1",
            "visible USES_TYPE 1",
            "wrapped PARAM_TYPE 1",
            "wrapped USES_TYPE 1",
        ]
    );
}

#[test]
fn ocaml_constrained_functor_result_owns_its_exported_type() {
    let edges = type_edges_with(
        "OCaml",
        &[(
            "f.ml",
            r#"module type S = sig type t end
module X = struct type t = bool end
module Make (X : sig end) : S with type t = int = struct type t = int type hidden = bool end
module M = Make(X)
let direct (x : Make(X).t) = x
let via (x : M.t) = x
let hidden (x : M.hidden) = x
let secret (x : Make(X).hidden) = x
let unapplied (x : Make.t) = x
"#,
        )],
        |to| to.start_line.to_string(),
    );
    assert_eq!(
        edges,
        [
            "direct PARAM_TYPE 3",
            "direct USES_TYPE 3",
            "via PARAM_TYPE 3",
            "via USES_TYPE 3"
        ]
    );
}

#[test]
fn ocaml_signatures_filter_each_component_of_the_implementation_path() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "api.ml",
                r#"module M = (struct type t = int type hidden = int end : sig type t end)
let f (x : M.t) = x
let hidden (x : M.hidden) = x
module Alias = M
module Outer : sig module Inner : sig type u end end = struct
  module Inner = struct type u = bool type v = int end
  module Private = Inner
end
module Group = struct include ((struct type t = int end : sig type t end)) end
let local (x : Group.t) = x
let nested (x : Outer.Inner.u) = x
let private_type (x : Outer.Inner.v) = x
let private_module (x : Outer.Private.u) = x
module Copy = struct include (Outer : sig module Inner : sig type u end end) end
module Empty = (M : sig end)
module Unknown = (M : S)
let empty (x : Empty.t) = x
let unknown (x : Unknown.t) = x
let copy (x : Copy.Inner.u) = x
let copied_private (x : Copy.Inner.v) = x
"#,
            ),
            (
                "client.ml",
                r#"let external_type (x : Api.M.t) = x
let through_alias (x : Api.Alias.t) = x
let exported (x : Api.Group.t) = x
let nested_client (x : Api.Outer.Inner.u) = x
let sealed (x : Api.M.hidden) = x
let secret (x : Api.Outer.Inner.v) = x
let missing (x : Api.Outer.Private.u) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    let expected: Vec<_> = [
        ("copy", 6),
        ("exported", 9),
        ("external_type", 1),
        ("f", 1),
        ("local", 9),
        ("nested", 6),
        ("nested_client", 6),
        ("through_alias", 1),
    ]
    .into_iter()
    .flat_map(|(name, line)| {
        ["PARAM_TYPE", "USES_TYPE"].map(move |kind| format!("{name} {kind} api.ml:{line}"))
    })
    .collect();
    assert_eq!(edges, expected);
}

#[test]
fn ocaml_inline_includes_export_types_in_order() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "api.ml",
                r#"module M = struct include struct type t = int end end
let f (x : M.t) = x
module Outer = struct
  include ((struct
    module Inner = struct type u = string end
    module Alias = Inner
    include struct type t = bool end
  end))
end
module Keep = struct include M include struct end end
module Replace = struct include M include struct type t = string end end
module Last = struct include struct type t = int end include Replace end
module Own = struct include M include struct end type t = float end
module Hidden = struct include M include (struct type t = int end : sig end) end
module Applied = struct include M include Make (X) end
module rec A : sig type t end = struct include struct type t = int end end
and B : sig end = struct include struct end end
let keep (x : Keep.t) = x
let replace (x : Replace.t) = x
let last (x : Last.t) = x
let own (x : Own.t) = x
let hidden (x : Hidden.t) = x
let applied (x : Applied.t) = x
let nested (x : Outer.Alias.u) = x
let sibling (x : B.t) = x
let value t = t + 1
include struct module Public = M end
let public (x : Public.t) = x
"#,
            ),
            (
                "client.ml",
                r#"let external_type (x : Api.M.t) = x
let child (x : Api.Outer.Inner.u) = x
let included (x : Api.Outer.t) = x
let opaque (x : Api.Hidden.t) = x
let recursive (x : Api.A.t) = x
let missing (x : Api.B.t) = x
let exported (x : Api.Public.t) = x
let leaked (x : Api.Inner.u) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    let expected: Vec<_> = [
        ("child", 5),
        ("exported", 1),
        ("external_type", 1),
        ("f", 1),
        ("hidden", 1),
        ("included", 7),
        ("keep", 1),
        ("last", 11),
        ("nested", 5),
        ("opaque", 1),
        ("own", 13),
        ("public", 1),
        ("recursive", 16),
        ("replace", 11),
    ]
    .into_iter()
    .flat_map(|(name, line)| {
        ["PARAM_TYPE", "USES_TYPE"].map(move |kind| format!("{name} {kind} api.ml:{line}"))
    })
    .collect();
    assert_eq!(edges, expected);
}

#[test]
fn ocaml_inline_include_keeps_opens_private() {
    let edges = type_edges_with(
        "OCaml",
        &[
            ("inner.ml", "type t = int"),
            ("other.ml", "module Inner = struct type t = bool end"),
            (
                "client.ml",
                r#"include struct
  open Other
  module Export = Inner
end
let inside (x : Export.t) = x
let outside (x : Inner.t) = x
"#,
            ),
        ],
        |to| to.file_path.to_string(),
    );
    assert_eq!(
        edges,
        [
            "inside PARAM_TYPE other.ml",
            "inside USES_TYPE other.ml",
            "outside PARAM_TYPE inner.ml",
            "outside USES_TYPE inner.ml",
        ]
    );
}

#[test]
fn ocaml_type_includes_search_newest_provider_first() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "api.ml",
                r#"module A = struct type t = int module Inner = struct type u = int end end
module B = struct end
module C = struct type t = bool module Inner = struct type u = bool end end
module M = struct include A include B end
module N = struct include A include C end
module O = struct include A include Missing end
module D = struct include B end
module Diamond = struct include A include D include D end
module Own = struct include A type t = int include B include D end
module New = struct include Missing module Local = struct type t = int end include Local end
module Hide = struct include A include B module Inner = struct end end
let f (x : M.t) = x
let g (x : N.t) = x
let h (x : O.t) = x
let nested (x : M.Inner.u) = x
let newer (x : N.Inner.u) = x
let blocked (x : O.Inner.u) = x
let diamond (x : Diamond.t) = x
let own (x : Own.t) = x
let first (x : New.t) = x
let hidden (x : Hide.Inner.u) = x
"#,
            ),
            (
                "client.ml",
                r#"let outer (x : Api.M.t) = x
let inner (x : Api.M.Inner.u) = x
let unknown (x : Api.O.t) = x
let unresolved (x : Api.O.Inner.u) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "diamond PARAM_TYPE api.ml:1",
            "diamond USES_TYPE api.ml:1",
            "f PARAM_TYPE api.ml:1",
            "f USES_TYPE api.ml:1",
            "first PARAM_TYPE api.ml:10",
            "first USES_TYPE api.ml:10",
            "g PARAM_TYPE api.ml:3",
            "g USES_TYPE api.ml:3",
            "inner PARAM_TYPE api.ml:1",
            "inner USES_TYPE api.ml:1",
            "nested PARAM_TYPE api.ml:1",
            "nested USES_TYPE api.ml:1",
            "newer PARAM_TYPE api.ml:3",
            "newer USES_TYPE api.ml:3",
            "outer PARAM_TYPE api.ml:1",
            "outer USES_TYPE api.ml:1",
            "own PARAM_TYPE api.ml:9",
            "own USES_TYPE api.ml:9",
        ]
    );
}

#[test]
fn ocaml_cross_file_type_includes_use_the_exporters_scope() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "other.ml",
                "module M = struct type t = int end\ninclude M\n",
            ),
            (
                "keep.ml",
                "module M = struct type u = string end\ntype t = int\ninclude M\n",
            ),
            (
                "replace.ml",
                "module M = struct type t = string end\ntype t = int\ninclude M\n",
            ),
            ("middle.ml", "include Other\n"),
            ("middle.mli", "type t\n"),
            (
                "api.ml",
                r#"module M = struct
  type t = int
  module N = struct type u = int end
  module type S = sig type hidden end
end
module Alias = M
module Group = struct include Alias end
include Alias
"#,
            ),
            ("opaque.ml", "include Unknown\n"),
            ("left.ml", "include Right\n"),
            ("right.ml", "include Left\n"),
            (
                "client.ml",
                r#"module M = struct type t = string type hidden = int end
module Alias = M
module Unknown = M
let f (x : Other.t) = x
let kept (x : Keep.t) = x
let replaced (x : Replace.t) = x
let via_chain (x : Middle.t) = x
let direct (x : Api.M.t) = x
let nested (x : Api.N.u) = x
let group (x : Api.Group.t) = x
let local (x : M.t) = x
let hidden (x : Api.hidden) = x
let unknown (x : Opaque.t) = x
let cycle (x : Left.t) = x
"#,
            ),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "direct PARAM_TYPE api.ml:2",
            "direct USES_TYPE api.ml:2",
            "f PARAM_TYPE other.ml:1",
            "f USES_TYPE other.ml:1",
            "group PARAM_TYPE api.ml:2",
            "group USES_TYPE api.ml:2",
            "kept PARAM_TYPE keep.ml:2",
            "kept USES_TYPE keep.ml:2",
            "local PARAM_TYPE client.ml:1",
            "local USES_TYPE client.ml:1",
            "nested PARAM_TYPE api.ml:3",
            "nested USES_TYPE api.ml:3",
            "replaced PARAM_TYPE replace.ml:1",
            "replaced USES_TYPE replace.ml:1",
            "via_chain PARAM_TYPE other.ml:1",
            "via_chain USES_TYPE other.ml:1",
        ]
    );
}

#[test]
fn ocaml_parenthesized_module_types() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "client.ml",
                r#"let early (x : M.t) = x
module M = (struct type t = int end)
let f (x : M.t) = x
module Outer = ((* group *) (struct module Inner = (struct type u = int end) end))
module A = ((Outer.Inner))
let nested (x : Outer.Inner.u) = x
let alias (x : A.u) = x
let hidden (x : M.other) = x
module Sealed = ((struct type t = int end : sig end))
let private_type (x : Sealed.t) = x
let external_type (x : Other.Wrapped.t) = x
"#,
            ),
            ("m.ml", "type t = float\ntype other = int\n"),
            ("other.ml", "module Wrapped = (struct type t = int end)\n"),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "alias PARAM_TYPE client.ml:4",
            "alias USES_TYPE client.ml:4",
            "early PARAM_TYPE m.ml:1",
            "early USES_TYPE m.ml:1",
            "external_type PARAM_TYPE other.ml:1",
            "external_type USES_TYPE other.ml:1",
            "f PARAM_TYPE client.ml:2",
            "f USES_TYPE client.ml:2",
            "nested PARAM_TYPE client.ml:4",
            "nested USES_TYPE client.ml:4",
        ]
    );
}

#[test]
fn ocaml_interface_local_modules() {
    let edges = type_edges_with(
        "OCaml",
        &[
            (
                "api.mli",
                r#"val early : M.t -> M.t
module M : sig
  type t
  module N : sig type u end
  module type S = sig type secret end
end
val f : M.t -> M.t
val g : M.N.u -> M.N.u
module A = M
val h : A.t -> A.t
val hidden : M.secret -> M.other
"#,
            ),
            ("m.ml", "type t = int\ntype other = int\n"),
        ],
        |to| format!("{}:{}", to.file_path, to.start_line),
    );
    assert_eq!(
        edges,
        [
            "early PARAM_TYPE m.ml:1",
            "early RETURNS_TYPE m.ml:1",
            "early USES_TYPE m.ml:1",
            "f PARAM_TYPE api.mli:3",
            "f RETURNS_TYPE api.mli:3",
            "f USES_TYPE api.mli:3",
            "g PARAM_TYPE api.mli:4",
            "g RETURNS_TYPE api.mli:4",
            "g USES_TYPE api.mli:4",
            "h PARAM_TYPE api.mli:3",
            "h RETURNS_TYPE api.mli:3",
            "h USES_TYPE api.mli:3",
        ]
    );
}

#[test]
fn ocaml_interface_constructors() {
    let edges = type_edges(
        "OCaml",
        &[(
            "types.mli",
            "type t = int\ntype user = string\nval control : t -> user\n",
        )],
    );
    assert_eq!(edges, control("control", "t", "user"));
}

#[test]
fn typescript_type_parameters() {
    let edges = type_edges(
        "TypeScript",
        &[
            (
                "types.ts",
                "export class T {}\nexport class K {}\nexport class V {}\nexport class U {}\n",
            ),
            (
                "box.ts",
                r#"import { T, K, V, U } from "./types";
export class Box<T> {
  get(): T { return null as any }
  put(item: T): void {}
}
export interface Repo<T> { find(id: string): T }
export function first<K, V>(key: K, m: Map<K, V>): V { return m.get(key)! }
export const ident = <U,>(x: U): U => x;
export function control(t: T): V { return new V() }
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn java_type_parameters() {
    let edges = type_edges(
        "Java",
        &[
            ("p/T.java", "package p; public class T {}"),
            ("p/K.java", "package p; public class K {}"),
            ("p/V.java", "package p; public class V {}"),
            (
                "p/Box.java",
                r#"package p;
public class Box<T> {
  public Box(T seed) {}
  public T get() { return null; }
  public void put(T item) {}
  public <K, V> V lookup(K key) { return null; }
  static class Nested { V real(K key) { return null; } }
}
"#,
            ),
            (
                "p/Control.java",
                "package p;\npublic class Control {\n  public V use(T t) { return null; }\n}\n",
            ),
        ],
    );
    // A static nested class cannot see Box's T, so its K and V are the real
    // types; `lookup` binds its own K and V only for itself.
    let mut want = control("Control.use", "T", "V");
    want.extend(control("Box.Nested.real", "K", "V"));
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn csharp_type_parameters() {
    let edges = type_edges(
        "C#",
        &[
            (
                "Types.cs",
                "namespace P { public class T {} public class K {} public class V {} }",
            ),
            (
                "Box.cs",
                r#"namespace P {
  public class Box<T> {
    public T Get() { return default; }
    public void Put(T item) {}
    public V Lookup<K, V>(K key) { return default; }
  }
  public interface IRepo<T> { T Find(); }
  public class Control { public V Use(T t) { return null; } }
}
"#,
            ),
        ],
    );
    assert_eq!(edges, control("Control.Use", "T", "V"));
}

#[test]
fn go_type_parameters_and_generic_receivers() {
    let files = [
        (
            "g/types.go",
            "package g\ntype T struct{}\ntype K struct{}\ntype V struct{}\n",
        ),
        (
            "g/box.go",
            r#"package g
type Box[T any] struct{ item T }
func (b *Box[T]) Get() T { return b.item }
type Queue[K comparable, V any] struct{ m map[K]V }
func (q *Queue[K, V]) Push(k K, v V) {}
func (q Queue[_, _]) Len() int { return 0 }
func First[K comparable, V any](k K, m map[K]V) V { return m[k] }
func Control(t T) V { return V{} }
"#,
        ),
    ];
    let edges = type_edges("Go", &files);
    // The receiver type is a real use of Box and Queue.
    let mut want = control("Control", "T", "V");
    want.extend([
        "Box.Get USES_TYPE Box".into(),
        "Queue.Push USES_TYPE Queue".into(),
    ]);
    want.push("Queue.Len USES_TYPE Queue".into());
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn go_generic_receivers_name_the_receiver_type() {
    let parsed = crate::syntax::parse(
        "box.go",
        "Go",
        b"package g\ntype Box[T any] struct{}\nfunc (b *Box[T]) Get() T { var t T; return t }\ntype Queue[K comparable, V any] struct{}\nfunc (q *Queue[K, V]) Push(k K, v V) {}\nfunc (Queue[K, V]) Peek() {}\n",
    );
    let methods: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(methods, ["Box.Get", "Queue.Push", "Queue.Peek"]);
    // A comment in the receiver list is not the receiver type.
    let parsed = crate::syntax::parse(
        "box.go",
        "Go",
        b"package g\ntype Box struct{}\nfunc (b /* see [Box] */ *Box) Get() {}\nfunc (b *Box /* (x) */) Put() {}\nfunc (b *pkg.Box) Ext() {}\n",
    );
    let methods: Vec<_> = parsed
        .entities
        .iter()
        .filter(|e| e.kind == "method")
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(methods, ["Box.Get", "Box.Put", "Box.Ext"]);
}

#[test]
fn rust_type_parameters() {
    let edges = type_edges(
        "Rust",
        &[(
            "lib.rs",
            r#"pub struct T;
pub struct K;
pub struct V;
pub struct U;
pub struct Boxed<T> { item: T }
impl<T> Boxed<T> {
    pub fn get(&self) -> T { todo!() }
    pub fn put(&mut self, item: T) {}
}
pub trait Repo<T> { fn find(&self) -> T; }
pub struct Wrap<X>(X);
impl<U> Repo<U> for Wrap<U> { fn find(&self) -> U { todo!() } }
pub fn first<K, V>(k: K, m: std::collections::HashMap<K, V>) -> V { todo!() }
pub fn outer<K>(k: K) { fn inner(k: K) -> V { todo!() } }
pub fn control(t: T) -> V { V }
"#,
        )],
    );
    // A nested fn item cannot use the outer item's K, so it names the real K.
    let mut want = control("control", "T", "V");
    want.extend(control("inner", "K", "V"));
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn kotlin_type_parameters() {
    let edges = type_edges(
        "Kotlin",
        &[
            ("p/Types.kt", "package p\nclass T\nclass K\nclass V\n"),
            (
                "p/Box.kt",
                r#"package p
class Box<T> {
    fun get(): T? = null
    fun put(item: T) {}
}
class Holder<out T>(val x: T) { fun get(): T = x }
interface Repo<T> { fun find(): T }
fun <K, V> first(key: K, m: Map<K, V>): V? = m[key]
fun control(t: T): V = V()
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn scala_type_parameters() {
    let edges = type_edges(
        "Scala",
        &[
            ("p/Types.scala", "package p\nclass T\nclass K\nclass V\n"),
            (
                "p/Box.scala",
                r#"package p
class Box[T] {
  def get(): T = ???
  def put(item: T): Unit = ()
}
trait Repo[+T] { def find(): T }
object Fns {
  def first[K, V](key: K, m: Map[K, V]): V = m(key)
  def control(t: T): V = new V
}
"#,
            ),
        ],
    );
    assert_eq!(edges, control("Fns.control", "T", "V"));
}

#[test]
fn cpp_type_parameters() {
    let edges = type_edges(
        "C++",
        &[
            ("types.h", "class T {};\nclass K {};\nclass V {};\n"),
            (
                "box.cpp",
                r#"#include "types.h"
template <typename T>
class Box {
public:
  T get() { return item; }
  void put(T item) {}
  T peek();
  T item;
};
template <class T> T Box<T>::peek() { return item; }
template <typename K, typename V>
V first(K key) { return V(); }
template <int N> V fixed(T t) { return V(); }
V control(T t) { return V(); }
"#,
            ),
        ],
    );
    // `int N` is a value parameter, so `fixed` still names the real T. The
    // out-of-line `Box<T>::peek` really uses Box.
    let mut want = control("control", "T", "V");
    want.extend(control("fixed", "T", "V"));
    want.push("peek USES_TYPE Box".into());
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn swift_type_parameters() {
    let edges = type_edges(
        "Swift",
        &[
            ("Types.swift", "class T {}\nclass K {}\nclass V {}\n"),
            (
                "Box.swift",
                r#"class Box<T> {
    func get() -> T? { return nil }
    func put(item: T) {}
}
struct Stack<T> { func peek() -> T? { return nil } }
func first<K, V>(key: K, m: [K: V]) -> V? { return m[key] }
func control(t: T) -> V { return V() }
"#,
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn python_type_parameters() {
    let edges = type_edges(
        "Python",
        &[
            ("types_.py", "class T: pass\nclass K: pass\nclass V: pass\n"),
            (
                "box.py",
                r#"from typing import Generic, TypeVar
from types_ import V
T = TypeVar("T")
class Box(Generic[T]):
    def get(self) -> T: ...
    def put(self, item: T) -> None: ...
class Pep695[K]:
    def get(self) -> K: ...
def first[K](key: K) -> K: ...
"#,
            ),
            (
                "control.py",
                "from types_ import T, V\ndef control(t: T) -> V: ...\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn qualified_types_named_like_a_parameter_keep_their_edges() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class T {}\n"),
            (
                "box.ts",
                r#"import * as types from "./types";
export class Box<T> {
  get(x: types.T): types.T { return x }
  mixed(x: T): types.T { return new types.T() }
  bare(x: T): T { return x }
}
"#,
            ),
        ],
    );
    // `types.T` names the imported class even where the bare `T` is the parameter.
    let mut want = control("Box.get", "T", "T");
    want.extend([
        "Box.mixed RETURNS_TYPE T".to_string(),
        "Box.mixed USES_TYPE T".to_string(),
    ]);
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn spaced_and_multi_line_type_parameter_lists() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class K {}\nexport class V {}\n"),
            (
                "first.ts",
                "import { K, V } from \"./types\";\nexport function first<\n  K,\n  V,\n>(key: K): V { return null as any }\nexport function control(k: K): V { return new V() }\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "K", "V"));
    let edges = type_edges(
        "C++",
        &[
            ("types.h", "class T {};\nclass V {};\n"),
            (
                "box.cpp",
                "#include \"types.h\"\ntemplate< class T >\nT ident(T x) { return x; }\nV control(T t) { return V(); }\n",
            ),
        ],
    );
    assert_eq!(edges, control("control", "T", "V"));
}

#[test]
fn python_class_members_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[
            (
                "box.py",
                r#"from typing import TypeVar
T = TypeVar("T")
class C:
    class T: pass
    def use(self, x: T) -> T: ...
    def own[T](self, x: T) -> T: ...
class D:
    V = TypeVar("V")
    def get(self, x: V) -> V: ...
    def outer(self):
        def inner(x: V) -> V: ...
        def nested(x: T) -> T: ...
def free(x: T) -> T: ...
"#,
            ),
            ("v.py", "class V: pass\n"),
        ],
    );
    // In C's methods `T` is the nested class; elsewhere it is the TypeVar. A
    // TypeVar assigned in D's body binds V for D's methods only: a function
    // nested in a method skips the class namespace and sees the module's V.
    let mut want = control("C.use", "T", "T");
    want.extend(control("D.outer.inner", "V", "V"));
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn nested_type_declarations_shadow_type_parameters() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"export class T {}
export class Box<T> {
  make() {
    class T { use(x: T): T { return x } }
    return new T()
  }
  get(x: T): T { return x }
}
"#,
        )],
    );
    // Inside `make` the local class shadows Box's parameter; `get` still sees
    // the parameter. The local class's own edges match a nongeneric Box.
    let plain = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            "export class T {}\nexport class Box {\n  make() {\n    class T { use(x: T): T { return x } }\n    return new T()\n  }\n}\n",
        )],
    );
    assert_eq!(edges, plain);
    let edges = type_edges(
        "Java",
        &[(
            "p/Box.java",
            r#"package p;
class Box<T> {
  void make() {
    class T { T use(T x) { return x; } }
  }
  T get(T x) { return x; }
}
"#,
        )],
    );
    let mut want = control("T.use", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn typescript_type_queries_name_the_value() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"export class T {}
export class Box<T> {
  get(): typeof T { return T }
  mixed(x: T): typeof T { return T }
  bare(x: T): T { return x }
}
"#,
        )],
    );
    // `typeof T` reads the class T from the value namespace, never the parameter.
    let mut want = vec![
        "Box.get RETURNS_TYPE T".to_string(),
        "Box.get USES_TYPE T".to_string(),
        "Box.mixed RETURNS_TYPE T".to_string(),
        "Box.mixed USES_TYPE T".to_string(),
    ];
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn python_local_imports_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                r#"from typing import TypeVar
from models import T as Model
T = TypeVar("T")
def outer():
    from models import T
    def inner(x: T) -> T: ...
def free(x: T) -> T: ...
"#,
            ),
        ],
    );
    // `inner` sees the nearer import; `free` sees the module TypeVar.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn local_namespace_types_named_like_a_parameter_keep_their_edges() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "box.ts",
            r#"namespace types { export class T {} }
export class Box<T> {
  get(x: types.T): types.T { return x }
  bare(x: T): T { return x }
}
"#,
        )],
    );
    // `types.T` names the namespace's class even without an import.
    let mut want = control("Box.get", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_pep695_parameters_beat_module_imports() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                "from models import T\ndef f[T](x: T) -> T: ...\nclass Box[T]:\n    def get(self) -> T: ...\ndef control(x: T) -> T: ...\n",
            ),
        ],
    );
    // A module-level import is farther than a PEP 695 list; `control` sees the import.
    let mut want = control("control", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_function_locals_shadow_module_type_vars() {
    let edges = type_edges(
        "Python",
        &[(
            "box.py",
            r#"from typing import TypeVar
T = TypeVar("T")
def outer(x: T) -> T:
    class T: pass
    def inner(x: T) -> T: ...
    def own[T](x: T) -> T: ...
def free(x: T) -> T: ...
"#,
        )],
    );
    // In outer's body `T` is the local class; outer's own header and `free`
    // see the TypeVar, and `own` its PEP 695 parameter.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_nearer_imports_beat_enclosing_type_var_assignments() {
    let edges = type_edges(
        "Python",
        &[
            ("models.py", "class T: pass\n"),
            (
                "box.py",
                r#"from typing import TypeVar
def outer():
    T = TypeVar("T")
    def middle():
        from models import T
        def inner(x: T) -> T: ...
        def own[T](x: T) -> T: ...
    def sibling(x: T) -> T: ...
"#,
            ),
        ],
    );
    // `inner` sees middle's import; `sibling` sees outer's TypeVar and `own`
    // its PEP 695 parameter.
    let mut want = control("inner", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn root_qualified_types_named_like_a_parameter_keep_their_edges() {
    // C++ `::T` names the global class even where `T` is a template parameter.
    let edges = type_edges(
        "C++",
        &[(
            "box.cpp",
            "class T {};\ntemplate <class T> ::T concrete(::T x) { return x; }\ntemplate <class T> T bare(T x) { return x; }\n",
        )],
    );
    let mut want = control("concrete", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
    // Rust `crate::T` names the crate-root struct; a 2018 `::T` names an
    // external crate, so it stays unresolved like the bare parameter.
    let edges = type_edges(
        "Rust",
        &[(
            "lib.rs",
            "pub struct T;\npub fn rooted<T>(x: ::T) -> ::T { x }\npub fn krate<T>(x: crate::T) -> crate::T { x }\npub fn bare<T>(x: T) -> T { x }\n",
        )],
    );
    let mut want = control("krate", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
    // C# `global::T` names the global class.
    let edges = type_edges(
        "C#",
        &[(
            "Box.cs",
            "public class T {}\npublic class Box<T> {\n  public global::T Get(global::T x) { return x; }\n  public T Bare(T x) { return x; }\n}\n",
        )],
    );
    let mut want = control("Box.Get", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn go_receiver_base_type_named_like_its_parameter() {
    let edges = type_edges(
        "Go",
        &[(
            "box.go",
            "package p\n\ntype Box[T any] struct{}\n\nfunc (b Box[Box]) Get() {}\n\nfunc (b Box[Box]) Peek() Box { var z Box; return z }\n\nfunc (b *Box[T]) Put(x T) T { return x }\n",
        )],
    );
    // The receiver's base type is the named type, never the parameter written
    // inside its brackets; `Peek`'s result is that parameter.
    let want: Vec<String> = [
        "Box.Get USES_TYPE Box",
        "Box.Peek USES_TYPE Box",
        "Box.Put USES_TYPE Box",
    ]
    .map(String::from)
    .into();
    assert_eq!(edges, want);
}

#[test]
fn go_receiver_base_type_named_like_its_parameter_in_every_receiver_form() {
    let edges = type_edges(
        "Go",
        &[(
            "pair.go",
            "package p\n\ntype Pair[K comparable, V any] struct{}\n\nfunc (p *Pair[Pair, V]) Ptr() {}\n\nfunc (p (*Pair[Pair, V])) Paren() {}\n\nfunc (Pair[Pair, V]) Unnamed() {}\n\nfunc (p Pair[K, Pair]) Second() Pair { var z Pair; return z }\n\nfunc (p *Pair[K, V]) Control(k K) V { var v V; return v }\n",
        )],
    );
    // Pointer, parenthesized and unnamed receivers, and a parameter in either
    // position: the base is always the named type. `Second`'s result is the
    // parameter, so it gets no RETURNS_TYPE.
    let want: Vec<String> = [
        "Pair.Control USES_TYPE Pair",
        "Pair.Paren USES_TYPE Pair",
        "Pair.Ptr USES_TYPE Pair",
        "Pair.Second USES_TYPE Pair",
        "Pair.Unnamed USES_TYPE Pair",
    ]
    .map(String::from)
    .into();
    assert_eq!(edges, want);
}

#[test]
fn python_every_type_var_form_binds_only_later_declarations() {
    let edges = type_edges(
        "Python",
        &[(
            "m.py",
            r#"import typing
from typing import ParamSpec, TypeVarTuple

class T: pass
class P: pass
class Ts: pass

def early_t(x: T) -> T: ...

@staticmethod
def early_p(x: P) -> P: ...

class Holder:
    def early_ts(self, x: Ts) -> Ts: ...

T = typing.TypeVar("T")
P = ParamSpec("P")
Ts = TypeVarTuple("Ts")

def late_t(x: T) -> T: ...

@staticmethod
def late_p(x: P) -> P: ...

class Later:
    def late_ts(self, x: Ts) -> Ts: ...
"#,
        )],
    );
    // Qualified `typing.TypeVar`, ParamSpec and TypeVarTuple bind from their
    // own statement on, as a bare TypeVar does; a decorated function and a
    // method declared earlier keep their edges to the real class.
    let mut want = control("early_t", "T", "T");
    want.extend(control("early_p", "P", "P"));
    want.extend(control("Holder.early_ts", "Ts", "Ts"));
    want.sort();
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn python_type_vars_bind_only_later_declarations() {
    let edges = type_edges(
        "Python",
        &[(
            "m.py",
            r#"from typing import TypeVar

class T: pass

def concrete(x: T) -> T: ...

T = TypeVar("T")

def generic(x: T) -> T: ...

def outer():
    def early(x: T) -> T: ...
    T = TypeVar("T")
    def late(x: T) -> T: ...

class Box:
    def early(self) -> T: ...
    T = TypeVar("T")
    def late(self) -> T: ...
"#,
        )],
    );
    // An eagerly evaluated annotation names what T is when the declaration
    // runs. `outer.early` and `Box.early` already see the module TypeVar.
    let mut want = control("concrete", "T", "T");
    want.dedup();
    assert_eq!(edges, want);
}

#[test]
fn typescript_variable_annotations_name_the_outer_type() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "a.ts",
            "class T {}\nexport const f: (x: T) => T = <T>(x: T): T => x\nexport const id = <T,>(x: T): T => x\nexport const g = { h: <T,>(x: T): T => x }\n",
        )],
    );
    // The annotation sits before the initializer's parameter list; `id` and
    // `h` use only the parameter.
    let want: Vec<String> = ["f PARAM_TYPE T", "f RETURNS_TYPE T", "f USES_TYPE T"]
        .map(String::from)
        .into();
    assert_eq!(edges, want);
}

#[test]
fn kotlin_parameter_list_skips_annotation_arguments() {
    for (signature, want) in [
        ("fun f(Fallback: Other)", "Fallback: Other"),
        (
            "@Throws(IOException::class) fun f(@Named(\"x\") Fallback: Other)",
            "@Named(\"x\") Fallback: Other",
        ),
        (
            "@field:Inject fun f(a: (Int) -> Unit, b: B)",
            "a: (Int) -> Unit, b: B",
        ),
        ("@Broken(", ""),
    ] {
        assert_eq!(super::parameter_list(signature), want, "{signature}");
    }
    let names = |list| {
        super::kotlin_parameters(list)
            .into_iter()
            .map(|(_, name, ty)| format!("{name}:{ty}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("@Named(\"x\") Fallback: Other, vararg rest: Int, cb: (Int) -> Unit, last: Last"),
        ["Fallback:Other", "rest:Int", "cb:", "last:Last"]
    );
}

#[test]
fn typescript_only_type_positions_refer_to_types() {
    let edges = type_edges(
        "TypeScript",
        &[(
            "positions.ts",
            r#"type t = number
interface user { id: string }
class Token {}
function f(t: number) { return t + 1 }
function h(user: string) { const t = user; return t }
function control(t: user): t { return 0 }
function nested(arg: { t: string, cb: (user: string) => Token }) {}
function constrained<T extends Token>(arg: T) {}
function cast(value: unknown) { return value as t }
function make() { return new Token() }
function shadow(Token: any) { return new Token() }
function valueQuery(Token: any): typeof Token { return Token }
function outer() { function inner(x: user) { return x } }
const arrow = (t: string, user = t) => user
"#,
        )],
    );
    let mut want = control("control", "user", "t");
    want.extend(
        [
            "cast USES_TYPE t",
            "constrained USES_TYPE Token",
            "make USES_TYPE Token",
            "nested PARAM_TYPE Token",
            "nested USES_TYPE Token",
            "inner PARAM_TYPE user",
            "inner USES_TYPE user",
        ]
        .map(String::from),
    );
    want.sort();
    assert_eq!(edges, want);
}

#[test]
fn typescript_mapped_keys_are_local_to_the_index_signature() {
    let got = type_edges(
        "TypeScript",
        &[(
            "mapped.ts",
            r#"
type K = number;
type P = string;
type Keys = "id";
interface Model { id: string }
function f(x: unknown) { return x as { [K in "id"]: string } }
function read(x: { [K in Keys as K]: Model[K] }) {}
function nested(): { [K in Keys]: { [P in K]: [K, P] } } { throw 0 }
function outside(x: K, y: { [K in "id"]: K }): K { return x }
function index(x: { [K: string]: K }) {}
namespace Types { export interface Q {} }
function qualified(x: { [Q in "id"]: Types.Q }) {}
class C {}
function query(x: { [C in "id"]: typeof C }) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "index PARAM_TYPE K",
            "index USES_TYPE K",
            "nested RETURNS_TYPE Keys",
            "nested USES_TYPE Keys",
            "outside PARAM_TYPE K",
            "outside RETURNS_TYPE K",
            "outside USES_TYPE K",
            "qualified PARAM_TYPE Q",
            "qualified USES_TYPE Q",
            "query PARAM_TYPE C",
            "query USES_TYPE C",
            "read PARAM_TYPE Keys",
            "read PARAM_TYPE Model",
            "read USES_TYPE Keys",
            "read USES_TYPE Model",
        ]
    );
}

#[test]
fn typescript_body_types_need_a_visible_declaration() {
    let edges = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export class URL {}\nexport class Client {}"),
            (
                "use.ts",
                r#"import { Client } from "./types"
function make() { new URL("https://example.org"); return new Client() }
"#,
            ),
        ],
    );
    assert_eq!(edges, ["make USES_TYPE Client"]);
}

#[test]
fn typescript_anonymous_callbacks_use_the_nearest_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "callbacks.ts",
            r#"
interface User {}
interface Other {}
function f(cb = (u: User) => u) {}
function outer() {
    const inner = (arg: Other) => arg;
    return [1].map(n => n as unknown as User);
}
function plain(cb = (User: number) => User) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f USES_TYPE User",
            "inner PARAM_TYPE Other",
            "inner USES_TYPE Other",
            "outer USES_TYPE User"
        ]
    );
}

#[test]
fn typescript_local_classes_are_value_targets() {
    let got = type_edges(
        "TypeScript",
        &[(
            "local.ts",
            r#"
function outer() {
    class Local {}
    function make(): typeof Local { return Local }
    function create() { return new Local() }
    function hidden(Local: any): typeof Local { return new Local() }
}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "create USES_TYPE Local",
            "make RETURNS_TYPE Local",
            "make USES_TYPE Local"
        ]
    );
}

#[test]
fn typescript_callable_timeout_names_the_skipped_relations() {
    let mut inv = Inventory {
        full: true,
        files: vec![File {
            path: "timeout.ts".into(),
            language: "TypeScript".into(),
            content: format!(
                "class T {{}}\nfunction f(x: T) {{ {} }}",
                "x;\n".repeat(2000)
            )
            .into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty());
    inv.scope_timeout = Some((1, "1µs".into()));
    let failures = super::resolve(&inv, &mut |_| {});
    let timeouts: Vec<_> = failures
        .iter()
        .filter(|d| {
            d.effect_on_semantic_completeness
                .contains("TypeScript callable type relations")
        })
        .collect();
    assert_eq!(timeouts.len(), 1, "{failures:?}");
    assert_eq!(timeouts[0].file_path, "timeout.ts");
    assert_eq!(timeouts[0].code, "E_PARSE_TIMEOUT");
    assert!(timeouts[0].detail.contains("1µs"));
}

#[test]
fn typescript_qualified_names_require_their_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "qualified.ts",
            r#"
interface User {}
class Token {}
namespace Models { export interface Other {} }
function bad(x: Models.User) { return new holder.Token() }
function good(x: Models.Other) { return x }
"#,
        )],
    );
    assert_eq!(got, ["good PARAM_TYPE Other", "good USES_TYPE Other"]);
}

#[test]
fn typescript_relative_namespace_types_use_the_nearest_owner() {
    let got = type_edges(
        "TypeScript",
        &[(
            "nested.ts",
            r#"
namespace Models { export interface Other {} }
namespace Outer {
  export namespace Models { export interface User {} }
  export function f(x: Models.User) {}
  export namespace Inner {
    export function pass(x: Models.User): Models.User { return x }
    export function hidden(x: Models.Other) {}
  }
}
function root(x: Models.Other) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE User",
            "f USES_TYPE User",
            "pass PARAM_TYPE User",
            "pass RETURNS_TYPE User",
            "pass USES_TYPE User",
            "root PARAM_TYPE Other",
            "root USES_TYPE Other",
        ]
    );
}

#[test]
fn typescript_outer_annotations_distinguish_results() {
    let got = type_edges(
        "TypeScript",
        &[(
            "roles.ts",
            r#"
interface Input {}
interface Output {}
type Transform = (x: Input) => Output;
const f: (x: Input) => Output = x => x;
const g: Transform = x => x;
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE Input",
            "f RETURNS_TYPE Output",
            "f USES_TYPE Input",
            "f USES_TYPE Output",
            "g USES_TYPE Transform"
        ]
    );
}

#[test]
fn typescript_generic_headers_and_tsx_recovery() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "generic.ts",
                r#"
type T = number;
interface Constraint {}
function run() {
    return [
        <T extends Constraint>(
            x: T
        ) => x
    ];
}
function outside(x: T): T { return x; }
"#,
            ),
            (
                "view.tsx",
                r#"
interface Props {}
function view(p: Props) { return <div>cats & dogs</div>; }
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "outside PARAM_TYPE T",
            "outside RETURNS_TYPE T",
            "outside USES_TYPE T",
            "run USES_TYPE Constraint",
            "view PARAM_TYPE Props",
            "view USES_TYPE Props"
        ]
    );
}

#[test]
fn typescript_inline_imports_check_the_module() {
    let got = type_edges(
        "TypeScript",
        &[
            ("types.ts", "export interface Item {}"),
            ("other.ts", "export interface Other {}"),
            (
                "main.ts",
                r#"
function good(x: import("./types").Item): import('./types').Item { return x }
function bad(x: import("./other").Item) {}
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "good PARAM_TYPE Item",
            "good RETURNS_TYPE Item",
            "good USES_TYPE Item"
        ]
    );
}

#[test]
fn typescript_inline_imports_select_before_name_matching() {
    let mut inv = Inventory {
        full: true,
        files: [
            (
                "types.ts",
                r#"export interface Item {}
export interface Unique {}
export namespace Other { export interface User {} }
export namespace Models {
    export interface User {}
    interface Private {}
    export namespace Inner { export interface Profile {} }
}
namespace Hidden { export interface User {} }"#,
            ),
            ("other.ts", "export interface Item {}"),
            (
                "main.ts",
                r#"
function f(x: unknown) { return x as import("./types").Unique }
function g(x: import("./types").Item) {}
function h(x: unknown) { return x as import("./other").Item }
function nested(x: import("./types").Models.User) {}
function deep(x: import("./types").Models.Inner.Profile) {}
function missing(x: import("./types").Missing.User) {}
function privateType(x: import("./types").Models.Private) {}
function hidden(x: import("./types").Hidden.User) {}
"#,
            ),
        ]
        .into_iter()
        .map(|(path, text)| File {
            path: path.into(),
            language: "TypeScript".into(),
            content: text.as_bytes().to_vec(),
            ..Default::default()
        })
        .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut got = Vec::new();
    let symbols = || inv.files.iter().flat_map(|f| &f.symbols);
    super::resolve(&inv, &mut |r| {
        if matches!(r.kind.as_str(), "PARAM_TYPE" | "USES_TYPE") {
            let from = symbols().find(|s| s.id == r.from_id).unwrap();
            let to = symbols().find(|s| s.id == r.to_id).unwrap();
            if to.name == "User" {
                assert_eq!(to.start_line, 5, "expected Models.User, not Other.User");
            }
            got.push(format!(
                "{} {} {} {} {}",
                from.name, r.kind, to.file_path, to.name, r.resolution
            ));
        }
    });
    got.sort();
    assert_eq!(
        got,
        [
            "deep PARAM_TYPE types.ts Profile import_resolved",
            "deep USES_TYPE types.ts Profile import_resolved",
            "f USES_TYPE types.ts Unique import_resolved",
            "g PARAM_TYPE types.ts Item import_resolved",
            "g USES_TYPE types.ts Item import_resolved",
            "h USES_TYPE other.ts Item import_resolved",
            "nested PARAM_TYPE types.ts User import_resolved",
            "nested USES_TYPE types.ts User import_resolved",
        ]
    );
}

#[test]
fn typescript_module_values_shadow_only_value_references() {
    let got = type_edges(
        "TypeScript",
        &[(
            "values.ts",
            r#"
type Token = number;
const Token = Date;
function make() { return new Token(); }
function inspect(x: typeof Token) {}
function annotated(x: Token) {}
export class Real {}
function build() { return new Real(); }
export enum Status { Ready }
function state(x: typeof Status) {}
function hidden(Real: any) { return new Real(); }
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "annotated PARAM_TYPE Token",
            "annotated USES_TYPE Token",
            "build USES_TYPE Real",
            "state PARAM_TYPE Status",
            "state USES_TYPE Status",
        ]
    );
}

#[test]
fn typescript_value_references_keep_the_class_initializer() {
    let got = type_edges(
        "TypeScript",
        &[(
            "values.ts",
            r#"
const Token = class Token {};
function f(x: typeof Token) {}
function make() { return new Token(); }
function hidden(Token: any, x: typeof Token) { return new Token(); }
const Alias = (class Actual { static run() {} });
function member(x: typeof Alias.run) {}
const { name } = class Other {};
function destructured(x: typeof name) {}
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "f PARAM_TYPE Token",
            "f USES_TYPE Token",
            "make USES_TYPE Token",
            "member PARAM_TYPE Actual",
            "member USES_TYPE Actual",
        ]
    );
}

#[test]
fn typescript_import_and_inline_type_share_the_declaration_file() {
    for (spec, path) in [
        ("./ambient", "ambient.d.ts"),
        ("./x.js", "x.d.ts"),
        ("./dir", "dir/index.d.ts"),
        ("./esm.mjs", "esm.d.mts"),
        ("./modern", "modern.d.mts"),
        ("./common.cjs", "common.d.cts"),
    ] {
        let main = format!(
            r#"import {{ Api }} from "{spec}";
function use(x: import("{spec}").Api) {{}}"#
        );
        let mut inv = crate::inventory::fixture_bytes(&[
            ("main.ts", main.as_bytes()),
            (path, b"export declare class Api {}"),
        ]);
        inv.full = true;
        crate::populate(&mut inv);
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        let mut got = Vec::new();
        let mut collect = |r: Relation| {
            if matches!(r.kind.as_str(), "IMPORTS" | "USES_TYPE" | "PARAM_TYPE") {
                assert_eq!(r.resolution, "import_resolved", "{spec} {}", r.kind);
                got.push((r.kind, r.to_id));
            }
        };
        let modules = super::modules::Modules::new(&inv);
        let importer = inv.files.iter().find(|f| f.path == "main.ts").unwrap();
        super::imports::scan(importer, &main, &modules, &mut collect);
        super::resolve(&inv, &mut collect);
        got.sort();
        let api = format!("{}:TypeScript:{path}:class:Api", inv.key);
        assert_eq!(
            got,
            [
                ("IMPORTS".into(), format!("{}:file:{path}", inv.key)),
                ("PARAM_TYPE".into(), api.clone()),
                ("USES_TYPE".into(), api),
            ],
            "{spec}"
        );
    }
}

#[test]
fn typescript_inline_imports_require_a_unique_star_export() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "a.ts",
                "export class Unique {} export class Clash {} export default class Named {}",
            ),
            ("b.ts", "export class Clash {}"),
            ("barrel.ts", r#"export * from "./a"; export * from "./b";"#),
            (
                "main.ts",
                r#"
function unique(x: import("./barrel").Unique) {}
function ambiguous(x: import("./barrel").Clash) {}
function blocked(x: import("./barrel").default) {}
function direct(x: import("./a").default) {}
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "direct PARAM_TYPE Named",
            "direct USES_TYPE Named",
            "unique PARAM_TYPE Unique",
            "unique USES_TYPE Unique",
        ]
    );
}

#[test]
fn typescript_type_queries_keep_the_class_owner() {
    let got = type_edges(
        "TypeScript",
        &[
            ("remote.ts", "export class Remote { static handle() {} }"),
            (
                "query.ts",
                r#"
import { Remote } from "./remote";
import * as lib from "./remote";
class Service { static handle() {} }
type handle = string;
function query(cb: typeof Service.handle): typeof Service.handle { return cb }
function shadow(Service: any, cb: typeof Service.handle) {}
function imported(cb: typeof Remote.handle) {}
function viaNamespace(cb: typeof lib.Remote.handle) {}
function outer() {
    class Local { static handle() {} }
    function inner(cb: typeof Local.handle) {}
}
function construct() { return new Service.handle() }
"#,
            ),
        ],
    );
    assert_eq!(
        got,
        [
            "imported PARAM_TYPE Remote",
            "imported USES_TYPE Remote",
            "inner PARAM_TYPE Local",
            "inner USES_TYPE Local",
            "query PARAM_TYPE Service",
            "query RETURNS_TYPE Service",
            "query USES_TYPE Service",
            "viaNamespace PARAM_TYPE Remote",
            "viaNamespace USES_TYPE Remote",
        ]
    );
}

#[test]
fn typescript_imports_follow_only_public_bindings() {
    let got = type_edges(
        "TypeScript",
        &[
            (
                "remote.ts",
                r#"
class Remote { static handle() {} }
class Hidden { static handle() {} }
class Defaulted { static handle() {} }
export { Remote, Hidden as Public };
export default Defaulted;
"#,
            ),
            (
                "direct.ts",
                r#"
export default class Named { static handle() {} }
export namespace Open { interface Private {} }
class Internal { static handle() {} }
export { Internal as External };
"#,
            ),
            ("direct.d.ts", "export declare class Internal {}"),
            (
                "ambient.d.ts",
                r#"
export declare class Api { static handle(): void; }
export declare namespace Models {
    interface User {}
    namespace Nested { interface Profile {} }
}
"#,
            ),
            (
                "main.ts",
                r#"
import Def, { Remote, Public } from "./remote";
import * as lib from "./remote";
import * as direct from "./direct";
import NamedDefault from "./direct";
import { Api } from "./ambient";
function listed(cb: typeof Remote.handle) {}
function namespaceQuery(cb: typeof lib.Remote) {}
function aliased(cb: typeof Public.handle) {}
function localDefault(cb: typeof Def.handle) {}
function namedDefault(cb: typeof NamedDefault.handle) {}
function ambient(cb: typeof Api.handle) {}
function nested(x: import("./ambient").Models.User) {}
function deep(x: import("./ambient").Models.Nested.Profile) {}
function leaked(cb: typeof lib.Hidden) {}
function localLeak(cb: typeof lib.Defaulted) {}
function defaultLeak(cb: typeof direct.Named) {}
function hidden(x: import("./direct").Open.Private) {}
function leakedInline(x: import("./direct").Internal) {}
function keptInline(x: import("./direct").External) {}
"#,
            ),
        ],
    );
    let mut want = Vec::new();
    for (function, target) in [
        ("listed", "Remote"),
        ("namespaceQuery", "Remote"),
        ("aliased", "Hidden"),
        ("localDefault", "Defaulted"),
        ("namedDefault", "Named"),
        ("ambient", "Api"),
        ("nested", "User"),
        ("deep", "Profile"),
        ("keptInline", "Internal"),
    ] {
        want.push(format!("{function} PARAM_TYPE {target}"));
        want.push(format!("{function} USES_TYPE {target}"));
    }
    want.sort();
    assert_eq!(got, want);
}

#[test]
fn typescript_infer_binds_only_in_its_consequence() {
    let got = type_edges(
        "TypeScript",
        &[(
            "infer.ts",
            r#"
type T = number;
type V = string;
interface Bound {}
function inferred(x: unknown) { return x as (unknown extends infer T ? T : never); }
function constrained(x: unknown) { return x as (unknown extends infer T extends Bound ? T : never); }
function otherwise(x: unknown) { return x as (unknown extends infer T ? T : T); }
function outside(x: T): T { return x; }
function nestedInfer(x: unknown) { return x as (unknown extends infer T ? (T extends infer V ? V : T) : never); }
function nestedElse(x: unknown) { return x as (unknown extends infer T ? (T extends infer V ? V : V) : never); }
"#,
        )],
    );
    assert_eq!(
        got,
        [
            "constrained USES_TYPE Bound",
            "nestedElse USES_TYPE V",
            "otherwise USES_TYPE T",
            "outside PARAM_TYPE T",
            "outside RETURNS_TYPE T",
            "outside USES_TYPE T",
        ]
    );
}

#[test]
fn typescript_export_timeout_names_the_exporter() {
    // Keep the consumer small enough to parse. Only the exporting file
    // should exceed the scope budget during the lazy export lookup.
    let mut inv = Inventory {
        full: true,
        files: vec![
            File {
                path: "main.ts".into(),
                language: "TypeScript".into(),
                content: br#"function f(x: import("./slow").Ns.User) {}"#.to_vec(),
                ..Default::default()
            },
            File {
                path: "slow.ts".into(),
                language: "TypeScript".into(),
                content: format!(
                    "export namespace Ns {{ export interface User {{}} }}\n{}",
                    ";\n".repeat(30000)
                )
                .into_bytes(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    crate::populate(&mut inv);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    inv.scope_timeout = Some((1000, "1ms".into()));
    let failures = super::resolve(&inv, &mut |_| {});
    let timeouts: Vec<_> = failures
        .iter()
        .filter(|d| {
            d.effect_on_semantic_completeness
                .contains("TypeScript exported type paths")
        })
        .collect();
    assert_eq!(timeouts.len(), 1, "{failures:?}");
    assert_eq!(timeouts[0].file_path, "slow.ts");
    assert_eq!(timeouts[0].code, "E_PARSE_TIMEOUT");
    assert!(timeouts[0].detail.contains("1ms"));
}
