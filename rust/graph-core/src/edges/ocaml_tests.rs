// A module-qualified call binds to the member of a module declared in the
// same file; the qualifier decides between same-named members (trail #3642).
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
fn modules_the_engine_cannot_see_into_give_no_edge() {
    // An alias, a functor and its application. Before `Late` is declared,
    // the name is another file's module.
    let source = r#"module Square = struct
  let make s = s
end
module S = Square
module type ARG = sig val base : int end
module Make (X : ARG) = struct
  let make n = n + X.base
end
module Ten = Make (struct let base = 10 end)

let early () = Late.make 1
let via_alias () = S.make 1
let via_functor () = Make.make 1
let via_application () = Ten.make 1
let via_argument () = 1 |> Ten.base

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
        &["shapes.ml:function:early -> late.ml:function:make"],
    );
}

#[test]
fn an_open_or_include_after_the_module_gives_no_edge() {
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
        &["opened.ml:function:before -> opened.ml:method:Square.make@2"],
    );
    assert_calls(
        &[("local.ml", local)],
        &["local.ml:function:plain -> local.ml:method:Square.make@2"],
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
fn qualified_calls_into_other_files_are_unchanged() {
    assert_calls(
        &[
            (
                "geo/geo.ml",
                "module Square = struct\n  let make s = s\nend\n",
            ),
            ("cross.ml", "let cross () = Geo.Square.make 1\n"),
        ],
        &["cross.ml:function:cross -> geo/geo.ml:method:Square.make"],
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
fn a_class_level_open_gives_no_edge() {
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
    assert_calls(&[("main.ml", source)], &[]);
}
