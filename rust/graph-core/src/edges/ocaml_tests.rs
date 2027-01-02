// A module-qualified call binds to the member of the module every name of the
// qualifier leads to, in the same file or another; an open brings a module's
// bindings into scope; aliases and functor applications are followed
// (trail #3642).
use super::*;

fn snapshot(files: &[(&str, &str)], full: bool) -> Vec<Relation> {
    populated(files, full).1
}

fn populated(files: &[(&str, &str)], full: bool) -> (Inventory, Vec<Relation>) {
    let mut inv = Inventory {
        full,
        key: "local/unit".into(),
        files: files
            .iter()
            .map(|(path, text)| File {
                id: format!("file:{path}"),
                path: (*path).into(),
                language: "OCaml".into(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate_with_options(&mut inv, 1, false);
    let mut rows = Vec::new();
    resolve(&inv, &mut |r| rows.push(r));
    (inv, rows)
}

/// Every CALLS edge as `caller -> callee`, without the key and language.
/// A callee whose ID carries a signature suffix is named by its line.
fn calls(files: &[(&str, &str)], full: bool) -> Vec<String> {
    let (inv, rows) = populated(files, full);
    let short = |id: &str| {
        let id = id.trim_start_matches("local/unit:OCaml:");
        let Some((spelling, _)) = id.split_once("#sig:") else {
            return id.to_owned();
        };
        let symbols = inv.files.iter().flat_map(|f| &f.symbols);
        let line = symbols
            .filter(|s| s.id.ends_with(id))
            .map(|s| s.start_line)
            .next()
            .unwrap_or_default();
        format!("{spelling}@{line}")
    };
    let mut out: Vec<_> = rows
        .iter()
        .filter(|r| r.kind == "CALLS")
        .map(|r| format!("{} -> {}", short(&r.from_id), short(&r.to_id)))
        .collect();
    out.sort();
    out
}

fn assert_calls(files: &[(&str, &str)], expected: &[&str]) {
    for full in [false, true] {
        assert_eq!(calls(files, full), expected, "full={full}");
    }
}

#[test]
fn recursive_siblings_bind_both_ways_only_inside_their_module() {
    let source = r#"let step n = n
module Other = struct let step n = n + 1 end
module Path = struct
  module Steps = struct
    let before n = step n
    let rec first n = if n = 0 then 0 else step (n - 1)
    and step n = last n
    and last n = first n
    let after n = step n
    let shadow step n = step n
  end
  let outside n = step n
end
"#;
    assert_calls(
        &[("path.ml", source)],
        &[
            "path.ml:method:Path.outside -> path.ml:function:step",
            "path.ml:method:Steps.after -> path.ml:method:Steps.step",
            "path.ml:method:Steps.before -> path.ml:function:step",
            "path.ml:method:Steps.first -> path.ml:method:Steps.step",
            "path.ml:method:Steps.last -> path.ml:method:Steps.first",
            "path.ml:method:Steps.step -> path.ml:method:Steps.last",
        ],
    );
}

#[test]
fn an_inline_open_keeps_recursive_siblings_local_while_include_exports_them() {
    for (item, exported) in [("open", 2), ("include", 5)] {
        let source = format!(
            r#"module Box = struct
  let step n = n + 1
  {item} struct
    let rec walk n = if n = 0 then 0 else step (n - 1)
    and step n = walk n
  end
  let inside n = step n
end
let outside n = Box.step n
"#
        );
        let files = [
            ("opened.ml", source.as_str()),
            ("uses.ml", "let cross n = Opened.Box.step n\n"),
        ];
        for full in [false, true] {
            let (inv, rows) = populated(&files, full);
            let symbol = |id: &str| {
                let mut symbols = inv.files.iter().flat_map(|f| &f.symbols);
                symbols.find(|s| s.id == id).unwrap()
            };
            let mut calls = Vec::new();
            for r in rows.iter().filter(|r| r.kind == "CALLS") {
                let to = symbol(&r.to_id);
                assert_eq!(r.resolution, "exact");
                assert_eq!(to.file_path, "opened.ml");
                calls.push((symbol(&r.from_id).name.as_str(), to.start_line));
            }
            calls.sort_unstable();
            assert_eq!(
                calls,
                [
                    ("cross", exported),
                    ("inside", 5),
                    ("outside", exported),
                    ("step", 4),
                    ("walk", 5),
                ],
                "{item}, full={full}"
            );
        }
    }
}

#[test]
fn an_inline_open_without_an_export_supplies_no_qualified_target() {
    let source = r#"module Box = struct
  open (struct let rec walk n = step n and step n = walk n end)
  let inside n = step n
end
let outside n = Box.step n
"#;
    assert_calls(
        &[
            ("opened.ml", source),
            ("uses.ml", "let cross n = Opened.Box.walk n\n"),
            // A syntax error in the caller leaves only file-name lookup.
            (
                "broken.ml",
                "let fallback n = Opened.Box.walk n\nlet bad = (\n",
            ),
        ],
        &[
            "opened.ml:method:Box.inside -> opened.ml:method:Box.step",
            "opened.ml:method:Box.step -> opened.ml:method:Box.walk",
            "opened.ml:method:Box.walk -> opened.ml:method:Box.step",
        ],
    );
}

#[test]
fn an_inline_open_ends_at_the_surrounding_structure() {
    let source = r#"module Box = struct
  include struct
    let step n = n + 1
    open struct let rec walk n = step n and step n = walk n end
    let inside n = step n
  end
  let after n = step n
end
let outside n = Box.step n
"#;
    assert_calls(
        &[("nested.ml", source)],
        &[
            "nested.ml:function:outside -> nested.ml:method:Box.step@3",
            "nested.ml:method:Box.after -> nested.ml:method:Box.step@3",
            "nested.ml:method:Box.inside -> nested.ml:method:Box.step@4",
            "nested.ml:method:Box.step@4 -> nested.ml:method:Box.walk",
            "nested.ml:method:Box.walk -> nested.ml:method:Box.step@4",
        ],
    );
}

#[test]
fn packed_recursive_bindings_do_not_shadow_the_enclosing_module() {
    for group in [
        "let rec entry n = if n = 0 then 0 else step (n - 1)\n    and step n = entry n",
        "let rec step n = entry n\n    and entry n = if n = 0 then 0 else step (n - 1)",
    ] {
        let source = format!(
            r#"module type S = sig val entry : int -> int end
module Outer = struct
  let step n = n + 1
  let box = (module struct
    {group}
  end : S)
  let use n = step n
end
"#
        );
        for full in [false, true] {
            let (inv, rows) = populated(&[("packed.ml", &source)], full);
            let symbols = &inv.files[0].symbols;
            let line = |id: &str| symbols.iter().find(|s| s.id == id).unwrap().start_line;
            let calls: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| (line(&r.from_id), line(&r.to_id), r.resolution.as_str()))
                .collect();
            assert_eq!(calls, [(8, 3, "exact")], "full={full}, {group}");
            assert!(!symbols.iter().any(|s| matches!(s.start_line, 5 | 6)));
            let step = symbols.iter().find(|s| s.start_line == 3).unwrap();
            assert_eq!(step.id, "local/unit:OCaml:packed.ml:method:Outer.step");
        }
    }
}

#[test]
fn file_include_keeps_unsplit_recursive_bindings_in_scope() {
    let source = r#"let g n = n
let before n = g n
include struct
  let rec f n = g n
  and g n = f (n - 1)
  let after n = g n
end
"#;
    assert_calls(
        &[("included.ml", source)],
        &["included.ml:function:before -> included.ml:function:g"],
    );
    let opened = source.replace("include struct", "open struct");
    assert_calls(
        &[("opened.ml", &opened)],
        &["opened.ml:function:before -> opened.ml:function:g"],
    );
}

#[test]
fn included_recursive_shadowing_ends_at_the_next_definition() {
    let source = r#"let g n = n
include struct
  let rec f n = g n and g n = f (n - 1)
  let earlier n = g n
  let g n = g n + 1
  let current n = g n
end
"#;
    assert_calls(
        &[("again.ml", source)],
        &["again.ml:function:current -> again.ml:function:g@5"],
    );
}

#[test]
fn functor_arguments_never_supply_members_of_the_result_or_enclosing_module() {
    for group in [
        "let rec entry n = step n and step n = n + 1",
        "let rec step n = n + 1 and entry n = step n",
        "include struct let rec entry n = step n and step n = n + 1 end",
        "let step n = n + 1 let entry n = step n",
    ] {
        let source = format!(
            r#"module type S = sig val entry : int -> int end
module Make (X : S) = struct let run n = X.entry n end
module Outer = struct
  let step n = n + 1
  include Make (struct {group} end)
  let use n = step n
end
module Applied = Make ((struct {group} end : S))
let use n = Applied.run n
"#
        );
        for full in [false, true] {
            let (inv, rows) = populated(&[("arg.ml", &source)], full);
            let symbols = &inv.files[0].symbols;
            assert!(
                !symbols
                    .iter()
                    .any(|s| s.start_line == 5 || s.start_line == 8 && s.kind != "module"),
                "full={full}, {group}"
            );
            let symbol = |id: &str| symbols.iter().find(|s| s.id == id).unwrap();
            let mut calls: Vec<_> = rows
                .iter()
                .filter(|r| r.kind == "CALLS")
                .map(|r| {
                    assert_eq!(r.resolution, "exact");
                    (symbol(&r.from_id).start_line, r.to_id.as_str())
                })
                .collect();
            calls.sort_unstable();
            assert_eq!(
                calls,
                [
                    (6, "local/unit:OCaml:arg.ml:method:Outer.step"),
                    (9, "local/unit:OCaml:arg.ml:method:Make.run"),
                ],
                "full={full}, {group}"
            );
        }
    }
}

#[test]
fn named_functor_and_included_module_keep_recursive_members() {
    let source = r#"module Make = functor (X : sig end) -> struct
  let rec a n = b n and b n = a n
end
module Outer = struct
  include (struct let rec a n = b n and b n = a n end)
end
"#;
    assert_calls(
        &[("named.ml", source)],
        &[
            "named.ml:method:Make.a -> named.ml:method:Make.b",
            "named.ml:method:Make.b -> named.ml:method:Make.a",
            "named.ml:method:Outer.a -> named.ml:method:Outer.b",
            "named.ml:method:Outer.b -> named.ml:method:Outer.a",
        ],
    );
}

#[test]
fn same_line_recursive_siblings_own_only_their_own_calls() {
    let source = r#"module Pair = struct
  let rec left n = right n and right n = if n = 0 then 0 else left (n - 1)
  let rec a n = (let b x = x in b n) and b n = a n
end
"#;
    for full in [false, true] {
        let (inv, rows) = populated(&[("pair.ml", source)], full);
        let symbols = &inv.files[0].symbols;
        let symbol = |id: &str| symbols.iter().find(|s| s.id == id).unwrap();
        let mut calls = Vec::new();
        for r in rows.iter().filter(|r| r.kind == "CALLS") {
            let (from, to) = (symbol(&r.from_id), symbol(&r.to_id));
            assert_eq!(r.resolution, "exact");
            assert_eq!(from.container_id, to.container_id);
            calls.push((from.name.as_str(), to.name.as_str()));
        }
        calls.sort_unstable();
        assert_eq!(calls, [("b", "a"), ("left", "right"), ("right", "left")]);
        let left = symbols.iter().find(|s| s.name == "left").unwrap();
        assert_eq!(left.signature, "let rec left n = right n");
        let right = symbols.iter().find(|s| s.name == "right").unwrap();
        assert_eq!(
            right.signature,
            "and right n = if n = 0 then 0 else left (n - 1)"
        );
    }
}

const SHAPES: &str = r#"module Square = struct
  let make s = s
  let area s = s * s
end

module Circle = struct
  let make r = r + 1
end

let run () = Square.make 1
let both () = Circle.make 2
let sq_area () = Square.area 3
"#;

#[test]
fn qualified_call_binds_to_the_module_of_the_same_file() {
    for full in [false, true] {
        let rows = snapshot(&[("shapes.ml", SHAPES)], full);
        let run = rows
            .iter()
            .find(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:run"))
            .expect("run calls Square.make");
        assert!(run.to_id.ends_with("shapes.ml:method:Square.make"));
        assert_eq!(
            (run.resolution.as_str(), run.confidence, run.reason.as_str()),
            (
                "exact",
                0.92,
                "qualified application resolved to a module of the same file"
            )
        );
        assert_eq!(run.evidence[0].detail, "Square.make");
    }
}

#[test]
fn the_qualifier_decides_between_same_named_members() {
    assert_calls(
        &[("shapes.ml", SHAPES)],
        &[
            "shapes.ml:function:both -> shapes.ml:method:Circle.make",
            "shapes.ml:function:run -> shapes.ml:method:Square.make",
            "shapes.ml:function:sq_area -> shapes.ml:method:Square.area",
        ],
    );
}

#[test]
fn nested_modules_are_followed_segment_by_segment() {
    let source = r#"module Outer = struct
  module Inner = struct
    let make x = x
  end
  let make x = x + 1
  let build () = Inner.make 3
end

let nested () = Outer.Inner.make 4
let outer () = Outer.make 5
let unbound () = Inner.make 6
let missing () = Outer.Other.make 7
"#;
    // Inner is not in scope at the top level, and Outer has no Other.
    assert_calls(
        &[("nest.ml", source)],
        &[
            "nest.ml:function:nested -> nest.ml:method:Inner.make",
            "nest.ml:function:outer -> nest.ml:method:Outer.make",
            "nest.ml:method:Outer.build -> nest.ml:method:Inner.make",
        ],
    );
}

#[test]
fn top_level_code_binds_through_a_module_of_the_same_file() {
    let source =
        "module Square = struct\n  let make s = s\nend\n\nlet () = ignore (Square.make 1)\n";
    assert_calls(
        &[("main.ml", source)],
        &["file:main.ml -> main.ml:method:Square.make"],
    );
}

#[test]
fn a_module_of_the_file_hides_a_file_of_the_same_name() {
    let local = "module Square = struct\n  let make s = s\nend\nlet run () = Square.make 1\n";
    let other = "let other () = Square.make 2\n";
    assert_calls(
        &[
            ("main.ml", local),
            ("square.ml", "let make s = s * 2\n"),
            ("other.ml", other),
        ],
        &[
            "main.ml:function:run -> main.ml:method:Square.make",
            "other.ml:function:other -> square.ml:function:make",
        ],
    );
}

#[test]
fn an_alias_and_a_functor_application_are_followed() {
    // Before `Late` is declared, the name is another file's module. A
    // functor itself has no members, and an application has only those of
    // the functor's structure.
    let source = r#"module Square = struct
  let make s = s
end
module S = Square
module type ARG = sig val base : int end
module Make (X : ARG) = struct
  let make n = n + X.base
end
module Ten = Make (struct let base = 10 end)
module F = Make
module Twenty = F (struct let base = 20 end)
module T = Ten

let early () = Late.make 1
let via_alias () = S.make 1
let via_functor () = Make.make 1
let via_application () = Ten.make 1
let via_argument () = 1 |> Ten.base
let via_aliased_functor () = Twenty.make 2
let via_aliased_application () = T.make 3

module Late = struct
  let make x = x
end
"#;
    // Files named like the other modules must not be reached instead.
    assert_calls(
        &[
            ("shapes.ml", source),
            ("s.ml", "let make s = s\n"),
            ("ten.ml", "let make s = s\nlet base = 1\n"),
            ("late.ml", "let make s = s\n"),
        ],
        &[
            "shapes.ml:function:early -> late.ml:function:make",
            "shapes.ml:function:via_alias -> shapes.ml:method:Square.make",
            "shapes.ml:function:via_aliased_application -> shapes.ml:method:Make.make",
            "shapes.ml:function:via_aliased_functor -> shapes.ml:method:Make.make",
            "shapes.ml:function:via_application -> shapes.ml:method:Make.make",
        ],
    );
}

#[test]
fn a_functor_body_that_takes_a_member_from_its_parameter_gives_no_edge() {
    let source = r#"module type S = sig val make : int -> int end
module Base = struct
  let make s = s
end
module Wrap (X : S) = struct
  include X
end
module W = Wrap (Base)
module E = Map.Make (String)
let run () = W.make 1
let find () = E.find 1
"#;
    // `Map` is not in the repository.
    assert_calls(&[("main.ml", source), ("make.ml", "let find x = x\n")], &[]);
}

#[test]
fn a_functor_or_alias_of_another_file_is_followed() {
    let geo = r#"module Square = struct
  let make s = s
end
module type ARG = sig end
module Make (X : ARG) = struct
  let make n = n
end
let make x = x
"#;
    let main = r#"module G = Geo.Square
module Ten = Geo.Make (struct end)
let a () = G.make 1
let b () = Ten.make 2
"#;
    assert_calls(
        &[("geo.ml", geo), ("main.ml", main)],
        &[
            "main.ml:function:a -> geo.ml:method:Square.make",
            "main.ml:function:b -> geo.ml:method:Make.make",
        ],
    );
}

#[test]
fn an_open_or_a_local_open_rebinds_a_module_name() {
    let opened = r#"module Square = struct
  let make s = s
end
module Geo = struct
  module Square = struct
    let make s = s + 1
  end
end
let before () = Square.make 1
open Geo
let after () = Square.make 2
"#;
    let local = r#"module Square = struct
  let make s = s
end
module Geo = struct
  module Square = struct
    let make s = s + 1
  end
end
let let_open () = let open Geo in Square.make 1
let dotted () = Geo.(Square.make 2)
let plain () = Square.make 3
"#;
    let included = r#"module Base = struct
  let make s = s
end
module First = struct
  let make s = s + 1
  include Base
end
module Second = struct
  include Base
  let make s = s + 2
end
let first () = First.make 1
let second () = Second.make 2
"#;
    assert_calls(
        &[("opened.ml", opened)],
        &[
            "opened.ml:function:after -> opened.ml:method:Square.make@6",
            "opened.ml:function:before -> opened.ml:method:Square.make@2",
        ],
    );
    assert_calls(
        &[("local.ml", local)],
        &[
            "local.ml:function:dotted -> local.ml:method:Square.make@6",
            "local.ml:function:let_open -> local.ml:method:Square.make@6",
            "local.ml:function:plain -> local.ml:method:Square.make@2",
        ],
    );
    // A later include may replace the member; an earlier one is shadowed.
    assert_calls(
        &[("included.ml", included)],
        &["included.ml:function:second -> included.ml:method:Second.make"],
    );
}

#[test]
fn a_local_module_in_the_caller_gives_no_edge() {
    let source = r#"module Square = struct
  let make s = s
end
module type SHAPE = sig val make : int -> int end
let local () =
  let module Square = struct let make s = s + 1 end in
  Square.make 1
let packed (module Square : SHAPE) = Square.make 2
let plain () = Square.make 3
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:function:plain -> main.ml:method:Square.make@2"],
    );
}

#[test]
fn the_last_binding_of_a_member_is_the_target() {
    let source = r#"module M = struct
  let make s = s
  let make s = make s + 1
end
let run () = M.make 1
"#;
    for full in [false, true] {
        let (inv, rows) = populated(&[("main.ml", source)], full);
        let line = |id: &str| {
            let symbols = &inv.files[0].symbols;
            symbols.iter().find(|s| s.id == id).map(|s| s.start_line)
        };
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:run"))
            .map(|r| line(&r.to_id))
            .collect();
        assert_eq!(targets, [Some(3)], "full={full}");
    }
}

#[test]
fn a_file_with_a_syntax_error_keeps_the_lookup_by_file_name() {
    // Without a tree no module of the file is known, so nothing changes:
    // the qualifier is matched against file names as before.
    let source = "module Square = struct\n  let make s = s\nend\nlet run () = Square.make 1\nlet broken = (\n";
    assert_calls(&[("main.ml", source)], &[]);
    assert_calls(
        &[("main.ml", source), ("square.ml", "let make s = s\n")],
        &["main.ml:function:run -> square.ml:function:make"],
    );
}

#[test]
fn qualified_calls_into_other_files_use_every_name() {
    let geo = r#"module Square = struct
  let make s = s
end
module Circle = struct
  let make r = r
end
module Outer = struct
  module Inner = struct
    let make x = x
  end
end
let make x = x
"#;
    let cross = r#"let square () = Geo.Square.make 1
let circle () = Geo.Circle.make 2
let top () = Geo.make 3
let inner () = Geo.Outer.Inner.make 4
let missing () = Geo.Tri.make 5
let skipped () = Geo.Inner.make 6
"#;
    assert_calls(
        &[("geo/geo.ml", geo), ("cross.ml", cross)],
        &[
            "cross.ml:function:circle -> geo/geo.ml:method:Circle.make",
            "cross.ml:function:inner -> geo/geo.ml:method:Inner.make",
            "cross.ml:function:square -> geo/geo.ml:method:Square.make",
            "cross.ml:function:top -> geo/geo.ml:function:make",
        ],
    );
}

#[test]
fn an_open_brings_a_modules_bindings_into_scope() {
    // A later open shadows an earlier one and a file-level binding before
    // it; a file-level binding after it shadows the open, and a local name
    // shadows both.
    let source = r#"module Square = struct
  let make s = s
  let area s = s * s
end
module Circle = struct
  let make r = r
end
let area s = s
open Square
let a () = make 1
let b () = area 2
let area s = s + 1
let c () = area 3
open Circle
let d () = make 4
let e () = area 5
let local () = let make x = x in make 6
"#;
    assert_calls(
        &[("main.ml", source)],
        &[
            "main.ml:function:a -> main.ml:method:Square.make",
            "main.ml:function:b -> main.ml:method:Square.area",
            "main.ml:function:c -> main.ml:function:area@12",
            "main.ml:function:d -> main.ml:method:Circle.make",
            "main.ml:function:e -> main.ml:function:area@12",
        ],
    );
}

#[test]
fn an_open_inside_a_module_is_in_effect_only_there() {
    let source = r#"module Square = struct
  let make s = s
end
module User = struct
  open Square
  let inside () = make 1
end
let outside () = make 2
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:User.inside -> main.ml:method:Square.make"],
    );
}

#[test]
fn an_open_of_another_file_offers_only_its_top_level_bindings() {
    let geo = r#"module Square = struct
  let make s = s
  let area s = s * s
end
let make x = x
"#;
    let main = r#"open Geo
let a () = make 1
let b () = area 2
open Geo.Square
let c () = area 3
"#;
    assert_calls(
        &[("geo.ml", geo), ("main.ml", main)],
        &[
            "main.ml:function:a -> geo.ml:function:make",
            "main.ml:function:c -> geo.ml:method:Square.area",
        ],
    );
}

#[test]
fn an_alias_opened_is_followed() {
    let source = r#"module Square = struct
  let make s = s
end
module S = Square
open S
let run () = make 1
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:function:run -> main.ml:method:Square.make"],
    );
}

#[test]
fn opens_the_engine_cannot_tell_apart_give_no_edge() {
    // `B` may get another `make` from its include. The bindings of an
    // anonymous structure opened are indexed as the file's own.
    let unknown = r#"module A = struct
  let make x = x
end
module B = struct
  let make x = x + 1
  include A
end
open A
open B
let run () = make 1
"#;
    let anonymous = r#"module A = struct
  let make x = x
end
open A
open struct
  let make x = x + 1
end
let run () = make 1
"#;
    assert_calls(&[("unknown.ml", unknown)], &[]);
    assert_calls(
        &[("anonymous.ml", anonymous)],
        &["anonymous.ml:function:run -> anonymous.ml:function:make"],
    );
}

#[test]
fn a_packed_module_parameter_of_a_class_hides_the_module() {
    let source = r#"module Square = struct
  let make s = s
end
module type SHAPE = sig val make : int -> int end
class c (module Square : SHAPE) = object
  method m = Square.make 1
end
class d = object
  method m = Square.make 2
end
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:d.m -> main.ml:method:Square.make"],
    );
}

