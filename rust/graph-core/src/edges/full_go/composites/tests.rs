use super::*;
use std::cell::RefCell;

fn resolve_literals(full: bool, files: &[(&str, &str)]) -> (Vec<Relation>, Vec<[usize; 4]>) {
    resolve_go(full, files, &["CONSTRUCTS"])
}

fn go_inventory(full: bool, files: &[(&str, &str)]) -> Inventory {
    let mut inv = Inventory {
        full,
        key: "local/unit".into(),
        files: files
            .iter()
            .map(|&(path, src)| File {
                path: path.into(),
                id: format!("file:{path}"),
                language: "Go".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    inv.manifests
        .insert("go.mod".into(), b"module parcels\n".to_vec());
    crate::populate_for_provider(&mut inv, 2, false, full);
    inv
}

fn resolve_go(
    full: bool,
    files: &[(&str, &str)],
    kinds: &[&str],
) -> (Vec<Relation>, Vec<[usize; 4]>) {
    let mut inv = go_inventory(full, files);
    let sites = RefCell::new(Vec::new());
    let sink = |frame: scip::Frame<'_>| {
        if kinds.contains(&frame.kind) {
            sites.borrow_mut().extend(frame.sites);
        }
    };
    let mut edges = vec![];
    crate::resolve_with_sites(
        &mut inv,
        |r| {
            if kinds.contains(&r.kind.as_str()) {
                edges.push(r);
            }
        },
        full.then_some(&sink),
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    (edges, sites.into_inner())
}

#[test]
fn named_literals_keep_only_their_type_tokens() {
    let src = r#"package packing
type Data[T any] struct{ Value T }
type Label struct{}
func wrap() any {
    return &Data /* gap */ [Label]{Value: Label{}}
}
func empty() {
    _ = []Label{}
    _ = map[Label]Label{}
    _ = struct{ Label Label }{}
    _ = "Label{}"
    // Data[Label]{}
}
"#;
    for full in [false, true] {
        let (edges, mut sites) = resolve_literals(full, &[("wrap.go", src)]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (edge, name) in edges.iter().zip(["Data", "Label"]) {
            assert!(edge.from_id.ends_with(":function:wrap"));
            assert!(edge.to_id.ends_with(&format!(":type:{name}")));
            assert_eq!(edge.resolution, "exact");
            if full {
                assert_eq!(edge.evidence[0].start_line, 5);
                assert_eq!(edge.evidence[0].detail, name);
            }
        }
        if full {
            sites.sort();
            assert_eq!(sites, [[4, 12, 4, 16], [4, 42, 4, 47]]);
        }
    }
}

#[test]
fn literal_names_obey_lexical_scope() {
    let src = r#"package packing
func makeOne() {
    _ = Label{}
    {
        type Label [2]int
        _ = Label{1, 2}
    }
    _ = func() Label { return Label{} }
}
func generic[Label ~struct{}]() { _ = Label{} }
type Box[T any] struct{}
func (Box[Label]) empty() { _ = Label{} }
"#;
    for full in [false, true] {
        let (edges, _) = resolve_literals(
            full,
            &[
                ("pack.go", src),
                ("types.go", "package packing\ntype Label struct{}\n"),
            ],
        );
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (file, lines) in [("pack.go", &[6][..]), ("types.go", &[3, 8][..])] {
            let target = format!("{file}:type:Label");
            let edge = edges
                .iter()
                .find(|e| e.to_id.ends_with(&target))
                .expect("visible type");
            assert!(edge.from_id.ends_with(":function:makeOne"));
            if full {
                assert_eq!(
                    edge.evidence
                        .iter()
                        .map(|e| e.start_line)
                        .collect::<Vec<_>>(),
                    lines
                );
            }
        }
    }
}

#[test]
fn array_lengths_use_the_enclosing_declaration_before_value_parameters_bind() {
    let src = r#"package packing
type Flags [3]int
type Slots [len(Flags{})]byte
type View = [len(Flags{})]byte
type Reader interface { Read([len(Flags{})]int) }
func pack(Flags [len(Flags{})]byte) [len(Flags{})]byte { return Flags }
var Inspect = func(p [len(Flags{})]byte) int { return len(p) }
func generic[Flags ~[3]int](_ [len(Flags{})]byte) {}
"#;
    for full in [false, true] {
        let (edges, _) = resolve_literals(full, &[("flags.go", src)]);
        assert_eq!(edges.len(), 4, "{edges:?}");
        for (owner, count) in [
            (":type:Slots", 1),
            (":method:Reader.Read", 1),
            (":function:pack", 2),
            ("file:flags.go", 2),
        ] {
            assert!(
                edges.iter().any(|edge| edge.from_id.ends_with(owner)
                    && edge.to_id.ends_with(":type:Flags")
                    && (!full || edge.evidence.len() == count)),
                "{owner} missing from {edges:?}"
            );
        }
    }
}

#[test]
fn conversions_and_repeated_literals_share_one_bounded_edge() {
    let src = r#"package packing
type Buffer []byte
func write(raw []byte) {
    _ = Buffer(raw)
    _ = Buffer{}
    _ = []Buffer{
        Buffer{}, Buffer{}, Buffer{}, Buffer{},
        Buffer{}, Buffer{}, Buffer{}, Buffer{},
    }
}
"#;
    for full in [false, true] {
        let (edges, sites) = resolve_literals(full, &[("buffer.go", src)]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        let edge = &edges[0];
        assert!(edge.from_id.ends_with(":function:write"));
        assert!(edge.to_id.ends_with(":type:Buffer"));
        if full {
            assert_eq!(edge.evidence.len(), 8);
            assert_eq!(edge.evidence[0].kind, "call_site");
            assert_eq!(edge.evidence[1].start_line, 5);
            assert!(edge.evidence[1..]
                .iter()
                .all(|e| e.kind == "composite_literal"));
            assert_eq!(edge.evidence_dropped, 2);
            assert_eq!(edge.warning_codes, ["EVIDENCE_TRUNCATED"]);
            assert_eq!(sites.len(), 10, "{sites:?}");
        }
    }
}

#[test]
fn literal_imports_require_one_visible_type() {
    let src = r#"package packing
import (
    "parcels/version"
    g /* declared alias */ "parcels/green"
    . "parcels/one"
    . "parcels/two"
    _ "parcels/hidden"
    missing "elsewhere/green"
)
var A, B = red.Label{}, g.Label{}
func pack() {
    _ = Singleton{}
    _ = Collision{}
    _ = hidden.Label{}
    _ = missing.Label{}
    _ = g.private{}
    _ = Label{}
    _ = g.TestOnly{}
    _ = version.Label{}
}
func shadow(g int) { _ = g.Label{} }
"#;
    for full in [false, true] {
        let (edges, _) = resolve_literals(
            full,
            &[
                ("pack.go", src),
                (
                    "other_test.go",
                    "package packing_test\ntype Label struct{}\n",
                ),
                ("version/label.go", "package red\ntype Label struct{}\n"),
                (
                    "green/label.go",
                    "package green\ntype Label struct{}\ntype private struct{}\n",
                ),
                (
                    "green/label_test.go",
                    "package green\ntype TestOnly struct{}\n",
                ),
                (
                    "one/name.go",
                    "package one\ntype Singleton struct{}\ntype Collision struct{}\n",
                ),
                ("two/name.go", "package two\ntype Collision struct{}\n"),
                ("hidden/label.go", "package hidden\ntype Label struct{}\n"),
            ],
        );
        assert_eq!(edges.len(), 3, "{edges:?}");
        for (owner, target) in [
            (":function:pack", "one/name.go:type:Singleton"),
            ("file:pack.go", "green/label.go:type:Label"),
            ("file:pack.go", "version/label.go:type:Label"),
        ] {
            assert!(
                edges.iter().any(|edge| edge.from_id.ends_with(owner)
                    && edge.to_id.ends_with(target)
                    && edge.resolution == "import_resolved"),
                "{owner} -> {target} missing from {edges:?}"
            );
        }
    }
}

#[test]
fn switch_guard_and_deep_block_keep_their_literal_sites() {
    let src = format!(
        "package packing\ntype Label struct{{}}\ntype Inner struct{{}}\n\
         func check() {{\n switch Label := any(Label{{}}).(type) {{ case int: _ = Label }}\n\
         {} _ = Inner{{}} {}\n _ = Label{{}}\n}}\n",
        "{".repeat(80),
        "}".repeat(80),
    );
    for full in [false, true] {
        let (edges, mut sites) = resolve_literals(full, &[("nested.go", &src)]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        assert!(edges
            .iter()
            .all(|edge| edge.from_id.ends_with(":function:check")));
        if full {
            sites.sort();
            assert_eq!(sites.iter().map(|s| s[0]).collect::<Vec<_>>(), [4, 5, 6]);
        }
    }
}

#[test]
fn aliases_follow_declaration_scope_and_preserve_written_names() {
    let src = r#"package packing
import g "parcels/gr\x65en"
type Label struct{}
type Alias = Label
type Container = g.Wrapped
type A = B
type B = A
func pack() {
    _ = Alias{}
    _ = Container{}
    _ = g.Empty{}
    _ = A{}
}
func local() {
    type Alias = g.Label
    type Label = Alias
    _ = Label{}
    _ = Alias{}
}
"#;
    let model = r#"package green
type Label struct{}
type Holder[T any] struct { Value T }
type Bundle = Holder[Label]
type Wrapped = Bundle
type hidden struct{}
type Empty = hidden
"#;
    for full in [false, true] {
        let (edges, sites) = resolve_literals(full, &[("pack.go", src), ("green/items.go", model)]);
        assert_eq!(edges.len(), 4, "{edges:?}");
        for (owner, target, tokens) in [
            ("pack", "pack.go:type:Label", &["Alias"][..]),
            ("pack", "green/items.go:type:Holder", &["Container"][..]),
            ("pack", "green/items.go:type:hidden", &["Empty"][..]),
            (
                "local",
                "green/items.go:type:Label",
                &["Label", "Alias"][..],
            ),
        ] {
            let edge = edges.iter().find(|r| {
                r.from_id.ends_with(&format!(":function:{owner}")) && r.to_id.ends_with(target)
            });
            let Some(edge) = edge else {
                panic!("missing {owner} -> {target} in {edges:?}")
            };
            if full {
                assert_eq!(
                    edge.evidence
                        .iter()
                        .map(|e| e.detail.as_str())
                        .collect::<Vec<_>>(),
                    tokens
                );
            }
        }
        if full {
            assert_eq!(sites.len(), 5, "{sites:?}");
        }
    }
}

#[test]
fn external_tests_see_test_exports_only_in_the_tested_directory() {
    let external =
        "package green_test\nimport g \"parcels/green\"\nfunc check() { _ = g.Helper{} }\n";
    for full in [false, true] {
        let (edges, _) = resolve_literals(
            full,
            &[
                (
                    "green/items.go",
                    "package green\nfunc prod() { _ = Helper{} }\n",
                ),
                (
                    "green/export_test.go",
                    "package green\ntype Helper struct{}\n",
                ),
                ("green/user_test.go", external),
                ("other/user_test.go", external),
            ],
        );
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert!(edges[0]
            .from_id
            .ends_with("green/user_test.go:function:check"));
        assert!(edges[0].to_id.ends_with("green/export_test.go:type:Helper"));
    }
}

#[test]
fn conversions_keep_their_kind_and_the_strongest_construction_resolution() {
    let model = "package stock\ntype Notes []byte\n";
    let dot = r#"package packing
import . "parcels/stock"
func copyNotes(raw []byte) {
    _ = Notes(raw)
    _ = Notes{}
}
"#;
    let qualified = r#"package packing
import "parcels/stock"
func copyNotes(raw []byte) {
    _ = stock.Notes(raw)
    _ = stock.Notes{}
}
"#;
    for full in [false, true] {
        let (edges, sites) = resolve_literals(full, &[("pack.go", dot), ("stock/items.go", model)]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].resolution, "import_resolved");
        assert_eq!(edges[0].confidence, 0.84);
        if full {
            assert_eq!(
                edges[0]
                    .evidence
                    .iter()
                    .map(|e| e.kind.as_str())
                    .collect::<Vec<_>>(),
                ["call_site", "composite_literal"]
            );
            assert_eq!(sites.len(), 2, "{sites:?}");
        }

        let (edges, mut sites) = resolve_go(
            full,
            &[("pack.go", qualified), ("stock/items.go", model)],
            &["CALLS", "CONSTRUCTS"],
        );
        assert!(
            edges
                .iter()
                .all(|e| e.to_id.ends_with("stock/items.go:type:Notes")),
            "{edges:?}"
        );
        assert_eq!(edges.iter().filter(|e| e.kind == "CONSTRUCTS").count(), 1);
        if full {
            assert_eq!(edges.iter().filter(|e| e.kind == "CALLS").count(), 1);
            sites.sort();
            assert_eq!(sites, [[3, 14, 3, 19], [4, 14, 4, 19]]);
        }
    }
}

#[test]
fn local_type_headers_keep_their_own_literal_sites() {
    let src = r#"package packing
type Mark [4]int
type Rack struct{}
func (Rack) Stock() {
    _ = Mark{}
    type Tray [len(Mark{})]byte
    type Slot struct { field [len(Mark{})]byte }
    type Form interface { Print([len(Mark{})]int) }
    type Scale = [len(Mark{})]int
    type Stack = Tray
    _ = Stack{}
    _ = Mark{}
}
func Init() {
    type Count [len(Mark{})]int
    _ = Count{}
}
"#;
    for full in [false, true] {
        let (edges, sites) = resolve_literals(full, &[("rack.go", src)]);
        let expected = [
            (":method:Rack.Stock", "Mark", "Mark", &[5, 12][..]),
            (":type:Tray", "Mark", "Mark", &[6]),
            (":type:Slot", "Mark", "Mark", &[7]),
            (":method:Form.Print", "Mark", "Mark", &[8]),
            ("file:rack.go", "Mark", "Mark", &[9]),
            (":method:Rack.Stock", "Tray", "Stack", &[11]),
            (":type:Count", "Mark", "Mark", &[15]),
            (":function:Init", "Count", "Count", &[16]),
        ];
        assert_eq!(edges.len(), expected.len(), "{edges:?}");
        for (owner, target, spelling, lines) in expected {
            let edge = edges.iter().find(|e| {
                e.from_id.ends_with(owner) && e.to_id.ends_with(&format!(":type:{target}"))
            });
            let Some(edge) = edge else {
                panic!("missing {owner} -> {target} in {edges:?}");
            };
            if full {
                assert_eq!(
                    edge.evidence
                        .iter()
                        .map(|e| e.start_line)
                        .collect::<Vec<_>>(),
                    lines,
                    "{owner}"
                );
                assert!(edge
                    .evidence
                    .iter()
                    .all(|e| e.kind == "composite_literal" && e.detail == spelling));
            } else {
                assert!(edge.evidence.is_empty());
            }
        }
        if full {
            assert_eq!(sites.len(), 9);
        }
    }
}

#[test]
fn anonymous_interface_methods_keep_the_nearest_declared_owner() {
    let src = r#"package packing
type Mark [4]int
type Envelope struct {
    Service interface { Accept([len(Mark{})]int) }
}
func Ship(x interface { Submit([len(Mark{})]int) }) {
    var y interface { Print([len(Mark{})]int) }
    _ = y
}
"#;
    for full in [false, true] {
        let (edges, _) = resolve_literals(full, &[("ship.go", src)]);
        assert_eq!(edges.len(), 2, "{edges:?}");
        for (owner, lines) in [(":type:Envelope", &[4][..]), (":function:Ship", &[6, 7])] {
            let edge = edges.iter().find(|e| e.from_id.ends_with(owner)).unwrap();
            assert!(edge.to_id.ends_with(":type:Mark"));
            if full {
                assert_eq!(
                    edge.evidence
                        .iter()
                        .map(|e| e.start_line)
                        .collect::<Vec<_>>(),
                    lines
                );
            }
        }
    }
}

#[test]
fn fast_dispatch_bounds_retained_memory_for_repeated_literals() {
    // A short example checks edge deduplication but misses retaining one
    // allocation per occurrence in the index and its cached dispatch facts.
    let src = format!(
        "package packing\ntype Label struct{{}}\ntype Tag struct{{}}\nfunc mark() {{\n{}\n}}\n",
        "_ = Label{}\n_ = Tag{}\n".repeat(4096),
    );
    let mut inv = Inventory {
        key: "local/unit".into(),
        files: vec![File {
            path: "mark.go".into(),
            id: "file:mark.go".into(),
            language: "Go".into(),
            content: src.into_bytes(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate_for_provider(&mut inv, 1, false, false);
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let mut index = Index::new(&inv);
    index.index_dispatch(&inv, &HashMap::new(), &mut |_| {}, None);
    let facts = &index.dispatch;
    assert!(facts.plans.is_empty());
    assert_eq!(facts.literals.len(), 1);
    let sites = facts.literals.values().next().unwrap();
    assert_eq!(sites.len(), 2);
    assert!(sites.capacity() * size_of::<Site>() <= 1024);
    assert!(serde_json::to_vec(facts).unwrap().len() <= 2048);
    let mut edges = Vec::new();
    index
        .composites(&inv.files[0], None, false)
        .flush(&mut |r| edges.push(r));
    assert_eq!(edges.len(), 2);
    for name in ["Label", "Tag"] {
        assert!(edges
            .iter()
            .any(|e| e.to_id.ends_with(&format!(":type:{name}"))));
    }
}

#[test]
fn literals_receivers_and_signatures_share_parsed_imports_and_aliases() {
    let src = r#"package packing
import crate /* gap */ "parcels/sh\x61pe"
type (
    Label = crate.Box
)
type Agent interface { Ship(Label) }
type Shipper struct{}
func (Shipper) Ship(crate.Box) {}
func Pack(a Agent, b crate.Box) {
    a.Ship(Label{})
    b.Seal()
}
"#;
    let model = "package shape\ntype Box struct{}\nfunc (Box) Seal() {}\n";
    let (edges, _) = resolve_go(
        true,
        &[("pack.go", src), ("shape/box.go", model)],
        &["CONSTRUCTS", "IMPLEMENTS", "CALLS"],
    );
    for (owner, kind, target) in [
        (":function:Pack", "CONSTRUCTS", "shape/box.go:type:Box"),
        (":function:Pack", "CALLS", "shape/box.go:method:Box.Seal"),
        (":type:Shipper", "IMPLEMENTS", ":type:Agent"),
    ] {
        assert!(
            edges
                .iter()
                .any(|e| e.from_id.ends_with(owner) && e.kind == kind && e.to_id.ends_with(target)),
            "missing {owner} {kind} {target} in {edges:?}"
        );
    }
}

#[test]
fn recovered_go_imports_keep_calls_and_signature_bindings() {
    let src = r#"package packing
import (
    . "parcels/log"
    inv "parcels/stock"
    "parcels/shelf"
)
type Parcel = inv.Box
type Shipper struct{}
func (Shipper) Ship(Parcel) {}
func Deliver(b inv.Box, s labels.Stamp) { Save(); b.Seal(); s.Mark() }
func Broken( {
"#;
    let mut inv = go_inventory(
        true,
        &[
            ("pack.go", src),
            ("log/save.go", "package log\nfunc Save() {}\n"),
            (
                "stock/box.go",
                "package stock\ntype Box struct{}\nfunc (Box) Seal() {}\ntype Agent interface { Ship(Box) }\n",
            ),
            (
                "shelf/stamp.go",
                "package labels\ntype Stamp struct{}\nfunc (Stamp) Mark() {}\n",
            ),
        ],
    );
    let mut edges = Vec::new();
    crate::resolve_with_sites(&mut inv, |r| edges.push(r), None);
    assert_eq!(inv.failures.len(), 1, "{:?}", inv.failures);
    assert_eq!(inv.failures[0].file_path, "pack.go");
    assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
    for (owner, kind, target, resolution) in [
        (
            ":function:Deliver",
            "CALLS",
            "log/save.go:function:Save",
            "name_only",
        ),
        (
            ":function:Deliver",
            "CALLS",
            "stock/box.go:method:Box.Seal",
            "type_inferred",
        ),
        (
            ":function:Deliver",
            "CALLS",
            "shelf/stamp.go:method:Stamp.Mark",
            "type_inferred",
        ),
        (
            ":type:Shipper",
            "IMPLEMENTS",
            "stock/box.go:type:Agent",
            "type_inferred",
        ),
    ] {
        assert!(
            edges.iter().any(|e| e.from_id.ends_with(owner)
                && e.kind == kind
                && e.to_id.ends_with(target)
                && e.resolution == resolution),
            "missing {owner} {kind} {target} ({resolution})"
        );
    }
}

#[test]
fn unfinished_go_imports_report_parse_errors_without_binding_a_path() {
    for token in ["\"", "\"é", "`桜"] {
        let src = format!("package packing\nimport pending {token}");
        let inv = go_inventory(true, &[("pack.go", &src)]);
        let mut index = Index::new(&inv);
        index.index_dispatch(&inv, &HashMap::new(), &mut |_| {}, None);
        assert_eq!(inv.failures.len(), 1, "{token:?}: {:?}", inv.failures);
        assert_eq!(inv.failures[0].code, "E_PARSE_ERROR");
        assert!(!index.imports["pack.go"].contains_key("pending"));
    }
}

#[test]
fn repeated_import_names_do_not_select_a_literal_or_receiver_by_order() {
    let src = r#"package packing
import box "parcels/east"
import box "parcels/west"
func CloseAll(b box.Bin) { _ = box.Bin{}; b.Close() }
"#;
    let east = "package east\ntype Bin struct{}\nfunc (Bin) Close() {}\n";
    let west = "package west\ntype Bin struct{}\nfunc (Bin) Close() {}\n";
    for full in [false, true] {
        let (edges, _) = resolve_go(
            full,
            &[
                ("pack.go", src),
                ("east/bin.go", east),
                ("west/bin.go", west),
            ],
            &["CONSTRUCTS", "CALLS"],
        );
        assert!(edges.is_empty(), "{edges:?}");
    }
}

#[test]
fn go_function_values_follow_bindings_and_record_only_name_tokens() {
    let files = [
        ("lib/api.go", "package lib\nfunc Hook() {}\n"),
        ("other.go", "package app\nfunc target() {}\n"),
        ("hidden_test.go", "package app_test\nfunc hidden() {}\n"),
        (
            "use.go",
            r#"package app
import alias "parcels/lib"
func take(f func()) {}
func bind() {
    take((target))
    take(alias./* hook */Hook)
    { target := func() {}; take(target) }
    var target = target
    take(target)
}
func named() (target func()) { take(target); return }
func shadow(alias struct{ Hook func() }) { take(alias.Hook) }
func loop(fs []func()) { for _, target := range fs { take(target) } }
func hiddenUse() { take(hidden) }
func closure() { take(func() { take(target) }) }
func local() { var target func(); take(target) }
func text() { _ = "take(target)" /* take(target) */ }
"#,
        ),
    ];
    let kinds = ["X-ENTIRE:REFERENCES"];
    assert!(resolve_go(false, &files, &kinds).0.is_empty());
    let (edges, mut sites) = resolve_go(true, &files, &kinds);
    let mut uses = Vec::new();
    for edge in &edges {
        uses.push((
            edge.from_id.rsplit(':').next(),
            edge.to_id.rsplit(':').next(),
            edge.resolution.as_str(),
            edge.evidence.len(),
        ));
    }
    uses.sort();
    assert_eq!(
        uses,
        [
            (Some("bind"), Some("Hook"), "import_resolved", 1),
            (Some("bind"), Some("target"), "package", 2),
            (Some("closure"), Some("target"), "package", 1),
        ]
    );
    sites.sort();
    assert_eq!(
        sites,
        [
            [4, 10, 4, 16],
            [5, 25, 5, 29],
            [7, 17, 7, 23],
            [14, 36, 14, 42]
        ]
    );
}

#[test]
fn go_function_values_in_short_declarations_use_the_enclosing_scope() {
    let files = [
        ("lib/api.go", "package lib\nfunc Hook() {}\n"),
        (
            "use.go",
            r#"package app
import alias "parcels/lib"
func target() {}
func bind() {
    target, fn := target, alias.Hook
    local := target
    _, _ = local, fn
}
func shadow(target func(), alias struct{ Hook func() }) {
    a, b := target, alias.Hook
    _, _ = a, b
}
"#,
        ),
    ];
    let (edges, mut sites) = resolve_go(true, &files, &["X-ENTIRE:REFERENCES", "CALLS"]);
    let mut names = Vec::new();
    for edge in &edges {
        assert_eq!(edge.kind, "X-ENTIRE:REFERENCES", "{edge:?}");
        assert!(edge.from_id.ends_with(":function:bind"), "{edge:?}");
        names.push(edge.to_id.rsplit(':').next());
    }
    names.sort();
    assert_eq!(names, [Some("Hook"), Some("target")]);
    sites.sort();
    assert_eq!(sites, [[4, 18, 4, 24], [4, 32, 4, 36]]);
}

#[test]
fn go_function_values_before_local_calls_are_not_invocations() {
    let src = r#"package app
func target() int { return 1 }
func store(run func()) func() int {
    f := target
    run()
    return f
}
func direct(run func(int)) { run(target()) }
"#;
    for full in [false, true] {
        let (edges, mut sites) =
            resolve_go(full, &[("use.go", src)], &["X-ENTIRE:REFERENCES", "CALLS"]);
        let calls: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
        assert_eq!(calls.len(), 1, "{edges:?}");
        assert!(calls[0].from_id.ends_with(":function:direct"));
        assert!(calls[0].to_id.ends_with(":function:target"));
        if full {
            assert_eq!(edges.len(), 2);
            sites.sort();
            assert_eq!(sites, [[3, 9, 3, 15], [7, 33, 7, 39]]);
        }
    }
}

#[test]
fn go_route_registration_and_ordinary_argument_on_one_line() {
    let src = r#"package app
import "net/http"
func serve(w http.ResponseWriter, r *http.Request) {}
func take(f http.HandlerFunc) {}
func setup() { http.HandleFunc("/login", serve); take(serve) }
"#;
    let (edges, sites) = resolve_go(true, &[("route.go", src)], &["X-ENTIRE:REFERENCES"]);
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert!(edges[0].from_id.ends_with(":function:setup"));
    assert!(edges[0].to_id.ends_with(":function:serve"));
    assert_eq!(sites, [[4, 54, 4, 59]]);
}

#[test]
fn go_function_values_skip_only_claimed_handler_operands() {
    let src = r#"package app
import (
    "net/http"
    "github.com/go-chi/chi/v5"
    "github.com/gin-gonic/gin"
)
func handler(w http.ResponseWriter, r *http.Request) {}
func middleware(c *gin.Context) {}
func endpoint(c *gin.Context) {}
func register(name string, f http.HandlerFunc) {}
func setup() {
    c := chi.NewRouter()
    c.MethodFunc("GET", "/one", handler)
    c.Method("POST", "/two", http.HandlerFunc(handler))
    g := gin.New()
    g.GET("/three", middleware, endpoint)
    http.Handle("/four", http.HandlerFunc(handler))
    register("name", handler)
    http.HandleFunc("/five", func(w http.ResponseWriter, r *http.Request) {
        register("nested", handler)
    })
}
"#;
    let (edges, mut sites) = resolve_go(true, &[("route.go", src)], &["X-ENTIRE:REFERENCES"]);
    let mut targets: Vec<_> = edges
        .iter()
        .map(|edge| {
            assert!(edge.from_id.ends_with(":function:setup"));
            edge.to_id.rsplit(':').next()
        })
        .collect();
    targets.sort();
    assert_eq!(
        targets,
        [Some("endpoint"), Some("handler"), Some("middleware")]
    );
    sites.sort();
    assert_eq!(
        sites,
        [
            [12, 32, 12, 39],
            [13, 46, 13, 53],
            [15, 20, 15, 30],
            [15, 32, 15, 40],
            [17, 21, 17, 28],
            [19, 27, 19, 34]
        ]
    );
    let (calls, _) = resolve_go(true, &[("route.go", src)], &["CALLS"]);
    let handlers: Vec<_> = calls
        .iter()
        .filter(|edge| {
            ["handler", "middleware", "endpoint"]
                .iter()
                .any(|name| edge.to_id.ends_with(&format!(":function:{name}")))
        })
        .collect();
    assert_eq!(handlers.len(), 1, "{handlers:?}");
    assert!(handlers[0].to_id.ends_with(":function:handler"));
    assert_eq!(handlers[0].evidence.len(), 1);
    assert_eq!(handlers[0].evidence[0].start_line, 17);
}

#[test]
fn go_function_values_keep_ordinary_callbacks_after_route_failure() {
    let src = r#"package app
func serve() {}
func register(name string, f func()) {}
func setup() { r.GET("/a", serve); register("keep", serve) }
"#;
    let inv = go_inventory(true, &[("route.go", src)]);
    let mut dispatch = crate::syntax::go_dispatch::Dispatch::default();
    dispatch.scan(&inv.files[0], &[(0, src.len())], true);
    let sites: Vec<_> = dispatch.function_values.values().flatten().collect();
    assert_eq!(sites.len(), 1, "{sites:?}");
    assert_eq!(Some(sites[0].token.start), src.rfind("serve"));
}
