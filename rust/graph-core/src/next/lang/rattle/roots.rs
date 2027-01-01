//! Nested Rattle libraries and programs have no Cargo manifest. Follow only
//! modules their entry points actually declare, using the same bounded walk
//! and ambiguity rules as a standalone source root.
use super::*;

pub(super) fn standalone(inv: &Inventory, declared: &mut Vec<(String, String)>) {
    // Runtime projection reserves .rs lookup paths but keeps the original
    // file ID. In a mixed source tree, a #[path] could cross into native Rust.
    let mut roots = Vec::new();
    for file in &inv.files {
        if !file.path.ends_with(".rs") {
            continue;
        }
        if !file
            .id
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("rt"))
        {
            return;
        }
        if file.path.ends_with("/src/lib.rs") || file.path.ends_with("/src/main.rs") {
            roots.push(("#rustc".into(), file.path.clone()));
        }
    }
    declared.extend(roots);
}

#[test]
fn rattle_nested_roots_only_for_projected_files() {
    let mut inv = Inventory::default();
    for path in [
        "one/src/lib",
        "two/src/main",
        "one/src/sub",
        "src/lib",
        "other/lib",
    ] {
        inv.files.push(File {
            id: format!("repo:file:{path}.rt"),
            path: format!("{path}.rs"),
            language: "Rust".into(),
            ..Default::default()
        });
    }
    let mut declared = Vec::new();
    standalone(&inv, &mut declared);
    assert_eq!(
        declared,
        [
            ("#rustc".into(), "one/src/lib.rs".into()),
            ("#rustc".into(), "two/src/main.rs".into())
        ]
    );
    declared.clear();
    inv.files[2].id = "repo:file:one/src/sub.rs".into();
    standalone(&inv, &mut declared);
    assert!(declared.is_empty());
}
