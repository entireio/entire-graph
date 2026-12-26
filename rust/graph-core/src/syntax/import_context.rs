//! Match existing resolved imports to parsed sites before deduplication.
//! Import positions are byte offsets in the original source, including when
//! a component masks surrounding markup or a second script.
use super::{js_scopes::Scan, python_scopes, ts_node_start_point, Language, Node};
use crate::{edges::routes, model::File};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Reason {
    Function,
    TypeChecking,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::TypeChecking => "TYPE_CHECKING",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Site {
    pub reason: Reason,
    pub line: usize,
}

#[derive(Clone, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sites {
    // Python statement spans or JS module literals, keyed by the import keyword.
    pub declarations: BTreeMap<usize, Range<usize>>,
    // An eager import also needs a record so it can veto a deferred site.
    pub locations: BTreeMap<usize, Option<Site>>,
    // Complete, statically resolved loader arguments, keyed by callee offset.
    pub loaders: BTreeMap<usize, Loader>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Loader {
    pub target: String,
    pub end: usize,
    pub computed: bool,
}

// These offsets are tied to the decoded file bytes, independent of the
// surrounding repository. An empty set is conclusive even for a file with
// no symbols or a component without a script.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Cached {
    sites: Option<Box<Sites>>,
    exclusions: Vec<Range<usize>>,
}

impl Cached {
    pub fn take(f: &mut File) -> Option<Box<Self>> {
        if f.import_sites.is_none() && !matches!(f.language.as_str(), "Vue" | "Svelte" | "Astro") {
            return None;
        }
        Some(Box::new(Self {
            sites: f.import_sites.take(),
            exclusions: f.call_exclusions.native().to_vec(),
        }))
    }

    pub fn restore(f: &mut File) -> bool {
        let Some(cached) = f.facts.as_mut().and_then(|facts| facts.imports.take()) else {
            return false;
        };
        if cached
            .exclusions
            .iter()
            .any(|r| r.start > r.end || r.end > f.content.len())
        {
            return false;
        }
        f.import_sites = cached.sites;
        if f.resolution.is_none() {
            f.call_exclusions = super::call_sites::Exclusions::Native(cached.exclusions);
        }
        true
    }
}

pub(super) fn supported(lang: Language) -> bool {
    matches!(
        lang,
        Language::Python | Language::JavaScript | Language::TypeScript | Language::Php
    )
}

fn function_body_start(node: Node) -> Option<usize> {
    match node.ty() {
        b"function_definition"
        | b"function"
        | b"function_declaration"
        | b"function_expression"
        | b"generator_function"
        | b"generator_function_declaration"
        | b"method_definition"
        | b"method_declaration"
        | b"anonymous_function_creation_expression"
        | b"lambda"
        | b"arrow_function" => node.field(b"body").map(Node::start),
        _ => None,
    }
}