#[test]
fn modules_that_declare_nothing_in_scope_do_not_shadow() {
    // Modules inside a functor argument, a first-class module, a functor
    // body reached through `functor`, a constrained module expression and a
    // signature are not in scope at the top level.
    let source = r#"module type S = sig
  module Circle : sig val make : int -> int end
end
module type ARG = sig end
module Make (X : ARG) = struct end
module Ten = Make (struct module Square = struct let make s = s end end)
let packed () = (module struct module Tri = struct let make s = s end end : ARG)
module F = functor (Y : ARG) -> struct module Pent = struct let make s = s end end
module G = (struct module Hex = struct let make s = s end end : sig end)
let a () = Square.make 1
let b () = Tri.make 2
let c () = Pent.make 3
let d () = Hex.make 4
let e () = Circle.make 5
"#;
    let mut files = vec![("main.ml", source)];
    for other in ["square.ml", "tri.ml", "pent.ml", "hex.ml", "circle.ml"] {
        files.push((other, "let make s = s\n"));
    }
    assert_calls(
        &files,
        &[
            "main.ml:function:a -> square.ml:function:make",
            "main.ml:function:b -> tri.ml:function:make",
            "main.ml:function:c -> pent.ml:function:make",
            "main.ml:function:d -> hex.ml:function:make",
            "main.ml:function:e -> circle.ml:function:make",
        ],
    );
}

