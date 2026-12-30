use super::*;

impl Calls<'_> {
    /// Bare-name resolution groups a caller's sites by spelling. In an
    /// evaluated macro operand the tree may already have selected a different
    /// associated function or a tuple variant. Remove only those occurrences,
    /// preserving other calls of the same name and their measured positions.
    pub(super) fn rust_direct_sites(
        &self,
        block: &str,
        offset: usize,
        name: &str,
        target: &Relation,
        tokens: &mut scip::Tokens,
        modules: &BTreeMap<usize, &str>,
    ) -> bool {
        tokens.retain_offsets(name, |&pos| {
            let at = offset + pos;
            if self.source.content.get(at..at + name.len()) != Some(name.as_bytes()) {
                return true;
            }
            if self.rust_nonlocal_at(at) {
                return false;
            }
            let Some(prefix) = block[..pos].trim_end().strip_suffix("::") else {
                return true;
            };
            // A module-qualified call does not also use a same-named
            // function imported for unqualified calls elsewhere.
            if let Some(selected) = modules.get(&pos) {
                return *selected == target.to_id;
            }
            // A primitive's associated function cannot be the bare free
            // function imported under the same name. A module alias, local
            // item, or longer path can still use the primitive's spelling.
            if self.bindings.contains_key(name) {
                if let Some((head, start)) = primitive(prefix) {
                    if !self.bindings.contains_key(head)
                        && !self.rust_scope_declares(&self.source.path, head, offset + start)
                        && self
                            .global
                            .get(name)
                            .into_iter()
                            .flatten()
                            .any(|s| s.id == target.to_id && s.kind == "function")
                    {
                        return false;
                    }
                }
            }
            if self.rust_variant_at(at) {
                return false;
            }
            self.rust_selected_factory_at(at)
                .is_none_or(|to| to.name != name || to.id == target.to_id)
        })
    }
}

fn primitive(prefix: &str) -> Option<(&str, usize)> {
    let prefix = prefix.trim_end();
    let head = prefix
        .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
        .next()?;
    let start = prefix.len() - head.len();
    let before = prefix[..start].trim_end();
    if before.ends_with("::") || before.ends_with("r#") {
        return None;
    }
    matches!(
        head,
        "f32"
            | "f64"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "bool"
            | "char"
            | "str"
    )
    .then_some((head, start))
}

#[test]
fn macro_factories_and_variants_exclude_only_their_own_fallback_sites() {
    let src = r#"
        #[derive(Debug, PartialEq)]
        pub enum Count { Lines(u64) }
        impl Count { pub fn from(s: &str) -> Option<Self> { None } }
        pub struct Strategy;
        impl Strategy { pub fn from(s: &str) -> Option<Self> { None } }
        pub struct Lines(pub u64);
        fn qualified() {
            assert_eq!(Count::from("1").unwrap(), Count::Lines(1));
        }
        fn mixed() {
            assert_eq!(Count::from("1").unwrap(), Count::Lines(1));
            let _ = Strategy::from("x");
            let _ = Lines(2);
        }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if matches!(r.kind.as_str(), "CALLS" | "CONSTRUCTS") {
                edges.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    let has = |caller: &str, target: &str| {
        edges
            .iter()
            .any(|(from, to)| from.ends_with(caller) && to.ends_with(target))
    };
    for caller in [":qualified", ":mixed"] {
        assert!(has(caller, ":Count.from"), "{edges:?}");
        assert_eq!(
            has(caller, ":Strategy.from"),
            caller == ":mixed",
            "{edges:?}"
        );
        assert_eq!(has(caller, ":Lines"), caller == ":mixed", "{edges:?}");
    }
}

#[test]
fn parameter_calls_and_standard_paths_do_not_use_bare_namesakes() {
    let src = r#"
        fn take() {}
        fn visit() {}
        fn parameter(mut visit: impl FnMut()) { visit(); }
        fn library(p: &mut usize) { let _ = std::mem::take(p); }
        fn both(p: &mut usize) { let _ = std::mem::take(p); take(); visit(); }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && (r.to_id.ends_with(":take") || r.to_id.ends_with(":visit"))
                && r.target_kind == "symbol"
            {
                edges.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(edges.len(), 2, "{edges:?}");
    assert!(
        edges.iter().all(|(from, _)| from.ends_with(":both")),
        "{edges:?}"
    );
}

#[test]
fn glob_import_does_not_redirect_qualified_standard_calls() {
    let files = [
        ("src/lib.rs","mod bytes; use crate::bytes::*; fn invoke(p: &mut u32) { std::mem::take(p); } fn local() { take(); }"),
        ("src/bytes.rs","pub fn take() {}"),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, src)| crate::model::File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Rust".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut callers = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && r.to_id.ends_with(":take") && r.target_kind == "symbol" {
                callers.push(r.from_id);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty());
    assert_eq!(callers.len(), 1, "{callers:?}");
    assert!(callers[0].ends_with(":local"), "{callers:?}");
}

#[test]
fn primitive_associated_calls_leave_module_aliases_and_bare_sites_intact() {
    let files = [
        ("src/lib.rs", "mod a;\nmod b;\nmod calls;\nmod alias;"),
        ("src/a.rs", "pub fn from_bits(v: u64) -> u64 { v }"),
        ("src/b.rs", "pub fn from_bits(v: u64) -> u64 { v + 1 }"),
        (
            "src/calls.rs",
            r#"
use crate::b::from_bits;
pub fn primitive(v: u64) -> f64 { f64::from_bits(v) }
pub fn bare(v: u64) -> u64 { from_bits(v) }
pub fn mixed(v: u64) -> u64 { let _ = f64::from_bits(v); from_bits(v) }
"#,
        ),
        (
            "src/alias.rs",
            r#"
use crate::a as f64;
use crate::b::from_bits;
pub fn renamed(v: u64) -> u64 { f64::from_bits(v) }
pub fn direct(v: u64) -> u64 { from_bits(v) }
"#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, source)| crate::model::File {
                path: path.into(),
                id: format!("file:{path}"),
                language: "Rust".into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" && edge.to_id.ends_with(":function:from_bits") {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(calls.len(), 4, "{calls:?}");
    for (caller, module) in [
        ("bare", "b"),
        ("mixed", "b"),
        ("renamed", "a"),
        ("direct", "b"),
    ] {
        let to = format!("src/{module}.rs:function:from_bits");
        assert!(
            calls
                .iter()
                .any(|(from, target)| from.ends_with(caller) && target.ends_with(&to)),
            "{caller} → {to}: {calls:?}"
        );
    }
}
