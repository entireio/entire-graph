//! Resolve XML statements by declared Java package, interface and method.
//! A statement id supplies no parameter types, so an overload is ambiguous.
use super::{code, receiver_tree, text, ts_tree_root_node, type_name};
use crate::model::{Diagnostic, Evidence, File, Inventory, Relation, Symbol};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct Interface<'a> {
    declared: bool,
    methods: HashMap<&'a str, Option<&'a Symbol>>,
}

// Index only names requested by XML, first by the simple type name (the
// filter for re-reading a file), then by the exact package declaration.
type Targets<'a> = HashMap<&'a str, HashMap<&'a str, Interface<'a>>>;

fn package_name(root: super::Node, source: &str) -> Option<String> {
    // A damaged header or a second package cannot establish an owner.
    let mut nodes = code(root);
    let first = nodes.next()?;
    if first.ty() == b"ERROR" || nodes.any(|n| n.ty() == b"package_declaration") {
        return None;
    }
    if first.ty() != b"package_declaration" {
        return Some(String::new());
    }
    if first.has_error() {
        return None;
    }
    code(first)
        .find(|n| matches!(n.ty(), b"identifier" | b"scoped_identifier"))
        .map(|n| type_name(n, source))
        .filter(|name| !name.is_empty())
}

fn index<'a>(
    file: &'a File,
    source: &'a str,
    root: super::Node,
    package: &str,
    targets: &mut Targets<'a>,
) {
    // Recovery can hide a declaration. Invalidate only its exact owner,
    // leaving sound declarations in this file and other packages usable.
    if root.has_error() {
        let intact: HashSet<_> = code(root)
            .filter(|decl| !decl.has_error())
            .filter_map(|decl| decl.field(b"name"))
            .map(|name| text(name, source))
            .collect();
        for symbol in file.symbols.iter().filter(|s| s.container_id.is_empty()) {
            if !intact.contains(symbol.name.as_str()) {
                if let Some(packages) = targets.get_mut(symbol.name.as_str()) {
                    packages.remove(package);
                }
            }
        }
    }
    let methods: HashMap<_, _> = file
        .symbols
        .iter()
        .filter(|s| s.kind == "method")
        .map(|s| (s.source_start_byte, s))
        .collect();
    for decl in code(root) {
        let Some(name) = decl.field(b"name") else {
            continue;
        };
        let Some(owner) = targets
            .get_mut(text(name, source))
            .and_then(|packages| packages.get_mut(package))
        else {
            continue;
        };
        // A second type with the same package and name invalidates every
        // candidate, even if it declares a different method set.
        if owner.declared || decl.has_error() || decl.ty() != b"interface_declaration" {
            owner.declared = true;
            owner.methods.clear();
            continue;
        }
        owner.declared = true;
        let Some(body) = decl.field(b"body") else {
            continue;
        };
        for method in code(body).filter(|m| m.ty() == b"method_declaration") {
            let Some(name) = method.field(b"name") else {
                continue;
            };
            let id = text(name, source);
            let target = methods
                .get(&method.start())
                .copied()
                .filter(|s| s.name == id && method.field(b"body").is_none());
            owner
                .methods
                .entry(id)
                .and_modify(|previous| *previous = None)
                .or_insert(target);
        }
    }
}

pub(crate) fn resolve(
    inv: &Inventory,
    emit: &mut dyn FnMut(Relation),
    failures: &mut Vec<Diagnostic>,
) {
    let statements = inv
        .files
        .iter()
        .filter(|f| !f.skip && f.language == "XML")
        .flat_map(|f| &f.symbols)
        .filter(|s| s.kind == "statement")
        .filter_map(|s| {
            let (owner, id) = s.qualified_name.rsplit_once('.')?;
            let (package, name) = owner.rsplit_once('.').unwrap_or(("", owner));
            Some((s, package, name, id))
        });
    let mut targets = Targets::new();
    for (_, package, name, _) in statements.clone() {
        targets.entry(name).or_default().entry(package).or_default();
    }
    if targets.is_empty() {
        return;
    }
    for file in inv.files.iter().filter(|f| !f.skip && f.language == "Java") {
        let names = file
            .symbols
            .iter()
            .filter(|s| s.container_id.is_empty())
            .map(|s| s.name.as_str());
        if !names.clone().any(|name| targets.contains_key(name)) {
            continue;
        }
        if let Ok(source) = std::str::from_utf8(&file.content) {
            match receiver_tree(file, source, inv.scope_timeout.as_ref()) {
                Ok(tree) => {
                    let root = unsafe { ts_tree_root_node(tree.0) };
                    if let Some(package) = package_name(root, source) {
                        index(file, source, root, &package, &mut targets);
                        continue;
                    }
                }
                Err(mut failure) => {
                    failure.effect_on_semantic_completeness =
                        "Java interface scope unavailable; XML statement bindings may be missing"
                            .into();
                    if !failures
                        .iter()
                        .any(|d| d.file_path == file.path && d.code == failure.code)
                    {
                        failures.push(failure);
                    }
                }
            }
        }
        // A failed scope read must not turn a duplicate into a unique match.
        for name in names {
            targets.remove(name);
        }
    }
    for (statement, package, name, id) in statements {
        let Some(Some(method)) = targets
            .get(name)
            .and_then(|packages| packages.get(package))
            .and_then(|owner| owner.methods.get(id))
        else {
            continue;
        };
        emit(Relation {
            from_id: statement.id.clone(),
            to_id: method.id.clone(),
            kind: "CONFIGURES".into(),
            confidence: 1.0,
            reason: "XML namespace and statement id identify a Java interface method".into(),
            relation_scope: "workspace".into(),
            resolution: "exact".into(),
            target_kind: "symbol".into(),
            evidence: vec![Evidence::symbol(
                "xml_statement",
                statement,
                &statement.qualified_name,
            )],
            ..Default::default()
        });
    }
}