#[test]
fn a_functor_parameter_hides_a_module_of_the_same_name() {
    let source = r#"module X = struct
  let make s = s
end
module type S = sig val make : int -> int end
module Make (X : S) = struct
  let f () = X.make 1
end
module F = functor (X : S) -> struct
  let g () = X.make 2
end
let h () = X.make 3
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:function:h -> main.ml:method:X.make"],
    );
}

#[test]
fn a_module_inside_a_functor_body_is_seen_from_its_siblings() {
    let source = r#"module type S = sig end
module Make (X : S) = struct
  module Inner = struct
    let make s = s
  end
  let f () = Inner.make 1
end
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:Make.f -> main.ml:method:Inner.make"],
    );
}

#[test]
fn an_identity_alias_or_a_single_include_keeps_the_other_file() {
    let alias = "module Square = Square\nlet run () = Square.make 1\n";
    let extended = r#"module Square = struct
  include Square
  let extra = 1
end
let run () = Square.make 1
let more () = Square.extra
"#;
    let square = ("square.ml", "let make s = s\n");
    assert_calls(
        &[("alias.ml", alias), square],
        &["alias.ml:function:run -> square.ml:function:make"],
    );
    assert_calls(
        &[("extended.ml", extended), square],
        &["extended.ml:function:run -> square.ml:function:make"],
    );
}

