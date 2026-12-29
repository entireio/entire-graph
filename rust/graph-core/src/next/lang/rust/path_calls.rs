use super::*;

impl Calls<'_> {
    pub(in crate::edges) fn rust_paths(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        // This pass scans masked source, including macro arguments. Use
        // the same unread ranges as receiver chains before binding a path.
        let first_tree = block.find(['!', '#']);
        let unread =
            |at| first_tree.is_some_and(|first| first < at) && self.rust_unread_at(offset + at);
        for c in re!(r"\b([a-z_]\w*)\s*::\s*([A-Za-z_]\w*)\s*\(").captures_iter(block) {
            let Some(bound) = self.bindings.get(&c[1]) else {
                continue;
            };
            let at = c.get(1).unwrap().start();
            if unread(at) || self.rust_scope_declares(&from.file_path, &c[1], offset + at) {
                continue;
            }
            for to in self.named(&c[2]).filter(|s| {
                s.id != from.id
                    && s.kind != "field"
                    && s.name == c[2]
                    && bound.matches(&from.file_path, &s.file_path)
            }) {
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
            let segments: Vec<_> = c[1]
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let head = segments[0];
            let bound = self.bindings.get(head).filter(|b| b.raw.len() == 1);
            // The loop above resolves a bound module; a type path needs its type.
            if segments.len() == 1 && bound.is_some() && !head.starts_with(char::is_uppercase) {
                continue;
            }
            // The scope chain at the call site: a local, parameter, generic or
            // item of an enclosing block or inline module named like the head
            // binds it, before any `use`, child module or crate.
            let inside = offset + c.get(1).unwrap().start();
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
            // An associated call with a resolved owner is emitted by
            // rust_chains with its exact site. Keep module-file lookup
            // for unresolved paths and ordinary module functions only.
            if owner.is_some()
                && c.get(2).is_some_and(|name| {
                    self.rust_selected_factory_at(offset + name.start())
                        .is_some_and(|to| to.name == name.as_str())
                })
            {
                continue;
            }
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
