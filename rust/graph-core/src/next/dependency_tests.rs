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

#[test]
fn sparse_names_keep_ordered_candidates_and_indirect_reads() {
    let mut producer = file("src/mod.rs", "Rust", "");
    for i in 0..128 {
        let name = format!("name_{i}");
        producer.symbols.push(crate::model::Symbol {
            id: format!("rust:{name}"),
            kind: "function".into(),
            name,
            aliases: if i < 2 {
                vec!["Visible".into()].into()
            } else {
                Default::default()
            },
            ..Default::default()
        });
    }
    let words = [Cow::Owned(vec![
        "src".into(),
        "Visible".into(),
        "Missing".into(),
    ])];
    let initializers = HashMap::from([("client", BTreeSet::from(["name_42".into()]))]);
    let sparse = demanded(&words, &initializers, producer.symbols.len());
    let dense = demanded(&words, &initializers, 2);
    assert!(sparse.is_some());
    assert!(dense.is_none());

    let make_env = || Environment {
        named_readers: true,
        surface_readers: true,
        ..Environment::default()
    };
    let mut filtered = make_env();
    let mut all = make_env();
    assert_eq!(
        filtered.declare(&producer, &sparse),
        all.declare(&producer, &dense)
    );
    assert_eq!(filtered.surface.finalize(), all.surface.finalize());
    assert_eq!(filtered.shared.finalize(), all.shared.finalize());
    assert_eq!(all.names.len(), 130);
    assert_eq!(filtered.names.len(), 3);
    for name in ["src", "Visible", "name_42"] {
        assert_eq!(
            filtered.names[name].clone().finalize(),
            all.names[name].clone().finalize()
        );
    }
}

#[test]
fn sparse_named_reader_observes_new_and_deleted_aliases() {
    let mut native = file("native.c", "C", "");
    for i in 0..32 {
        let name = format!("native_{i}");
        native.symbols.push(crate::model::Symbol {
            id: format!("c:{name}"),
            name,
            kind: "function".into(),
            ..Default::default()
        });
    }
    let mut inv = Inventory {
        files: vec![
            native,
            file("caller.go", "Go", "package p\nfunc call() { Visible() }\n"),
            file(
                "unrelated.go",
                "Go",
                "package p\nfunc other() { Unrelated() }\n",
            ),
        ],
        ..Default::default()
    };
    let routes = HashSet::new();
    prepare_walk(&mut inv, &routes);
    for aliases in [vec!["Visible".to_owned()], vec![]] {
        warm(&mut inv);
        inv.files[0].cached = false;
        inv.files[0].symbols[0].aliases = aliases.into();
        prepare_walk(&mut inv, &routes);
        assert!(!reused(&inv.files[1]));
        assert!(reused(&inv.files[2]));
    }
}

#[test]
fn dense_reader_after_filter_budget_still_tracks_misses() {
    let mut inv = Inventory {
        files: vec![
            file(
                "wide.go",
                "Go",
                "package p\nfunc wide() { one(); two(); three() }\n",
            ),
            file("late.go", "Go", "package p\nfunc late() { Added() }\n"),
            file("base.go", "Go", ""),
        ],
        ..Default::default()
    };
    let routes = HashSet::new();
    prepare_walk(&mut inv, &routes);
    warm(&mut inv);
    inv.files[2].cached = false;
    inv.files[2].symbols.push(crate::model::Symbol {
        id: "go:Added".into(),
        name: "Added".into(),
        kind: "function".into(),
        ..Default::default()
    });
    prepare_walk(&mut inv, &routes);
    assert!(reused(&inv.files[0]));
    assert!(!reused(&inv.files[1]));
}