#[test]
fn a_single_include_of_a_module_of_the_file_is_followed() {
    let source = r#"module Base = struct
  let make s = s
end
module Wide = struct
  include Base
  let extra = 1
end
let run () = Wide.make 1
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:function:run -> main.ml:method:Base.make"],
    );
}

#[test]
fn only_a_value_binding_is_a_member() {
    let source = r#"module M = struct
  let make x = x
  class make = object end
end
let run () = M.make 1
"#;
    for full in [false, true] {
        let rows = snapshot(&[("main.ml", source)], full);
        let targets: Vec<_> = rows
            .iter()
            .filter(|r| r.kind == "CALLS" && r.from_id.ends_with(":function:run"))
            .map(|r| r.to_id.as_str())
            .collect();
        assert_eq!(targets.len(), 1, "full={full} {targets:?}");
        assert!(!targets[0].contains(":class:"), "{targets:?}");
    }
}

#[test]
fn constrained_attributed_and_recursive_modules_bind() {
    let source = r#"module type SIG = sig val make : int -> int end
module Square : SIG = struct
  let make s = s
end
(** A documented module. *)
module Circle = struct
  let make r = r + 1
end [@@warning "-32"]
module rec Tri : SIG = struct
  let make t = t + 2
end
class shape = object
  method draw = Circle.make 1
end
let a () = Square.make 1
let b () = Tri.make 3
"#;
    assert_calls(
        &[("main.ml", source)],
        &[
            "main.ml:function:a -> main.ml:method:Square.make",
            "main.ml:function:b -> main.ml:method:Tri.make",
            "main.ml:method:shape.draw -> main.ml:method:Circle.make",
        ],
    );
}

