use super::*;
use std::collections::BTreeMap;

impl Calls<'_> {
    // A receiver chain can also carry an explicit path through a module.
    // Upgrade only when the declaration matches both the path and the owner.
    pub(in crate::edges::full_calls) fn rust_imported_factory(
        &self,
        from: &Symbol,
        to: &Symbol,
        detail: &str,
    ) -> Option<Relation> {
        let (prefix, leaf) = detail.rsplit_once("::")?;
        if leaf.trim() != to.name || to.kind != "method" {
            return None;
        }
        let mut segments = prefix.split("::").map(str::trim);
        let head = segments.next()?;
        let bound = self.bindings.get(head).filter(|b| b.raw.len() == 1);
        let mut path = bound.map_or_else(|| head.to_owned(), |b| b.raw[0].clone());
        for segment in segments {
            path.push_str("::");
            path.push_str(segment);
        }
        let (module, owner) = path.rsplit_once("::")?;
        let (container, _) = to.qualified_name.rsplit_once('.')?;
        if container.rsplit('.').next()? != owner
            || self
                .modules
                .path(self.modules.rust_module(&from.file_path, module)?)
                != to.file_path
        {
            return None;
        }
        Some(resolved_call(
            from,
            to,
            0.86,
            "Rust path call resolved through module files",
            scope(from, to),
            "import_resolved",
        ))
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
        let first_tree = block.find(['!', '#']);
        let unread =
            |at| first_tree.is_some_and(|first| first < at) && self.rust_unread_at(offset + at);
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
            if generic && !local_module {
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
        for c in
            re!(r"(?:^|[^\w:])((?:[A-Za-z_]\w*\s*::\s*)+)([A-Za-z_]\w*)\s*\(").captures_iter(block)
        {
            let Some(prefix) = c.get(1) else { continue };
            let segments: Vec<_> = prefix
                .as_str()
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let Some(&head) = segments.first() else {
                continue;
            };
            let bound = self.bindings.get(head).filter(|b| b.raw.len() == 1);
            // The loop above resolves a bound module; a type path needs its type.
            if segments.len() == 1 && bound.is_some() && !head.starts_with(char::is_uppercase) {
                continue;
            }
            // The scope chain at the call site: a local, parameter, generic or
            // item of an enclosing block or inline module named like the head
            // binds it, before any `use`, child module or crate.
            let inside = offset + prefix.start();
            if unread(inside - offset) || self.rust_scope_declares(&from.file_path, head, inside) {
                continue;
            }
            // In an inline module a relative path starts from that module,
            // which has no file of its own. `crate::` and an external crate
            // resolve as anywhere; `super::` from a module directly in the
            // file names the file's module; anything else stays unresolved.
            // Every fact this decision combines comes from one source, the
            // file's lexical scopes: the depth, the file's own modules and
            // the `use super::*` of each enclosing inline module. Without a
            // syntax tree the scope check above has already withheld the call.
            let Some(scopes) = self.lexical(&from.file_path) else {
                continue;
            };
            let depth = scopes.enclosing(inside).filter(|c| c.module).count();
            let file_module = scopes.top_module(head);
            let mut segments = segments;
            if depth > 0 {
                match head {
                    "crate" => {}
                    "super" if depth == 1 => segments[0] = "self",
                    "self" | "super" => continue,
                    // `use super::*` in every inline module around the call
                    // brings the file's own modules into scope.
                    _ if bound.is_none() && file_module && scopes.parent_names_visible(inside) => {
                        segments.insert(0, "self");
                    }
                    _ if bound.is_some() || file_module => continue,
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
                None if spec.starts_with(char::is_uppercase) => continue,
                _ => (spec.as_str(), None),
            };
            let Some(file) = self.modules.rust_module(&from.file_path, module) else {
                continue;
            };
            let path = self.modules.path(file);
            // A function-local item is not a module member.
            let mut targets = self.named(&c[2]).filter(|s| {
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
                continue;
            };
            // The receiver pass supplies precise sites for associated calls.
            // Reserve their name tokens so a bare lookup cannot win first.
            if owner.is_some() {
                if let Some(name) = c.get(2) {
                    if self
                        .rust_selected_factory_at(offset + name.start())
                        .is_some_and(|selected| selected.name == name.as_str())
                    {
                        resolved.insert(name.start(), to.id.as_str());
                        continue;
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
            evidence(
                &mut r,
                from,
                "call_site",
                &format!("{}::{}", segments.join("::"), &c[2]),
            );
            emit(r);
        }
        resolved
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
        matches!(calls.as_slice(), [(from, to)] if from.ends_with(":keep") && to.ends_with("Cup.make")),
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
    for duplicate in [false, true] {
        let mut files = vec![
            ("src/lib.rs", "mod target; mod caller;"),
            (
                "src/target.rs",
                "pub struct Foo;\nimpl Foo { pub fn build() -> Foo { Foo } }",
            ),
            (
                "src/caller.rs",
                "use crate::target::Foo;\npub fn run() { let _ = Foo::build(); }",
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
        assert_eq!(edge.resolution, "import_resolved");
        assert_eq!(edge.confidence, 0.86);
        assert_eq!(edge.evidence[0].detail, "Foo::build");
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
