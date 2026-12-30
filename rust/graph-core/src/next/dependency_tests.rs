use super::*;
use std::collections::HashSet;

fn file(path: &str, language: &str, text: &str) -> File {
    File {
        path: path.into(),
        language: language.into(),
        id: format!("file:{path}"),
        content: text.as_bytes().to_vec(),
        ..File::default()
    }
}

fn prepare_walk(inv: &mut Inventory, routes: &HashSet<String>) {
    prepare(inv, Sha256::new()).apply(inv, usize::MAX);
    let maps = crate::edges::modules::ScriptMaps::new(inv);
    check_routes(inv, routes, &HashMap::new(), &maps.config_inputs);
}

fn warm(inv: &mut Inventory) {
    for file in &mut inv.files {
        let data = serde_json::to_vec(&file.resolution).unwrap();
        file.resolution = decode(&data, 0);
        assert!(file.resolution.is_some());
        file.cached = true;
    }
}

#[test]
fn dependency_route_lookups_include_suppressed_handlers_and_misses() {
    let mut inv = Inventory {
        files: vec![
            file("a.py", "Python", ""),
            file("b.ts", "TypeScript", ""),
            file("c.rb", "Ruby", ""),
        ],
        ..Inventory::default()
    };
    let mut seen = HashSet::from(["/a".to_owned()]);
    prepare_walk(&mut inv, &seen);
    assert!(route_handled(&inv.files[0], &seen, "/a"));
    assert!(!route_handled(&inv.files[1], &seen, "/b"));
    warm(&mut inv);
    seen.insert("/other".into());
    prepare_walk(&mut inv, &seen);
    assert!(inv.files.iter().all(reused));
    warm(&mut inv);
    seen.remove("/a");
    seen.insert("/b".into());
    prepare_walk(&mut inv, &seen);
    assert_eq!(
        inv.files.iter().map(reused).collect::<Vec<_>>(),
        [false, false, true]
    );
    // Old reads cannot survive a re-executed walk.
    warm(&mut inv);
    prepare_walk(&mut inv, &HashSet::new());
    assert!(inv.files.iter().all(reused));
}

#[test]
fn dependency_partition_localizes_raw_inputs_without_losing_interop() {
    let mut inv = Inventory {
        files: vec![
            file("a.hpp", "C++", "#include \"first.hpp\""),
            file("b.mm", "Objective-C++", ""),
            file("c.swift", "Swift", ""),
            file("other.php", "PHP", ""),
            file("other.rb", "Ruby", ""),
        ],
        ..Inventory::default()
    };
    let routes = HashSet::new();
    prepare_walk(&mut inv, &routes);
    warm(&mut inv);
    inv.files[0] = file("a.hpp", "C++", "#include \"other.hpp\"");
    prepare_walk(&mut inv, &routes);
    assert_eq!(
        inv.files.iter().map(reused).collect::<Vec<_>>(),
        [false, false, false, true, true]
    );
    // An opaque producer cannot be partitioned safely.
    warm(&mut inv);
    inv.files[0].cached = false;
    inv.files[0]
        .failures
        .push(crate::model::Diagnostic::default());
    prepare_walk(&mut inv, &routes);
    assert!(inv.files.iter().all(|f| !reused(f)));
}

#[test]
fn dependency_script_reference_observes_nonstandard_extensions() {
    let mut inv = Inventory {
        files: vec![
            file("tsconfig.json", "JSON", r#"{"extends":"./settings.r"}"#),
            file(
                "settings.r",
                "R",
                r#"{"compilerOptions":{"baseUrl":"left"}}"#,
            ),
            file("caller.ts", "TypeScript", ""),
            file("unrelated.swift", "Swift", ""),
        ],
        ..Inventory::default()
    };
    let routes = HashSet::new();
    prepare_walk(&mut inv, &routes);
    warm(&mut inv);
    inv.files[1] = file(
        "settings.r",
        "R",
        r#"{"compilerOptions":{"baseUrl":"west"}}"#,
    );
    prepare_walk(&mut inv, &routes);
    assert!(!reused(&inv.files[2]));
    assert!(reused(&inv.files[3]));
}