#[test]
fn a_class_level_open_rebinds_a_module_name() {
    let source = r#"module Square = struct
  let make s = s
end
module Geo = struct
  module Square = struct
    let make s = s + 1
  end
end
class c = let open Geo in object
  method m = Square.make 1
end
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:c.m -> main.ml:method:Square.make@6"],
    );
}

#[test]
fn a_binding_of_the_enclosing_module_after_an_open_shadows_it() {
    let source = r#"module Square = struct
  let make s = s
end
module User = struct
  open Square
  let make x = x + 1
  let run () = make 1
end
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:User.run -> main.ml:method:User.make"],
    );
}

#[test]
fn an_open_in_an_anonymous_structure_gives_no_edge() {
    let source = r#"module Square = struct
  let make s = s
end
module Other = struct
  module Square = struct
    let make s = s + 1
  end
end
include struct
  open Other
  let run () = Square.make 1
end
"#;
    assert_calls(&[("main.ml", source)], &[]);
}

#[test]
fn an_open_outside_the_repository_may_rebind_a_module_of_the_file() {
    // `Base` may hold an `Option`, so the module of the file is not known
    // to be meant; another file's module stays reachable.
    let source = r#"module Option = struct
  let value o = o
end
open Base
let f o = Option.value o
let g () = Geo.make 1
"#;
    assert_calls(
        &[("main.ml", source), ("geo.ml", "let make x = x\n")],
        &["main.ml:function:g -> geo.ml:function:make"],
    );
}

