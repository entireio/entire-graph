use super::*;
use std::collections::BTreeMap;

impl Calls<'_> {
    pub(in crate::edges::full_calls) fn rust_path_pattern() -> &'static crate::next::pattern::Regex
    {
        re!(r"(?:^|[^\w:])((?:[A-Za-z_]\w*\s*::\s*)+)([A-Za-z_]\w*)\s*\(")
    }

    pub(in crate::edges) fn rust_paths(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> BTreeMap<usize, &str> {
        let mut resolved = BTreeMap::new();
        // This pass scans masked source, including macro arguments. Use
        // the same unread ranges as receiver chains before binding a path.
        let selected = self.source.use_rust_resolver();
        let first_tree = block.find(['!', '#']);
        let unread = |at| {
            selected
                && first_tree.is_some_and(|first| first < at)
                && self.rust_unread_at(offset + at)
        };
        for c in re!(r"\b([a-z_]\w*)\s*::\s*([A-Za-z_]\w*)\s*(?:::\s*(<[^()\n]+>)\s*)?\(")
            .captures_iter(block)
        {
            let (Some(head), Some(name)) = (c.get(1), c.get(2)) else {
                continue;
            };
            let Some(bound) = self.bindings.get(head.as_str()) else {
                continue;
            };
            let at = head.start();
            let generic = c.get(3).is_some();
            // Do not interpret the tail of a longer path or a qualified type
            // as a direct call to an imported module's free function.
            let local_module = !block[..at].trim_end().ends_with("::")
                && bound.raw.len() == 1
                && bound.raw[0]
                    .rsplit("::")
                    .next()
                    .is_some_and(|base| !base.starts_with(char::is_uppercase));
            if generic && (!selected || !local_module) {
                continue;
            }
            if unread(at) || self.rust_scope_declares(&from.file_path, &c[1], offset + at) {
                continue;
            }
            let targets = self.named(&c[2]).filter(|s| {
                s.id != from.id
                    && s.kind != "field"
                    && s.name == c[2]
                    && bound.matches(&from.file_path, &s.file_path)
            });
            let unique = local_module && targets.clone().nth(1).is_none();
            for to in targets {
                let module_function = unique
                    && to.kind == "function"
                    && !to.local
                    && to.container_id.is_empty()
                    && self.rust_module_depth(&to.file_path, to.source_start_byte) == 0;
                if generic && !module_function {
                    continue;
                }
                if module_function {
                    resolved.insert(name.start(), to.id.as_str());
                }
                let mut r = resolved_call(
                    from,
                    to,
                    0.84,
                    "Rust module path call resolved through use binding",
                    scope(from, to),
                    "import_resolved",
                );
                evidence(&mut r, from, "call_site", &format!("{}::{}", &c[1], &c[2]));
                emit(r);
            }
        }
        // A longer path, or one rooted at crate, self, super or a child
        // module, names its module file. Resolve the item only there; an
        // unresolved module leaves the call to the other resolvers.
        for c in Self::rust_path_pattern().captures_iter(block) {
            let Some(prefix) = c.get(1) else { continue };
            if unread(prefix.start()) {
                continue;
            }
            let Some((to, detail)) =
                self.rust_module_call(from, prefix.as_str(), &c[2], offset + prefix.start())
            else {
                continue;
            };
            // The path pass precedes bare names. Reserve this position and
            // keep its precise token without overriding the selected owner.
            let mut site = None;
            if selected && to.kind == "method" {
                if let Some(name) = c.get(2) {
                    let at = offset + name.start();
                    if let Some(selected) = self.rust_selected_factory_at(at) {
                        if selected.name == name.as_str() {
                            resolved.insert(name.start(), selected.id.as_str());
                            // A raw qualifier starts before this scanner's
                            // capture. Keep the full spelling from rust_chains.
                            if selected.id != to.id || block[..prefix.start()].ends_with("r#") {
                                continue;
                            }
                            if !self.rust_factory_owned_by(from, at) {
                                // When both routes claimed the outer item,
                                // retain the original path evidence for now.
                                // The bare scanner skips names such as
                                // new and make, even with one candidate.
                                if crate::edges::resolver::ignored_call(
                                    name.as_str().as_bytes(),
                                    false,
                                ) {
                                    continue;
                                }
                                let bare = self.targets(Some(from), name.as_str(), false);
                                if !matches!(bare.as_slice(), [r] if r.resolution == "name_only" && r.to_id == to.id)
                                {
                                    continue;
                                }
                            }
                            site = Some(at);
                        }
                    }
                }
            }
            let mut r = resolved_call(
                from,
                to,
                0.86,
                "Rust path call resolved through module files",
                scope(from, to),
                "import_resolved",
            );
            evidence(&mut r, from, "call_site", &detail);
            if let (Some(output), Some(at)) = (self.sites, site) {
                output.token(&r, &to.name, at);
            }
            emit(r);
        }
        resolved
    }

    // Use the same lexical and module checks to avoid a second, weaker
    // receiver edge for a path already emitted at the qualified call site.
    pub(in crate::edges::full_calls) fn rust_module_call(
        &self,
        from: &Symbol,
        prefix: &str,
        leaf: &str,
        inside: usize,
    ) -> Option<(&Symbol, String)> {
        let segments: Vec<_> = prefix
            .split("::")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let &head = segments.first()?;
        let bound = self.bindings.get(head).filter(|b| b.raw.len() == 1);
        // The loop above resolves a bound module; a type path needs its type.
        if segments.len() == 1 && bound.is_some() && !head.starts_with(char::is_uppercase) {
            return None;
        }
        // The scope chain at the call site: a local, parameter, generic or
        // item of an enclosing block or inline module named like the head
        // binds it, before any `use`, child module or crate.
        if self.rust_scope_declares(&from.file_path, head, inside) {
            return None;
        }
        // In an inline module a relative path starts from that module,
        // which has no file of its own. `crate::` and an external crate
        // resolve as anywhere; `super::` from a module directly in the
        // file names the file's module; anything else stays unresolved.
        // Every fact this decision combines comes from one source, the
        // file's lexical scopes: the depth, the file's own modules and
        // the `use super::*` of each enclosing inline module. Without a
        // syntax tree the scope check above has already withheld the call.
        let scopes = self.lexical(&from.file_path)?;
        let depth = scopes.enclosing(inside).filter(|c| c.module).count();
        let file_module = scopes.top_module(head);
        let mut segments = segments;
        if depth > 0 {
            match head {
                "crate" => {}
                "super" if depth == 1 => segments[0] = "self",
                "self" | "super" => return None,
                // `use super::*` in every inline module around the call
                // brings the file's own modules into scope.
                _ if bound.is_none() && file_module && scopes.parent_names_visible(inside) => {
                    segments.insert(0, "self");
                }
                _ if bound.is_some() || file_module => return None,
                _ => {}
            }
        }
        let mut spec = segments.join("::");
        if let Some(b) = bound {
            spec.replace_range(..head.len(), &b.raw[0]);
        }
        // The module is the whole path, or the path before a type name.
        let (module, owner) = match spec.rsplit_once("::") {
            Some((module, ty)) if ty.starts_with(char::is_uppercase) => (module, Some(ty)),
            None if spec.starts_with(char::is_uppercase) => return None,
            _ => (spec.as_str(), None),
        };
        let file = self.modules.rust_module(&from.file_path, module)?;
        let path = self.modules.path(file);
        // A function-local item is not a module member.
        let mut targets =
            self.named(leaf).filter(|s| {
                s.id != from.id
                    && !s.local
                    && s.file_path == path
                    && match owner {
                        Some(ty) => {
                            s.kind == "method"
                                && s.qualified_name.rsplit_once('.').is_some_and(
                                    |(container, _)| container.rsplit('.').next() == Some(ty),
                                )
                        }
                        // A function of an inline `mod` block belongs to that module.
                        None => {
                            s.kind == "function"
                                && s.container_id.is_empty()
                                && self.rust_module_depth(path, s.source_start_byte) == 0
                        }
                    }
            });
        let (Some(to), None) = (targets.next(), targets.next()) else {
            return None;
        };
        Some((to, format!("{}::{}", segments.join("::"), leaf)))
    }
}