pub(super) fn collect(root: Node, src: &[u8], lang: Language) -> Option<Box<Sites>> {
    if !supported(lang) {
        return None;
    }
    let mut sites = Sites::default();
    let js = matches!(lang, Language::JavaScript | Language::TypeScript);
    let mut script = Script::default();
    let mut calls = Vec::new();
    let bindings = std::cell::OnceCell::new();
    let python = || bindings.get_or_init(|| python_scopes::import_bindings(root, src));
    let mut stack = vec![(root, None)];
    while let Some((node, scope)) = stack.pop() {
        let at = node.start();
        let import = match (lang, node.ty()) {
            (
                Language::Python,
                b"import_statement" | b"import_from_statement" | b"future_import_statement",
            ) => {
                sites.declarations.insert(at, at..node.end());
                true
            }
            (Language::Python, b"call") => {
                if let Some(target) = python().loaders.get(&at) {
                    sites.loaders.insert(
                        at,
                        Loader {
                            target: target.clone(),
                            end: node.end(),
                            computed: false,
                        },
                    );
                    true
                } else {
                    false
                }
            }
            (
                Language::Php,
                b"include_expression"
                | b"include_once_expression"
                | b"require_expression"
                | b"require_once_expression",
            ) => true,
            (_, b"import_statement") if js => {
                script.imports(node, src);
                // Include every side-effect import, even after a semicolon.
                let source = node
                    .field(b"source")
                    .or_else(|| node.child(b"import_require_clause")?.field(b"source"));
                if let Some(source) =
                    source.filter(|s| s.ty() == b"string" && s.end() > s.start() + 1)
                {
                    sites
                        .declarations
                        .insert(at, source.start() + 1..source.end() - 1);
                }
                false
            }
            (_, b"variable_declarator" | b"function_signature") if js => {
                if let Some(name) = node.field(b"name").filter(|n| n.ty() == b"identifier") {
                    script
                        .declarations
                        .entry(name.text(src))
                        .or_default()
                        .push(node);
                }
                false
            }
            (_, b"assignment_expression" | b"augmented_assignment_expression") if js => {
                if let Some(name) = node.field(b"left").filter(|n| n.ty() == b"identifier") {
                    script.writes.entry(name.text(src)).or_default().push(at);
                }
                false
            }
            (_, b"call_expression") if js => {
                if let Some(callee) = node.field(b"function") {
                    if callee.ty() == b"import"
                        || callee.ty() == b"identifier" && callee.text(src) == b"require"
                    {
                        calls.push((node, callee, scope));
                    }
                }
                false
            }
            _ => false,
        };
        if import {
            sites.locations.insert(
                at,
                scope.map(|reason| Site {
                    reason,
                    line: unsafe { ts_node_start_point(node).row as usize + 1 },
                }),
            );
        }
        // A guard applies only to its positive suite. Python defaults run
        // outside the function. JavaScript defaults run at invocation.
        let deferred = match node.ty() {
            b"if_statement" | b"elif_clause"
                if lang == Language::Python && scope.is_none() && python().guards.contains(&at) =>
            {
                node.field(b"consequence")
                    .map(|body| (body.start(), Reason::TypeChecking))
            }
            _ => function_body_start(node).map(|start| (start, Reason::Function)),
        };
        for child in node.children() {
            let next = if lang == Language::TypeScript && child.ty() == b"type_annotation" {
                None
            } else {
                deferred
                    .filter(|(start, _)| {
                        *start == child.start() || js && child.ty() == b"formal_parameters"
                    })
                    .map(|(_, reason)| reason)
                    .or(scope)
            };
            stack.push((child, next));
        }
    }
    // All lexical declarations, including those below the call, are now known.
    if !calls.is_empty() {
        for (name, span) in Scan::module_facts_from_tree(root, src).bindings {
            script.scopes.entry(name).or_default().push(span);
        }
        for (node, callee, scope) in calls {
            if callee.ty() != b"import" && !script.require(src, callee) {
                continue;
            }
            let Some(args) = node.field(b"arguments").filter(|n| n.ty() == b"arguments") else {
                continue;
            };
            let mut operands = args.children().into_iter().filter(|n| n.ty() != b"comment");
            let Some(arg) = operands.next() else { continue };
            if operands.next().is_some() {
                continue;
            }
            if let Some(target) = script.value(src, arg, &mut 64).filter(|s| !s.is_empty()) {
                sites.loaders.insert(
                    node.start(),
                    Loader {
                        target,
                        end: node.end(),
                        computed: arg.ty() != b"string",
                    },
                );
                sites.locations.insert(
                    node.start(),
                    scope.map(|reason| Site {
                        reason,
                        line: unsafe { ts_node_start_point(node).row as usize + 1 },
                    }),
                );
            }
        }
    }
    Some(Box::new(sites))
}

