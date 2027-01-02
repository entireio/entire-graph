//! Go functions can have the same spelling as JavaScript globals.
use super::*;

pub(in crate::edges) fn bare_names<'s>(
    file: &File,
    symbols: &ByName<'_>,
    block: &'s str,
    masked: bool,
    tokens: Option<&mut scip::Tokens>,
) -> std::collections::BTreeMap<&'s str, bool> {
    let mut names = resolver::scan_names_with_sites(block, false, "Go", masked, None, tokens);
    if crate::next::use_family("Go") {
        return names;
    }
    // Compatibility for mixed requests. Admit otherwise filtered names
    // (e.g. strings.Map) only for a unique same-file function. Go's
    // lexical masking has already hidden parameter and variable calls.
    names.retain(|name, _| {
        !resolver::formerly_filtered(name)
            || symbols.get(*name).is_some_and(|items| {
                let mut local = items.iter().filter(|s| s.file_path == file.path);
                matches!((local.next(), local.next()), (Some(s), None) if s.kind == "function" && !s.local)
            })
    });
    names
}

#[test]
fn go_function_named_like_js_global_obeys_local_shadowing() {
    let src = br#"package pkg
func Map(value int) int { return value }
func via() int { return Map(1) }
func shadow(Map func(int) int) int { return Map(2) }
func local() int {
    Map := func(v int) int { return v }
    return Map(3)
}
"#;
    for full in [false, true] {
        let mut inv = Inventory {
            full,
            files: vec![File {
                path: "pkg/map.go".into(),
                id: "file:pkg/map.go".into(),
                language: "Go".into(),
                content: src.to_vec(),
                ..Default::default()
            }],
            ..Default::default()
        };
        crate::populate(&mut inv);
        let symbol = |name: &str| {
            inv.files[0]
                .symbols
                .iter()
                .find(|s| s.name == name)
                .expect("Go declaration")
                .id
                .clone()
        };
        let (via, target) = (symbol("via"), symbol("Map"));
        let mut callers = vec![];
        crate::next::link::resolve_with_sites(
            &mut inv,
            |e| {
                if e.kind == "CALLS" && e.to_id == target {
                    callers.push(e.from_id);
                }
            },
            None,
        );
        assert_eq!(callers, [via], "full = {full}");
    }
}
