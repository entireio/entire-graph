//! Match existing resolved imports to parsed sites before deduplication.
//! Import positions are byte offsets in the original source, including when
//! a component masks surrounding markup or a second script.
use super::{js_scopes, python_scopes, ts_node_start_point, Language, Node};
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
    // A TypeScript file can use both loader modes for the same module.
    // Keep the mode and bindings together at the original syntax offset.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ts_loaders: BTreeMap<usize, TypeScriptLoader>,
    // Argument list offset -> local namespace declaration. A hidden or
    // reassigned receiver has no target. Other calls use the file binding.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ts_receivers: BTreeMap<usize, Option<usize>>,
    // Receiver call offset -> constructor and its lexical loader declaration.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ts_constructors: BTreeMap<usize, (String, Option<usize>)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TypeScriptLoader {
    pub require: bool,
    pub bindings: Vec<LoaderBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LoaderBinding {
    pub local: Range<usize>,
    pub member: Option<Range<usize>>,
    pub declaration: Option<usize>,
}

impl LoaderBinding {
    fn new(local: Node, member: Option<Node>, declaration: Option<usize>) -> Self {
        Self {
            local: local.start()..local.end(),
            member: member.map(|n| n.start()..n.end()),
            declaration,
        }
    }
}

impl Sites {
    pub(super) fn binds_loader(&self, declaration: Node) -> bool {
        self.ts_loaders
            .range(declaration.start()..declaration.end())
            .any(|(_, loader)| {
                loader
                    .bindings
                    .iter()
                    .any(|b| b.declaration == Some(declaration.start()))
            })
    }
}

// Only climb the value side of a TypeScript assertion. A type query on
// the other side can itself contain import(), but supplies no binding.
fn loader_value(mut value: Node) -> Node {
    while let Some(parent) = value.parent() {
        let children = || {
            parent
                .children()
                .into_iter()
                .filter(|n| n.ty() != b"comment")
        };
        let operand = match parent.ty() {
            b"as_expression"
            | b"satisfies_expression"
            | b"non_null_expression"
            | b"parenthesized_expression" => children().next(),
            b"type_assertion" => children().next_back(),
            _ => break,
        };
        if !operand.is_some_and(|n| n.start() == value.start() && n.end() == value.end()) {
            break;
        }
        value = parent;
    }
    value
}

// Only the fulfillment handler's first argument receives the module.
fn import_callback(call: Node, src: &[u8]) -> Option<Node> {
    let member = call.parent().filter(|n| n.ty() == b"member_expression")?;
    if member.field(b"object")?.start() != call.start()
        || member.field(b"property")?.text(src) != b"then"
    {
        return None;
    }
    let then = member.parent().filter(|n| n.ty() == b"call_expression")?;
    let first = |n: Node| n.children().into_iter().find(|n| n.ty() != b"comment");
    let callback = first(then.field(b"arguments")?)?;
    if !matches!(callback.ty(), b"arrow_function" | b"function_expression") {
        return None;
    }
    let param = callback
        .field(b"parameter")
        .or_else(|| first(callback.field(b"parameters")?))?;
    let param = param.field(b"pattern").unwrap_or(param);
    (param.ty() == b"identifier").then_some(param)
}