// Reuse the scope walk's ranges. Only a declaration in the innermost
// matching scope can supply a path or establish a local loader.
#[derive(Default)]
struct Script<'a> {
    scopes: HashMap<String, Vec<Range<usize>>>,
    declarations: HashMap<&'a [u8], Vec<Node>>,
    writes: HashMap<&'a [u8], Vec<usize>>,
    factories: HashSet<&'a [u8]>,
    module_objects: HashSet<&'a [u8]>,
    imported_require: bool,
}

impl<'a> Script<'a> {
    fn imports(&mut self, node: Node, src: &'a [u8]) {
        let type_only = |n: Node| n.all_children().iter().any(|c| c.ty() == b"type");
        let module = node.field(b"source").is_some_and(|n| {
            matches!(
                n.text(src),
                b"'node:module'" | b"\"node:module\"" | b"'module'" | b"\"module\""
            )
        }) && !type_only(node);
        let mut todo = node.children();
        while let Some(part) = todo.pop() {
            match part.ty() {
                b"import_clause" | b"named_imports" | b"namespace_import" => {
                    todo.extend(part.children())
                }
                // Default and namespace bindings are bare identifiers here.
                // A named import binds only the export selected below.
                b"identifier" => {
                    let local = part.text(src);
                    self.imported_require |= local == b"require";
                    if module {
                        self.module_objects.insert(local);
                    }
                }
                b"import_specifier" => {
                    let Some(name) = part.field(b"name") else {
                        continue;
                    };
                    let local = part.field(b"alias").unwrap_or(name).text(src);
                    self.imported_require |= local == b"require";
                    if module && !type_only(part) {
                        match name.text(src) {
                            b"createRequire" => self.factories.insert(local),
                            b"default" => self.module_objects.insert(local),
                            _ => continue,
                        };
                    }
                }
                _ => {}
            }
        }
    }

    fn scope(&self, name: &[u8], pos: usize) -> Option<&Range<usize>> {
        self.scopes
            .get(std::str::from_utf8(name).ok()?)?
            .iter()
            .filter(|r| r.contains(&pos))
            .min_by_key(|r| r.len())
    }

    // Only a function between this read and the binding's scope can
    // defer it. A nested block alone still observes declaration order.
    fn captured(mut read: Node, scope: &Range<usize>) -> bool {
        while let Some(parent) = read.parent() {
            if parent.start() <= scope.start && parent.end() >= scope.end {
                break;
            }
            if function_body_start(parent)
                .is_some_and(|start| start == read.start() || read.ty() == b"formal_parameters")
            {
                return true;
            }
            read = parent;
        }
        false
    }

    fn declaration(&self, name: &[u8], read: Node) -> Option<Node> {
        let pos = read.start();
        let scope = self.scope(name, pos)?;
        let mut matching = self
            .declarations
            .get(name)?
            .iter()
            .filter(|d| self.scope(name, d.start()) == Some(scope));
        let declaration = *matching.next()?;
        let captured = (declaration.end() > pos || self.writes.contains_key(name))
            && Self::captured(read, scope);
        let hoisted = name == b"require" && Self::ambient(declaration);
        if matching.next().is_some()
            || declaration.end() > pos && !captured && !hoisted
            || self.writes.get(name).is_some_and(|writes| {
                writes
                    .iter()
                    .any(|&p| (p < pos || captured) && self.scope(name, p) == Some(scope))
            })
        {
            return None;
        }
        Some(declaration)
    }

    fn ambient(decl: Node) -> bool {
        let parent = decl.parent();
        parent.is_some_and(|p| p.ty() == b"ambient_declaration")
            || parent
                .and_then(Node::parent)
                .is_some_and(|p| p.ty() == b"ambient_declaration")
    }