#[test]
fn a_parameter_or_local_module_hides_another_file_of_that_name() {
    let source = r#"module type S = sig val make : int -> int end
module Base = struct
  let make s = s
end
module Wrap (X : S) = struct
  include X
end
module W = Wrap (Base)
module Make (X : S) = struct
  let f () = X.make 1
end
let run () = W.make 2
let packed (module M : S) = M.make 3
let local () =
  let module M = Base in
  M.make 4
"#;
    assert_calls(
        &[
            ("main.ml", source),
            ("x.ml", "let make x = x\n"),
            ("m.ml", "let make x = x\n"),
        ],
        &[],
    );
}

#[test]
fn an_alias_or_application_in_another_file_gives_no_edge() {
    // The engine does not follow another file's alias or application, and
    // the members of a functor argument are not the application's.
    let geo = r#"module Square = struct
  let make s = s
end
module S = Square
module type ARG = sig val scale : int end
module Make (X : ARG) = struct
  let scale = X.scale
  let grow n = n * X.scale
end
module Ten = Make (struct let scale = 1 end)
"#;
    let main = "let a () = Geo.S.make 1\nlet b () = Geo.Ten.scale\nlet c () = Geo.Square.make 2\n";
    assert_calls(
        &[("geo.ml", geo), ("main.ml", main)],
        &["main.ml:function:c -> geo.ml:method:Square.make"],
    );
}

#[test]
fn an_included_application_from_outside_the_repository_keeps_other_files() {
    let source = r#"module T = struct
  type t = int
  include Comparable.Make (Int)
  let build () = Geo.make 1
end
"#;
    assert_calls(
        &[("main.ml", source), ("geo.ml", "let make x = x\n")],
        &["main.ml:method:T.build -> geo.ml:function:make"],
    );
}

// A bare name is looked up from the call outward: local values and local
// opens, nearest first; then the bindings and opens of the enclosing
// structures. An open of a module the repository holds binds the name when
// the module provides it and passes it on otherwise; any other open may
// provide it, so nothing is bound through it.
const LOCAL_OPENS: &str = r#"module Square = struct
  let make s = s
end
let a () = Square.(make 1)
let b () = let open Square in fun () -> make 2
let c () = let open Square in let y = 3 in make y
let d x = Square.(x + make 4)
"#;

#[test]
fn a_local_open_binds_a_bare_name_to_the_member() {
    let expected = [
        "lo.ml:function:a -> lo.ml:method:Square.make",
        "lo.ml:function:b -> lo.ml:method:Square.make",
        "lo.ml:function:c -> lo.ml:method:Square.make",
        "lo.ml:function:d -> lo.ml:method:Square.make",
    ];
    // Over a file-level binding of the name, and without one.
    let shadowing = LOCAL_OPENS.replace("end\n", "end\nlet make x = x * 10\n");
    assert_calls(&[("lo.ml", &shadowing)], &expected);
    assert_calls(&[("lo.ml", LOCAL_OPENS)], &expected);
}

#[test]
fn the_nearer_of_a_local_value_and_a_local_open_wins() {
    let source = r#"module Square = struct
  let make s = s
end
module Circle = struct
  let make r = r + 1
end
let make x = x * 10
let value () = let open Square in let make = succ in make 1
let opened () = let make = succ in let open Square in make 2
let param make = Square.(make 3)
let inner () = Square.(fun make -> make 4)
let two () = let open Square in let open Circle in make 5
let nested () = Square.(Circle.(make 6))
"#;
    assert_calls(
        &[("main.ml", source)],
        &[
            "main.ml:function:nested -> main.ml:method:Circle.make",
            "main.ml:function:opened -> main.ml:method:Square.make",
            "main.ml:function:param -> main.ml:method:Square.make",
            "main.ml:function:two -> main.ml:method:Circle.make",
        ],
    );
}

#[test]
fn a_local_open_of_a_module_that_lacks_the_name_passes_it_on() {
    let source = r#"module Square = struct
  let area s = s * s
end
let make x = x * 10
let a () = Square.(make 1)
let b () = let open Square in make 2
let c make = Square.(make 3)
"#;
    assert_calls(
        &[("main.ml", source)],
        &[
            "main.ml:function:a -> main.ml:function:make",
            "main.ml:function:b -> main.ml:function:make",
        ],
    );
}

#[test]
fn a_local_open_of_a_library_module_binds_nothing_through_it() {
    // `List` and `Printf` may provide `map` and `printf`, and a module
    // `Square` too. A name bound nearer than the open still binds: a local
    // value, or another file's module opened inside it. A name outside the
    // open binds as before.
    let source = r#"module Square = struct
  let make s = s
end
let map f xs = xs
let printf s = s
let make x = x * 10
let a f xs = List.(map f xs)
let b () = let open Printf in printf "x"
let c () = List.(Square.(make 1))
let d () = let open Printf in Geo.(make 2)
let e f xs = List.(length xs) + map f xs
let f () = let open Printf in fun make -> make 3
"#;
    assert_calls(
        &[("main.ml", source), ("geo.ml", "let make x = x\n")],
        &[
            "main.ml:function:d -> geo.ml:function:make",
            "main.ml:function:e -> main.ml:function:map",
        ],
    );
}

#[test]
fn a_local_open_in_a_functor_body() {
    let source = r#"module type S = sig val make : int -> int end
module Square = struct
  let make s = s
end
let make x = x * 10
module F (X : S) = struct
  let run () = Square.(make 1)
  let param () = X.(make 2)
end
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:method:F.run -> main.ml:method:Square.make"],
    );
}

#[test]
fn a_call_outside_a_local_open_is_unaffected() {
    let source = r#"module M = struct
  let f x = x
end
let f x = x + 1
let g y = y
let run x y = M.(f x) + g y
"#;
    assert_calls(
        &[("main.ml", source)],
        &[
            "main.ml:function:run -> main.ml:function:g",
            "main.ml:function:run -> main.ml:method:M.f",
        ],
    );
}