// A direct assignment can bind the module, a selected export, or individual
// members of a destructuring pattern. Never bind the result of a chained call.
fn loader_bindings(
    call: Node,
    require: bool,
    patterns: &mut Vec<(Node, Node)>,
) -> Vec<LoaderBinding> {
    let Some(mut parent) = call.parent() else {
        return vec![];
    };
    // A dynamic import produces a promise until awaited.
    if !require && parent.ty() != b"await_expression" {
        return vec![];
    }
    let mut member = None;
    if parent.ty() == b"member_expression" {
        member = parent
            .field(b"property")
            .filter(|p| p.ty() == b"property_identifier");
        if member.is_none() {
            return vec![];
        }
        let Some(next) = loader_value(parent).parent() else {
            return vec![];
        };
        parent = next;
    }
    if parent.ty() == b"await_expression" {
        let Some(next) = loader_value(parent).parent() else {
            return vec![];
        };
        parent = next;
    }
    if parent.ty() != b"variable_declarator" {
        return vec![];
    }
    let Some(name) = parent.field(b"name") else {
        return vec![];
    };
    if name.ty() == b"identifier" {
        return vec![LoaderBinding::new(name, member, Some(parent.start()))];
    }
    if name.ty() != b"object_pattern" || member.is_some() {
        return vec![];
    }
    name.children()
        .into_iter()
        .filter_map(|item| {
            let (local, export) = match item.ty() {
                b"shorthand_property_identifier_pattern" => (item, item),
                b"pair_pattern" => (
                    item.field(b"value").filter(|n| n.ty() == b"identifier")?,
                    item.field(b"key")
                        .filter(|n| n.ty() == b"property_identifier")?,
                ),
                _ => return None,
            };
            patterns.push((local, parent));
            Some(LoaderBinding::new(
                local,
                Some(export),
                Some(parent.start()),
            ))
        })
        .collect()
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
    let mut assigning_loops = HashSet::new();
    let mut calls = Vec::new();
    let mut receivers = Vec::new();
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
                let require = node.child(b"import_require_clause");
                let source = node.field(b"source").or_else(|| require?.field(b"source"));
                if let Some(source) =
                    source.filter(|s| s.ty() == b"string" && s.end() > s.start() + 1)
                {
                    if let Some(clause) = require.filter(|_| lang == Language::TypeScript) {
                        let binding = clause
                            .child(b"identifier")
                            .map(|local| LoaderBinding::new(local, None, None));
                        sites.ts_loaders.insert(
                            at,
                            TypeScriptLoader {
                                require: true,
                                bindings: binding.into_iter().collect(),
                            },
                        );
                    }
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
            (_, b"call_expression") if js => {
                if let Some(callee) = node.field(b"function") {
                    if callee.ty() == b"import"
                        || callee.ty() == b"identifier" && callee.text(src) == b"require"
                    {
                        calls.push((node, callee, scope));
                    } else if lang == Language::TypeScript && callee.ty() == b"member_expression" {
                        if let (Some(receiver), Some(args)) = (
                            callee.field(b"object").filter(|n| n.ty() == b"identifier"),
                            node.field(b"arguments"),
                        ) {
                            receivers.push((receiver, args.start()));
                        }
                    }
                }
                false
            }
            _ if js => {
                if let Some(target) = js_scopes::write_target(node) {
                    if node.ty() == b"for_in_statement" && node.field(b"kind").is_none() {
                        assigning_loops.insert(at..node.end());
                    }
                    if target.ty() == b"identifier" {
                        script
                            .writes
                            .entry(target.text(src))
                            .or_default()
                            .push(node);
                    } else {
                        for name in js_scopes::binding_names(src, Some(target)) {
                            script.writes.entry(name.as_bytes()).or_default().push(node);
                        }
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
        for (name, span) in js_scopes::Scan::module_facts_from_tree(root, src).bindings {
            // `for (p of paths)` writes the outer p. Only a declaration
            // such as `for (let p of paths)` introduces a loop binding.
            if assigning_loops.contains(&span) {
                continue;
            }
            script.scopes.entry(name).or_default().push(span);
        }
        let program = root.start()..root.end();
        let mut namespaces = HashSet::new();
        let mut patterns = Vec::new();
        let mut members = HashSet::new();
        for (node, callee, scope) in calls {
            let require = callee.ty() != b"import";
            // A local declaration hides an outer namespace even when the
            // apparent loader is shadowed or its argument is unknown.
            let parsed = (lang == Language::TypeScript).then(|| {
                let value = loader_value(node);
                let mut bindings = loader_bindings(value, require, &mut patterns);
                if !require {
                    if let Some(param) = import_callback(value, src) {
                        patterns.push((param, param));
                        bindings.push(LoaderBinding::new(param, None, Some(param.start())));
                    }
                }
                for binding in &mut bindings {
                    let name = &src[binding.local.clone()];
                    if binding.member.is_none() {
                        namespaces.insert(name);
                        if script.scope(name, binding.local.start) == Some(&program) {
                            binding.declaration = None;
                        }
                    } else {
                        members.insert(name);
                    }
                }
                TypeScriptLoader { require, bindings }
            });
            if require && !script.require(src, callee) {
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
                if let Some(parsed) = parsed {
                    sites.ts_loaders.insert(node.start(), parsed);
                }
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
        // These bindings supply receivers, never literal loader arguments.
        for (local, decl) in patterns {
            script
                .declarations
                .entry(local.text(src))
                .or_default()
                .push(decl);
        }
        // Reuse the same lexical scopes and write checks as the loader.
        // An unrelated parameter must never fall back to an outer import.
        for (receiver, open) in receivers {
            let name = receiver.text(src);
            if namespaces.contains(name)
                && script
                    .scope(name, receiver.start())
                    .is_some_and(|span| span != &program)
            {
                let declaration = script
                    .binding(name, receiver)
                    .and_then(|(decl, write)| write.is_none().then_some(decl.start()));
                sites.ts_receivers.insert(open, declaration);
            }
            if members.is_empty() {
                continue;
            }
            let Some((instance, written)) = script.binding(name, receiver) else {
                continue;
            };
            let Some(ctor) = instance
                .field(b"value")
                .filter(|n| n.ty() == b"new_expression")
                .and_then(|n| n.field(b"constructor"))
                .filter(|n| n.ty() == b"identifier")
            else {
                continue;
            };
            let class = ctor.text(src);
            if members.contains(class)
                && script
                    .scope(class, ctor.start())
                    .is_some_and(|s| s != &program)
            {
                let declaration = script.binding(class, ctor).and_then(|(decl, write)| {
                    (written.is_none() && write.is_none()).then_some(decl.start())
                });
                if let Ok(class) = std::str::from_utf8(class) {
                    sites
                        .ts_constructors
                        .insert(open, (class.to_owned(), declaration));
                }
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
    writes: HashMap<&'a [u8], Vec<Node>>,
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

    // A nested block still observes statement order. A function between
    // a use and its binding can defer it until a different invocation.
    fn capturing_function(mut node: Node, scope: &Range<usize>) -> Option<usize> {
        while let Some(parent) = node.parent() {
            if parent.start() <= scope.start && parent.end() >= scope.end {
                break;
            }
            if function_body_start(parent)
                .is_some_and(|start| start == node.start() || node.ty() == b"formal_parameters")
            {
                return Some(parent.start());
            }
            node = parent;
        }
        None
    }

    // Return the unique declaration and the last write to that binding.
    // A captured read may run after a later write, and a nested function
    // may write even when its definition is below the read.
    fn binding(&self, name: &[u8], read: Node) -> Option<(Node, Option<Node>)> {
        let pos = read.start();
        let scope = self.scope(name, pos)?;
        let mut matching = self
            .declarations
            .get(name)?
            .iter()
            .filter(|d| self.scope(name, d.start()) == Some(scope));
        let declaration = *matching.next()?;
        if matching.next().is_some() {
            return None;
        }
        if declaration.end() <= pos && !self.writes.contains_key(name) {
            return Some((declaration, None));
        }
        let reader = Self::capturing_function(read, scope);
        let hoisted = name == b"require" && Self::ambient(declaration);
        if declaration.end() > pos && reader.is_none() && !hoisted {
            return None;
        }
        let mut last: Option<Node> = None;
        for &write in self.writes.get(name).into_iter().flatten() {
            if self.scope(name, write.start()) != Some(scope) {
                continue;
            }
            let writer = Self::capturing_function(write, scope);
            if writer.is_some() && writer != reader {
                return None;
            }
            // The right side of p = p + suffix still reads the old p.
            if writer == reader
                && write.ty() == b"assignment_expression"
                && write
                    .field(b"right")
                    .is_some_and(|rhs| rhs.start() <= pos && pos < rhs.end())
            {
                continue;
            }
            // Across functions only a single initialization is stable.
            if reader.is_some()
                && (write.end() > pos
                    || last.is_some()
                    || writer.is_none() && declaration.field(b"value").is_some())
            {
                return None;
            }
            if write.start() < pos && last.is_none_or(|prev| prev.start() < write.start()) {
                last = Some(write);
            }
        }
        Some((declaration, last))
    }

    // Only a completed, standalone assignment in the same statement list
    // (or an enclosing one) is guaranteed to run before this read. A write
    // in a branch, loop or short-circuit expression cannot supply its value
    // outside that path, and must still invalidate an older value.
    fn path_value(&self, name: &[u8], read: Node) -> Option<Node> {
        let (decl, write) = self.binding(name, read)?;
        let Some(write) = write else {
            return decl.field(b"value");
        };
        if write.ty() != b"assignment_expression"
            || js_scopes::write_target(write)?.ty() != b"identifier"
            || write.start() < decl.end()
            || write.end() > read.start()
            || write.has_error()
            || Self::ambient(decl)
            || decl
                .parent()?
                .field(b"kind")
                .is_some_and(|k| k.ty() == b"const")
        {
            return None;
        }
        let mut statement = write.parent()?;
        while statement.ty() == b"parenthesized_expression" {
            statement = statement.parent()?;
        }
        if statement.ty() != b"expression_statement" {
            return None;
        }
        let mut block = statement.parent()?;
        while matches!(block.ty(), b"statement_block" | b"program") {
            if block.end() >= read.end() {
                return write.field(b"right");
            }
            block = block.parent()?;
        }
        None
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
        let Some((decl, None)) = self.binding(b"require", callee) else {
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
                if let Some(value) = self
                    .path_value(name, n)
                    .and_then(|v| self.value(src, v, budget))
                {
                    values.insert(std::str::from_utf8(name).ok()?.to_owned(), value);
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
                "mixed.ts",
                "TypeScript",
                "const value = require('dual'); async function load() { const value = await import('dual'); value.run(); }",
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
            if path == "mixed.ts" {
                let sites = cold.as_ref().unwrap();
                assert_eq!(sites.loaders.len(), 2);
                assert_eq!(sites.ts_loaders.len(), 2);
                let mut loaders = sites.ts_loaders.values();
                let first = loaders.next().unwrap();
                assert!(first.require);
                let second = loaders.next().unwrap();
                assert!(!second.require);
                let local = source.find("value = await").unwrap();
                let open = source.find("run(").unwrap() + 3;
                assert_eq!(second.bindings[0].declaration, Some(local));
                assert_eq!(sites.ts_receivers.get(&open), Some(&Some(local)));
                let binding = &first.bindings[0];
                assert_eq!(&source[binding.local.clone()], "value");
            }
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