#[test]
fn dependency_lookup_change_retains_only_unchanged_file_sketches() {
    let mut caller = file(
        "a.go",
        "Go",
        "package p\nfunc A() int { return Missing() + other() * more() }\n",
    );
    caller.symbols.push(crate::model::Symbol {
        id: "go:A".into(),
        name: "A".into(),
        kind: "function".into(),
        start_line: 2,
        end_line: 2,
        ..Default::default()
    });
    let mut inv = Inventory {
        files: vec![caller, file("b.go", "Go", "")],
        ..Default::default()
    };
    prepare(&inv, Sha256::new()).apply(&mut inv, usize::MAX);
    warm(&mut inv);
    let old = inv.files[0].resolution.as_deref_mut().unwrap();
    let expected = old.sketches.items.clone();
    assert_eq!(expected.len(), 1);
    let store = ReplayStore::default();
    store.spill(old).unwrap();

    inv.files[1].cached = false;
    inv.files[1].symbols.push(crate::model::Symbol {
        id: "go:Missing".into(),
        name: "Missing".into(),
        kind: "function".into(),
        ..Default::default()
    });
    // One byte cannot capture a new sketch. The previous span must survive.
    prepare(&inv, Sha256::new()).apply_with_store(&mut inv, 1, Some(store));
    let state = inv.files[0].resolution.as_ref().unwrap();
    assert!(!state.reused && !state.overflowed());
    assert_eq!(state.sketches.read().unwrap().as_ref(), &expected);

    // Even a cached file must recompute after the source changes.
    inv.files[0].content = b"package p\nfunc A() {}\n".to_vec();
    prepare(&inv, Sha256::new()).apply(&mut inv, usize::MAX);
    let state = inv.files[0].resolution.as_ref().unwrap();
    assert!(state.sketches.read().unwrap().is_empty());
}

#[test]
fn rust_macro_buckets_follow_defining_files_and_only_their_readers() {
    fn producer(path: &str, body: &str) -> File {
        let mut f = file(path, "Rust", &format!("fn spare() {{ {body} }}"));
        f.symbols.push(crate::model::Symbol {
            name: "spare".into(),
            kind: "function".into(),
            source_end_byte: f.content.len(),
            ..Default::default()
        });
        f
    }
    let mut inv = Inventory {
        files: vec![
            file("reader.rs", "Rust", "fn read() { dbg!(1); }"),
            file("other.rs", "Rust", "fn other() { print!(\"hello\"); }"),
            file("other.go", "Go", "package p\nfunc dbg() {}"),
            producer("first.rs", "macro_rules! xyz { () => {} }"),
            producer("second.rs", ""),
        ],
        ..Inventory::default()
    };
    let routes = HashSet::new();
    prepare_walk(&mut inv, &routes);
    for (index, body, changed) in [
        (3, "macro_rules! dbg { () => {} }", true),
        (3, "macro_rules! dbg { () => { 2 } } let x = 1;", false),
        (3, "#[macro_export] macro_rules! dbg { () => {} }", true),
        (4, "{ macro_rules! r#dbg { () => {} } }", true),
        (3, "/* macro_rules! dbg { () => {} } */", true),
        (4, "let x = \"macro_rules! dbg\";", true),
        (4, "let x = 3;", false),
    ] {
        warm(&mut inv);
        inv.files[index] = producer(&inv.files[index].path, body);
        prepare_walk(&mut inv, &routes);
        assert_eq!(reused(&inv.files[0]), !changed, "{body}");
        assert!(reused(&inv.files[1]) && reused(&inv.files[2]), "{body}");
    }
}

#[test]
fn pre_macro_resolution_fragments_are_rejected() {
    let mut inv = Inventory {
        files: vec![file("caller.rs", "Rust", "fn caller() { dbg!(1); }")],
        ..Inventory::default()
    };
    prepare_walk(&mut inv, &HashSet::new());
    let mut frame = serde_json::to_value(&inv.files[0].resolution).unwrap();
    frame["version"] = 2.into();
    assert!(decode(&serde_json::to_vec(&frame).unwrap(), 0).is_none());
}