    fn require(&self, src: &[u8], callee: Node) -> bool {
        let at = callee.start();
        if self.scope(b"require", at).is_none() {
            return !self.imported_require;
        }
        let Some(decl) = self.declaration(b"require", callee) else {
            return false;
        };
        // An ambient type declaration creates no runtime value.
        if Self::ambient(decl) {
            return true;
        }
        let Some(factory) = decl
            .field(b"value")
            .filter(|value| value.ty() == b"call_expression")
            .and_then(|value| value.field(b"function"))
        else {
            return false;
        };
        let imported = |id: Node, bindings: &HashSet<&[u8]>| {
            id.ty() == b"identifier"
                && bindings.contains(id.text(src))
                && self.scope(id.text(src), id.start()).is_none()
        };
        match factory.ty() {
            b"member_expression" => {
                factory
                    .field(b"property")
                    .is_some_and(|p| p.text(src) == b"createRequire")
                    && factory
                        .field(b"object")
                        .is_some_and(|obj| imported(obj, &self.module_objects))
            }
            _ => imported(factory, &self.factories),
        }
    }

    fn value(&self, src: &[u8], arg: Node, budget: &mut usize) -> Option<String> {
        *budget = budget.checked_sub(1)?;
        if arg.has_error() {
            return None;
        }
        if arg.ty() == b"parenthesized_expression" {
            return self.value(
                src,
                arg.children().into_iter().find(|n| n.ty() != b"comment")?,
                budget,
            );
        }
        let mut values = routes::Values::new();
        let mut todo = vec![arg];
        while let Some(n) = todo.pop() {
            if n.ty() == b"identifier" {
                let name = n.text(src);
                if let Some(decl) = self.declaration(name, n) {
                    if let Some(value) = decl
                        .field(b"value")
                        .and_then(|v| self.value(src, v, budget))
                    {
                        values.insert(std::str::from_utf8(name).ok()?.to_owned(), value);
                    }
                }
            } else {
                todo.extend(n.children());
            }
        }
        routes::expression(std::str::from_utf8(arg.text(src)).ok()?, &values)
    }
}

#[cfg(test)]
mod tests {
    use crate::model::{File, Inventory, LocalFacts};

    #[test]
    fn import_sites_survive_cached_declaration_recovery() {
        for (path, language, source) in [
            (
                "src.py",
                "Python",
                "from typing import TYPE_CHECKING\nif TYPE_CHECKING:\n    from . import item\n",
            ),
            (
                "src.js",
                "JavaScript",
                "const load = () => require('./item');",
            ),
            (
                "src.ts",
                "TypeScript",
                "function load() { return import('./item').then(pick); }",
            ),
            (
                "src.vue",
                "Vue",
                "<script setup>\nconst load = () => import('./item');\n</script>",
            ),
            (
                "src.svelte",
                "Svelte",
                "<script>\nconst load = () => import('./item');\n</script>",
            ),
            (
                "src.astro",
                "Astro",
                "---\nconst load = () => import('./item');\n---\n",
            ),
            (
                "src.php",
                "PHP",
                "<?php function get() { require_once './item.php'; }",
            ),
        ] {
            let mut file = File {
                path: path.into(),
                language: language.into(),
                content: source.as_bytes().to_vec(),
                ..Default::default()
            };
            let cold = crate::parse(&file).import_sites;
            assert_eq!(
                cold.as_ref().unwrap().locations.values().flatten().count(),
                1,
                "{path}"
            );
            crate::syntax::call_sites::restore(&mut file, true);
            assert_eq!(cold, file.import_sites, "{path}");

            let facts = LocalFacts {
                imports: super::Cached::take(&mut file),
                ..Default::default()
            };
            let frame = serde_json::to_vec(&facts).unwrap();
            file.facts = Some(serde_json::from_slice(&frame).unwrap());
            file.cached = true;
            assert!(file.import_sites.is_none());
            let mut inv = Inventory {
                files: vec![file],
                full: true,
                ..Default::default()
            };
            crate::populate_with_options(&mut inv, 1, false);
            let warm = &inv.files[0];
            assert!(warm.facts.as_ref().unwrap().imports.is_none(), "{path}");
            assert_eq!(cold, warm.import_sites, "{path}");
        }
    }
}