#[test]
fn an_inner_open_or_structure_inside_a_local_open_comes_first() {
    // `Base` may provide `Square`, so the outer `Geo` does not decide; the
    // items of a structure inside an open are nearer than the open, so no
    // `make` is bound.
    let maybe = r#"module Geo = struct
  module Square = struct let make x = x end
end
let f () = Geo.(Base.(Square.make 1))
"#;
    let nested = r#"module Geo = struct
  let make x = x
  module Square = struct let make x = x end
end
let f () =
  let open Geo in
  let module M = struct
    module Square = struct let make x = x + 1 end
    let make x = x * 2
    let g () = Square.make 1 + make 2
  end in M.g ()
"#;
    assert_calls(&[("maybe.ml", maybe)], &[]);
    for full in [false, true] {
        let edges = calls(&[("nested.ml", nested)], full);
        assert!(!edges.iter().any(|e| e.contains("make")), "{edges:?}");
    }
}

// Each binding form hides a name only in the code it covers: `let p = e1 in
// e2` in `e2`, `let rec` in both, `let module M = me in e` in `e`, a
// parameter in the body, a match or `try` case in that case, a functor
// parameter in the functor's body, a `let` of the file from the end of the
// item on. A call in `e1`, or after the construct, sees the outer binding.
#[test]
fn a_module_binder_hides_its_name_only_where_it_is_in_effect() {
    let source = r#"module type S = sig val make : int -> int end
exception E of (module S)
module Square = struct
  let make s = s
end
let a1 m = let (module Square : S) = (ignore (Square.make 1); m) in ()
let a2 m = let (module Square : S) = m in Square.make 2
let a3 m = let (module Square : S) = m in let y = 0 in Square.make y
let a4 m = let (module Square : sig val make : int -> int end) = m in Square.make 4
let a5 m = (let (module Square : S) = m in ignore 0); Square.make 5
let b1 m = let module Square = (val (ignore (Square.make 1); m) : S) in ()
let b2 m = let module Square = (val m : S) in Square.make 2
let b3 m = (let module Square = (val m : S) in ignore 0); Square.make 3
let c1 () = fun (module Square : S) -> Square.make 1
let c2 () = ignore (fun (module Square : S) -> 0); Square.make 2
let d1 m = match (ignore (Square.make 1); m) with (module Square : S) -> ()
let d2 m = match m with (module Square : S) -> Square.make 2
let d3 m = (match m with (module Square : S) -> ignore 0); Square.make 3
let e1 () = try Square.make 1 with E (module Square : S) -> 0
let e2 () = try 0 with E (module Square : S) -> Square.make 2
let e3 () = (try 0 with E (module Square : S) -> 0) + Square.make 3
module F (Square : S) = struct
  let f () = Square.make 1
end
module G = struct
  let g () = Square.make 2
end
"#;
    let square = "main.ml:method:Square.make";
    assert_calls(
        &[("main.ml", source)],
        &[
            &format!("main.ml:function:a1 -> {square}"),
            &format!("main.ml:function:a5 -> {square}"),
            &format!("main.ml:function:b1 -> {square}"),
            &format!("main.ml:function:b3 -> {square}"),
            &format!("main.ml:function:c2 -> {square}"),
            &format!("main.ml:function:d1 -> {square}"),
            &format!("main.ml:function:d3 -> {square}"),
            &format!("main.ml:function:e1 -> {square}"),
            &format!("main.ml:function:e3 -> {square}"),
            &format!("main.ml:method:G.g -> {square}"),
        ],
    );
}

#[test]
fn a_packed_module_let_of_the_file_hides_the_module_from_its_end_on() {
    let source = r#"module type S = sig val make : int -> int end
module Square = struct
  let make s = s
end
let before () = Square.make 1
let (module Square : S) = (module Square : S)
let after () = Square.make 2
"#;
    assert_calls(
        &[("main.ml", source)],
        &["main.ml:function:before -> main.ml:method:Square.make"],
    );
}

#[test]
fn a_let_module_initializer_sees_the_outer_module() {
    // `let module M = me in e` binds `M` in `e` only, so `M.make` inside
    // `me` is the file `m.ml`.
    let source = r#"module type S = sig val make : int -> int end
let pack x = (module struct let make y = x + y end : S)
let run () = let module M = (val pack (M.make 1) : S) in ()
let inner () = let module M = (val pack 0 : S) in M.make 2
"#;
    assert_calls(
        &[("main.ml", source), ("m.ml", "let make x = x\n")],
        &[
            "main.ml:function:inner -> main.ml:function:pack",
            "main.ml:function:run -> m.ml:function:make",
            "main.ml:function:run -> main.ml:function:pack",
        ],
    );
}

#[test]
fn a_value_binder_hides_its_name_only_where_it_is_in_effect() {
    let source = r#"let make x = x
let v1 () = let make = make 1 in ignore make
let v2 () = let make = fun x -> x in make 2
let v3 () = (let make = fun x -> x in ignore (make 0)); make 3
let v4 () = let rec make x = if x > 0 then make (x - 1) else 0 in ignore make
let v5 () = (let rec make x = x in ignore (make 0)); make 5
let v6 () = (fun make -> make 1) (fun x -> x)
let v7 () = ignore (fun make -> make 1); make 7
let v8 () = match make 1 with make -> ignore make
let v9 () = (match 1 with make -> ignore make); make 9
let v10 () = try make 1 with Failure make -> ignore make; 0
let v11 () = (try 0 with Failure make -> ignore make; 0) + make 11
let v12 () = (fun ~make -> make 1) ~make:(fun x -> x)
let v13 () = (fun ?(make = make 0) () -> make + 1) ()
"#;
    let make = "main.ml:function:make@1";
    assert_calls(
        &[("main.ml", source)],
        &[
            &format!("main.ml:function:v1 -> {make}"),
            &format!("main.ml:function:v10 -> {make}"),
            &format!("main.ml:function:v11 -> {make}"),
            &format!("main.ml:function:v13 -> {make}"),
            &format!("main.ml:function:v3 -> {make}"),
            &format!("main.ml:function:v5 -> {make}"),
            &format!("main.ml:function:v7 -> {make}"),
            &format!("main.ml:function:v8 -> {make}"),
            &format!("main.ml:function:v9 -> {make}"),
        ],
    );
}