#[test]
fn rustc_package_less_associated_call_keeps_only_evaluated_paths() {
    let files = [
        (
            "src/lib.rs",
            r#"
            pub struct Cup {}
            impl Cup { pub fn make() -> Cup { Cup {} } pub fn sip(&self) {} }
            pub mod client;
        "#,
        ),
        (
            "src/client.rs",
            r#"
            use crate::Cup;
            pub fn discard() {
                macro_rules! dbg { ($arg:expr) => { () } }
                dbg!(Cup::make().sip());
            }
            pub fn nested() -> Box<Cup> { Box::new(Cup::make()) }
            pub fn keep() {
                macro_rules! dbg { ($arg:expr) => { () } }
                dbg!(Cup::make().sip());
                Cup::make();
            }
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
            if edge.kind == "CALLS" {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(
        calls.len() == 2
            && [":keep", ":nested"].iter().all(|name| calls
                .iter()
                .any(|(from, to)| from.ends_with(name) && to.ends_with("Cup.make"))),
        "{calls:?}"
    );
}

#[test]
fn bound_module_calls_keep_turbofish_and_bare_sites_distinct() {
    let files = [
        ("src/lib.rs", "mod a;\nmod b;\nmod visit;\n"),
        (
            "src/a.rs",
            "pub fn measure<T>() -> usize { 0 }\npub fn size() -> usize { 1 }",
        ),
        (
            "src/b.rs",
            "pub fn measure<T>() -> usize { 2 }\npub fn size() -> usize { 3 }",
        ),
        (
            "src/visit.rs",
            r#"
use crate::a;
use crate::b::{measure, size};
fn qualified<T>() -> usize { a::measure::<T>() + a::size() }
fn bare<T>() -> usize { measure::<T>() + size() }
fn both<T>() -> usize { a::measure::<[T; 1]>() + measure::<T>() + a::size() + size() }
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
            if edge.kind == "CALLS" {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (caller, module, expected) in [
        ("qualified", "a", true),
        ("qualified", "b", false),
        ("bare", "a", false),
        ("bare", "b", true),
        ("both", "a", true),
        ("both", "b", true),
    ] {
        for function in ["size", "measure"] {
            let to = format!("src/{module}.rs:function:{function}");
            assert_eq!(
                calls
                    .iter()
                    .any(|(from, target)| from.ends_with(caller) && target.ends_with(&to)),
                expected,
                "{caller} → {to}: {calls:?}"
            );
        }
    }
}

#[test]
fn rustc_imported_factory_retains_module_provenance() {
    // Mirrors corpus cases 0268 and 0269. In both, rustc MIR calls the
    // associated function in the imported module, even with a namesake.
    for (duplicate, raw) in [(false, false), (true, false), (true, true)] {
        let mut files = vec![
            ("src/lib.rs", "mod target; mod caller;"),
            (
                "src/target.rs",
                "pub struct Foo;\nimpl Foo { pub fn build() -> Foo { Foo } }",
            ),
            (
                "src/caller.rs",
                if raw {
                    "use crate::target::Foo;\npub fn run() { let _ = r#Foo::build(); }"
                } else {
                    "use crate::target::Foo;\npub fn run() { let _ = Foo::build(); }"
                },
            ),
        ];
        if duplicate {
            files[0].1 = "mod target; mod caller; mod other;";
            files.push(("src/other.rs", files[1].1));
        }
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
                if edge.kind == "CALLS" && edge.from_id.ends_with(":run") {
                    calls.push(edge);
                }
            },
            None,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert_eq!(calls.len(), 1, "duplicate={duplicate}: {calls:?}");
        let edge = &calls[0];
        assert!(
            edge.to_id.contains("src/target.rs:method:Foo.build"),
            "{edge:?}"
        );
        if raw {
            assert_eq!(edge.resolution, "type_inferred");
            assert_eq!(edge.confidence, 0.81);
            assert_eq!(edge.evidence[0].detail, "r#Foo::build");
        } else {
            assert_eq!(edge.resolution, "import_resolved");
            assert_eq!(edge.confidence, 0.86);
            assert_eq!(edge.evidence[0].detail, "Foo::build");
        }
    }
}

#[test]
fn rustc_module_alias_and_parameter_choose_different_leaves() {
    let files = [
        ("lib.rs", "mod dep;\nuse dep::leaf as pick;\nfn run() { pick(); }\nfn shadow(pick: fn()) { pick(); }"),
        ("dep.rs", "pub fn leaf() {}"),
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
    let mut edges = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if matches!(edge.kind.as_str(), "CALLS" | "IMPORTS") {
                edges.push(edge);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(
        edges.iter().any(|e| e.kind == "IMPORTS"
            && e.to_id.ends_with("dep.rs")
            && e.resolution == "import_resolved"),
        "{edges:?}"
    );
    let callers: Vec<_> = edges.iter().filter(|e| e.kind == "CALLS").collect();
    assert_eq!(callers.len(), 1, "{callers:?}");
    assert!(
        callers[0].from_id.ends_with(":run") && callers[0].to_id.ends_with("dep.rs:function:leaf"),
        "{callers:?}"
    );
    assert_eq!(callers[0].resolution, "import_resolved");
}

#[test]
fn rustc_associated_paths_and_nested_functions() {
    let src = r#"
        pub struct Holder;
        impl Holder {
            pub fn make() -> Self { Self }
            pub fn local() -> Self { Self::make() }
            pub fn new() -> Self { Self }
            pub fn outer() { fn inner() { crate::Holder::new(); } }
        }
        pub struct Other;
        impl Other {
            pub fn make() -> Self { Self }
            pub fn new() -> Self { Self }
        }
        pub struct Wrapper<T>(T);
        impl<T> Wrapper<T> { pub fn make() -> u32 { 42 } }
        fn raw() -> Holder { r#Holder::make() }
        fn typed() -> u32 { Wrapper::<u32>::make() }
        fn outer() { fn inner() { Holder::make(); } }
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
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS"
                && (edge.to_id.ends_with(".make") || edge.to_id.ends_with(".new"))
            {
                calls.push(edge);
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (caller, target, evidence) in [
        (":raw", "Holder.make", "r#Holder::make"),
        (":typed", "Wrapper.make", "Wrapper::<u32>::make"),
        (":Holder.local", "Holder.make", "Self::make"),
    ] {
        assert!(
            calls.iter().any(|edge| edge.from_id.ends_with(caller)
                && edge.to_id.ends_with(target)
                && edge.evidence.iter().any(|ev| ev.detail == evidence)
                && edge.resolution == "type_inferred"),
            "{calls:?}"
        );
    }
    assert!(
        !calls.iter().any(|c| c.from_id.ends_with(":outer")
            || c.from_id.ends_with("Holder.outer")
            || c.to_id.ends_with("Other.make")),
        "{calls:?}"
    );
}

#[test]
fn rustc_nested_unique_preserves_old_path_evidence_and_alias_is_local() {
    // MIR attributes make_unique only to nested. Until both engines stop
    // emitting the extra edge, keep the original path evidence for it.
    for (app, local, other, target, confidence) in [
        (
            "mod data;\nuse crate::data::Item;\npub fn run(){ fn nested(){Item::make_unique();} }",
            "pub struct Item;\nimpl Item {pub fn make_unique() -> Self { Self } }",
            "pub struct Other;",
            "Item.make_unique",
            0.86,
        ),
        (
            "mod data;\nmod api { pub use crate::data::Value; }\nuse api::Value as Named;\npub fn run(){ Named::binary(); }",
            "pub struct Value;\nimpl Value {pub fn binary() {} }",
            "pub struct Other; impl Other { pub fn binary() {} }",
            "Value.binary",
            0.68,
        ),
    ] {
        let mut inv = crate::model::Inventory {
            full:true,
            files:[
                ("Cargo.toml","[workspace]\nmembers=[\"app\",\"other\"]\n"),
                ("app/Cargo.toml","[package]\nname=\"app\"\n"),
                ("other/Cargo.toml","[package]\nname=\"other\"\n"),
                ("app/src/lib.rs",app),
                ("app/src/data.rs",local),
                ("other/src/lib.rs",other),
            ].into_iter().map(|(path,source)|crate::model::File {
                path:path.into(), id:format!("file:{path}"),
                language:if path.ends_with(".rs"){"Rust"}else{"TOML"}.into(),
                content:source.as_bytes().to_vec(), ..Default::default()
            }).collect(), ..Default::default()
        };
        crate::populate(&mut inv);
        let mut calls=Vec::new();
        crate::next::link::resolve_with_sites(&mut inv,|edge|{
            if edge.kind=="CALLS"&&edge.from_id.ends_with(":run")&&edge.to_id.ends_with(target){calls.push(edge);}
        },None);
        assert!(inv.failures.is_empty());
        assert_eq!(calls.first().map(|r|r.confidence),Some(confidence),"{calls:?}");
    }
}
