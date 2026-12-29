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
    ) -> bool {
        tokens.retain_offsets(name, |&pos| {
            let at = offset + pos;
            if self.source.content.get(at..at + name.len()) != Some(name.as_bytes()) {
                return true;
            }
            if self.rust_nonlocal_at(at) {
                return false;
            }
            if !block[..pos].trim_end().ends_with("::") {
                return true;
            }
            if self.rust_variant_at(at) {
                return false;
            }
            self.rust_selected_factory_at(at)
                .is_none_or(|to| to.name != name || to.id == target.to_id)
        })
    }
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