// The members of a module are decided in item order, the latest first: a
// binding after an `include` of unknown contents is the module's own, one
// before it may be replaced, so it gives no edge.
#[test]
fn a_binding_after_an_include_of_unknown_contents_is_the_modules_own() {
    let after = r#"include Set.Make (String)
let make x = x
module Square = struct
  include Set.Make (String)
  let make s = s
end
"#;
    let before = r#"let make x = x
include Set.Make (String)
module Square = struct
  let make s = s
  include Set.Make (String)
end
"#;
    let main = "let a () = Geo.make 1\nlet b () = Geo.Square.make 2\n";
    assert_calls(
        &[("geo.ml", after), ("main.ml", main)],
        &[
            "main.ml:function:a -> geo.ml:function:make",
            "main.ml:function:b -> geo.ml:method:Square.make",
        ],
    );
    assert_calls(&[("geo.ml", before), ("main.ml", main)], &[]);
    // The later binding shadows the include and the earlier binding.
    let both = "let make x = x\ninclude Set.Make (String)\nlet make s = s\n";
    assert_calls(
        &[("geo.ml", both), ("main.ml", "let a () = Geo.make 1\n")],
        &["main.ml:function:a -> geo.ml:function:make@3"],
    );
    let same = r#"module Square = struct
  include Set.Make (String)
  let make s = s
end
module Circle = struct
  let make r = r
  include Set.Make (String)
end
let a () = Square.make 1
let b () = Circle.make 2
"#;
    assert_calls(
        &[("main.ml", same)],
        &["main.ml:function:a -> main.ml:method:Square.make"],
    );
}

#[test]
fn each_open_is_resolved_once_and_each_file_read_once() {
    use std::fmt::Write;
    let mut source = String::new();
    for i in 0..200 {
        writeln!(source, "module M{i} = struct let f{i} x = x end").unwrap();
    }
    let mut opens = Vec::new();
    for i in 0..200 {
        opens.push((source.len(), format!("M{i}")));
        writeln!(source, "open M{i}").unwrap();
    }
    for i in 0..200 {
        writeln!(source, "let c{i} () = f{i} {i}").unwrap();
    }
    source.push_str("let d () = Other.g 1\n");
    for full in [false, true] {
        READS.with(|r| r.set(0));
        RESOLVED.with(|r| r.borrow_mut().clear());
        let rows = calls(&[("main.ml", &source), ("other.ml", "let g x = x\n")], full);
        assert_eq!(rows.len(), 201, "full={full}");
        assert!(rows.contains(&"main.ml:function:c7 -> main.ml:method:M7.f7".to_owned()));
        assert!(rows.contains(&"main.ml:function:d -> other.ml:function:g".to_owned()));
        // Full uses both projections. Fast reads each implementation once.
        assert_eq!(
            READS.with(|r| r.get()),
            if full { 0 } else { 2 },
            "full={full}"
        );
        let resolved = RESOLVED.with(|r| r.borrow().clone());
        let unique: HashSet<_> = resolved.iter().collect();
        assert_eq!(
            unique.len(),
            resolved.len(),
            "a path resolved twice, full={full}"
        );
        for open in &opens {
            assert!(
                resolved.contains(open),
                "{open:?} not resolved, full={full}"
            );
        }
        // Only the opens are kept: no call's qualifier, such as `Other`.
        assert_eq!(resolved.len(), opens.len(), "full={full}");
    }
}

#[test]
fn a_file_with_a_non_ascii_identifier_keeps_its_module_lookup() {
    let source =
        "let café = 1\nmodule Square = struct\n  let make s = s\nend\nlet run () = Square.make 1\n";
    assert_calls(
        &[("main.ml", source), ("square.ml", "let make x = x\n")],
        &["main.ml:function:run -> main.ml:method:Square.make"],
    );
}

#[test]
fn a_recursive_module_that_includes_itself_binds_nothing() {
    let itself = "module rec A : sig end = struct include A end\nlet f x = x\nlet a () = A.f ()\nlet b () = A.B.f ()\n";
    assert_calls(&[("main.ml", itself)], &[]);
    let signed = r#"module type S = sig val make : int -> int end
module rec M : S = struct include M end
let make x = x
let c () = M.make 1
"#;
    assert_calls(&[("main.ml", signed)], &[]);
}

#[test]
fn a_class_method_is_no_member_of_another_files_module() {
    let geo = "let make x = x + 1\nclass c = object method make (x : int) = x end\n";
    assert_calls(
        &[("geo.ml", geo), ("main.ml", "let a () = Geo.make 1\n")],
        &["main.ml:function:a -> geo.ml:function:make"],
    );
}

// The modules of one `module rec ... and` group share a span and are one
// level deep: a group wider than the nesting limit still binds inside.
#[test]
fn a_wide_recursive_group_is_one_level_deep() {
    for n in [2, 70] {
        let mut source = String::from("module rec A1 : sig end = struct end\n");
        for i in 2..n {
            source += &format!("and A{i} : sig end = struct end\n");
        }
        source += &format!("and A{n} : sig end = struct\n  let f x = x\n  let g y = f y\nend\n");
        let found = calls(&[("main.ml", &source)], false);
        assert!(
            found
                .iter()
                .any(|e| e.contains(".g -> ") && e.ends_with(".f")),
            "{n}: {found:?}"
        );
    }
}

// A qualifier names every module down to the member, up to the nesting
// limit; deeper, the engine cannot tell and gives no edge.
#[test]
fn a_qualifier_through_deeply_nested_modules_of_another_file() {
    for (n, bound) in [(34, true), (NESTING - 1, true), (NESTING + 6, false)] {
        let mut geo = String::new();
        for i in 1..=n {
            geo += &format!("module N{i} = struct\n");
        }
        geo += "let make x = x\n";
        geo += &"end\n".repeat(n);
        let path: Vec<_> = (1..=n).map(|i| format!("N{i}")).collect();
        let main = format!("let a () = Geo.{}.make 1\n", path.join("."));
        for full in [false, true] {
            let found = calls(&[("geo.ml", &geo), ("main.ml", &main)], full);
            let edge = found
                .iter()
                .any(|e| e.starts_with("main.ml:function:a -> geo.ml:"));
            assert_eq!(edge, bound, "{n}, full={full}: {found:?}");
        }
    }
}
