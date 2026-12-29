//! Rattle keeps the Rust node vocabulary. Only the extra declarations and
//! embedded terms need a second visitor. AnTT trees never become source files.
use super::*;
use std::collections::HashMap;

extern "C" {
    fn tree_sitter_antt() -> *const c_void;
}

const CONTRACT: &str = "X-ENTIRE:CONTRACT_REFERENCE";
const PROOF: &str = "X-ENTIRE:PROOF_REFERENCE";
const GHOST: &str = "X-ENTIRE:GHOST_USE";

// Match inventory routing without changing the spelling of the source path.
pub(super) fn stem(path: &str) -> Option<&str> {
    let (stem, ext) = path.rsplit_once('.')?;
    ext.eq_ignore_ascii_case("rt").then_some(stem)
}

fn line(n: Node) -> usize {
    unsafe { ts_node_start_point(n).row as usize + 1 }
}

fn spelling(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
}

fn embedded(n: Node, src: &[u8]) -> Option<&[u8]> {
    n.text(src).strip_prefix(b"{")?.strip_suffix(b"}")
}

fn extra(n: Node, src: &[u8]) -> Option<(&'static str, Node)> {
    match n.ty() {
        b"logic_clause" => Some(("logic", n.field(b"level")?)),
        b"ghost_member" | b"ghost_field" => Some(("ghost", n.field(b"name")?)),
        b"contract_clause" if n.field(b"kind")?.text(src) == b"ghost" => {
            Some(("ghost", n.field(b"name")?))
        }
        _ => None,
    }
}

// An import binds the last path component or its alias. In a from-use
// declaration the module preceding 'use' is not a local binding.
fn imports(root: Node, src: &[u8]) -> Vec<Node> {
    let mut out = Vec::new();
    for decl in root
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"use_declaration")
    {
        let mut importing = false;
        let mut name = None;
        for child in decl.all_children() {
            match child.text(src) {
                b"use" => importing = true,
                b"," => out.extend(name.take()),
                _ if importing && matches!(child.ty(), b"name" | b"qualified_name") => {
                    name = Some(child)
                }
                _ => {}
            }
        }
        out.extend(name);
    }
    out
}

fn declaration(n: Node, name: String, kind: &str, src: &[u8]) -> Entity {
    let signature = format!("{kind} {name}");
    Entity {
        name,
        kind: kind.into(),
        start_line: line(n),
        name_line: line(n),
        end_line: unsafe { ts_node_end_point(n).row as usize + 1 },
        source_start_byte: n.start(),
        source_end_byte: n.end(),
        body_hash: hash(&normalize(&spelling(n, src))),
        fingerprint: hash(&signature),
        signature,
        ..Default::default()
    }
}

// The Rattle front end skips a function body before it parses the proof.
// In that pass even braces inside AnTT comments affect the block boundary.
// Count only the comment tokens supplied by the embedded grammar.
fn unbalanced_comments(root: Node, text: &[u8]) -> bool {
    let mut stack = vec![root];
    let mut balance = 0i64;
    while let Some(node) = stack.pop() {
        if matches!(node.ty(), b"block_comment" | b"comment") {
            for byte in node.text(text) {
                match byte {
                    b'{' => balance += 1,
                    b'}' => balance -= 1,
                    _ => (),
                }
            }
        } else {
            stack.extend(node.children())
        }
    }
    balance != 0
}

// The inherited Rust grammar accepts a few forms that the Rattle parser
// rejects before type checking. Keep recovered declarations and surface
// these errors with the same diagnostic as a Tree-sitter error node.
fn syntax_error(n: Node, src: &[u8]) -> Option<&'static str> {
    let comparison = |expr: Node| {
        expr.ty() == b"binary_expression"
            && expr.field(b"operator").is_some_and(|op| {
                matches!(op.text(src), b"==" | b"!=" | b"<" | b">" | b"<=" | b">=")
            })
    };
    match n.ty() {
        b"identifier" | b"field_identifier" | b"type_identifier"
            if matches!(n.text(src), b"requires" | b"ensures" | b"ghost") =>
        {
            Some("reserved contract keyword used as a name")
        }
        b"binary_expression" if comparison(n) && n.field(b"left").is_some_and(comparison) => {
            Some("chained comparison")
        }
        b"escape_sequence"
            if !matches!(
                n.text(src).get(1),
                Some(
                    b'n' | b'r' | b't' | b'0' | b'\\' | b'\'' | b'"' | b'x' | b'u' | b'\n' | b'\r'
                )
            ) =>
        {
            Some("invalid escape sequence")
        }
        _ => None,
    }
}

// AnTT bodies are opaque to the outer parser. Check them at extraction time
// even without an owner symbol or a later relation pass. Keep the tree alive
// while collecting ghost imports and inspecting proof comments.
fn inspect_antt(
    owner: Node,
    body: Node,
    src: &[u8],
    path: &str,
    parser: &mut Option<Parser>,
    entities: &mut Vec<Entity>,
) -> Option<Diagnostic> {
    let text = embedded(body, src)?;
    let antt = parser.get_or_insert_with(|| Parser::new(unsafe { tree_sitter_antt() }));
    let Some(tree) = antt.parse(text) else {
        // A timed-out parser would resume this term on the next input.
        *parser = None;
        return Some(diagnostic(
            path,
            "E_PARSE_TIMEOUT",
            "embedded AnTT term".into(),
        ));
    };
    let root = unsafe { ts_tree_root_node(tree.0) };
    if owner.ty() == b"ghost_block" {
        for name in imports(root, text) {
            if let Some(short) = spelling(name, text).rsplit('.').next() {
                entities.push(declaration(owner, short.to_owned(), "ghost", src));
            }
        }
    }
    let reason = if owner.ty() == b"prove_expression" && unbalanced_comments(root, text) {
        "unbalanced braces in an embedded proof comment"
    } else if root.has_error() {
        "syntax error in embedded AnTT term"
    } else {
        return None;
    };
    Some(diagnostic(
        path,
        "E_PARSE_ERROR",
        format!("{reason} starting at line {}", line(body)),
    ))
}

pub(super) fn declarations(root: Node, src: &[u8], path: &str, parsed: &mut Parsed) {
    let entities = &mut parsed.entities;
    let mut stack = vec![root];
    let before = entities.len();
    let mut parser = None;
    while let Some(n) = stack.pop() {
        if n.ty() == b"token_tree" || n.ty() == b"token_tree_pattern" {
            continue;
        }
        if parsed.failures.is_empty() && !root.has_error() {
            if let Some(reason) = syntax_error(n, src) {
                parsed.failures.push(diagnostic(
                    path,
                    "E_PARSE_ERROR",
                    format!("{reason} at line {}", line(n)),
                ));
            }
        }
        if let Some((kind, name)) = extra(n, src) {
            entities.push(declaration(n, spelling(name, src), kind, src));
        }
        let children = n.children();
        for body in children
            .iter()
            .copied()
            .filter(|child| child.ty() == b"antt_text")
        {
            if let Some(error) = inspect_antt(n, body, src, path, &mut parser, entities) {
                if parsed.failures.is_empty() && !root.has_error() {
                    parsed.failures.push(error);
                }
            }
        }
        stack.extend(children.into_iter().rev());
    }
    if entities.len() != before {
        entities.sort_by_key(|e| e.source_start_byte);
    }
}

#[derive(Default)]
struct Scope<'a> {
    parent: Option<usize>,
    // None is a local binding or an ambiguous declaration. Neither can
    // fall through to a similarly named global.
    names: HashMap<String, Option<&'a Symbol>>,
    // A glob may introduce an outer name, but never overrides an explicit
    // declaration in the same scope.
    wildcard_import: bool,
    // A let binding does not shadow earlier terms in the same block.
    locals: HashMap<String, usize>,
}

impl Scope<'_> {
    fn bind_parameters(&mut self, owner: Node, generics: Option<Node>, src: &[u8]) {
        // Only direct binders shadow bare AnTT names. Lifetimes have a
        // separate spelling, and bounds and defaults refer to other names.
        let generic_names = generics
            .into_iter()
            .flat_map(Node::children)
            .filter_map(|p| match p.ty() {
                b"type_parameter" | b"const_parameter" | b"level_parameter" => {
                    p.field(b"name").map(|name| spelling(name, src))
                }
                _ => None,
            });
        let ordinary = parameter_names(owner, src).into_iter().flatten();
        self.names
            .extend(ordinary.chain(generic_names).map(|name| (name, None)));
    }

    // An item import is visible throughout its block. The embedded term
    // resolver cannot prove an imported target, so stop at its local name.
    fn bind_import(&mut self, argument: Node, src: &[u8]) {
        let mut names = HashMap::new();
        let mut globs = Vec::new();
        rust_receivers::uses(argument, src, &mut names, &mut globs);
        self.names
            .extend(names.into_keys().map(|name| (name, None)));
        self.wildcard_import |= !globs.is_empty();
    }

    fn bind_pattern(&mut self, pattern: Node, src: &[u8], start: usize) {
        let mut stack = vec![pattern];
        while let Some(node) = stack.pop() {
            match node.ty() {
                b"identifier" | b"shorthand_field_identifier" => {
                    self.locals.entry(spelling(node, src)).or_insert(start);
                }
                b"scoped_identifier" | b"scoped_type_identifier" | b"generic_type" => (),
                _ => {
                    // A constructor name and an arm guard are not bindings.
                    let ty = node.field(b"type").map(Node::start);
                    let guard = node.field(b"condition").map(Node::start);
                    stack.extend(
                        node.children().into_iter().filter(|child| {
                            Some(child.start()) != ty && Some(child.start()) != guard
                        }),
                    );
                }
            }
        }
    }
}

struct Term<'a> {
    owner: &'a Symbol,
    scope: usize,
    body: Node,
    kind: &'static str,
}

fn references(
    term: Term<'_>,
    file: &File,
    scopes: &[Scope<'_>],
    parser: &mut Parser,
    emit: &mut dyn FnMut(Relation),
) -> Result<(), Diagnostic> {
    let Some(text) = embedded(term.body, &file.content) else {
        return Ok(());
    };
    let tree = parser
        .parse(text)
        .ok_or_else(|| diagnostic(&file.path, "E_PARSE_TIMEOUT", "embedded AnTT term".into()))?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"qualified_name" | b"projection" | b"use_declaration" | b"ERROR" => continue,
            b"name" => (),
            _ => {
                let children = n.children();
                // The official grammar intentionally leaves binders and
                // fixity flat. Do not guess through a rebinding.
                if children.iter().any(|c| {
                    c.ty() == b"keyword" && matches!(c.text(text), b"let" | b"do")
                        || c.text(text) == "λ".as_bytes()
                }) {
                    continue;
                }
                stack.extend(children.into_iter().rev());
                continue;
            }
        }
        let name = spelling(n, text);
        let mut scope = Some(term.scope);
        while let Some(i) = scope {
            scope = scopes[i].parent;
            if scopes[i]
                .locals
                .get(&name)
                .is_some_and(|&at| at <= term.body.start())
            {
                break;
            }
            let Some(target) = scopes[i].names.get(&name) else {
                if scopes[i].wildcard_import {
                    break;
                }
                continue;
            };
            let Some(target) = target else { break };
            if target.id == term.owner.id {
                break;
            }
            let at = line(term.body) + line(n) - 1;
            let mut reference = |kind: &str| {
                emit(Relation {
                    from_id: term.owner.id.clone(),
                    to_id: target.id.clone(),
                    kind: kind.into(),
                    confidence: 1.0,
                    reason: "Rattle name bound in embedded AnTT".into(),
                    relation_scope: "file".into(),
                    resolution: "exact".into(),
                    target_kind: "symbol".into(),
                    evidence: vec![Evidence::new("reference", &file.path, at, at, &name)],
                    ..Default::default()
                })
            };
            reference(term.kind);
            if target.kind == "ghost" && term.kind != GHOST {
                reference(GHOST);
            }
            break;
        }
    }
    Ok(())
}

pub(super) fn plain_rust(src: &[u8]) -> Option<Tree> {
    Parser::new(unsafe { tree_sitter_rust() })
        .parse(src)
        .filter(|tree| !unsafe { ts_tree_root_node(tree.0) }.has_error())
}

// The Rust registry follows top-level, out-of-line modules. Keep only
// the string contents of their path attributes, never lookalike text in
// macros, ordinary strings, inline modules or unrelated attributes.
fn module_paths(root: Node, src: &[u8]) -> Vec<std::ops::Range<usize>> {
    let mut paths = Vec::new();
    let mut pending = None;
    for item in root.children() {
        match item.ty() {
            b"attribute_item" => {
                let Some(attr) = item.children().into_iter().find(|n| n.ty() == b"attribute")
                else {
                    continue;
                };
                if attr
                    .children()
                    .first()
                    .is_none_or(|n| n.text(src) != b"path")
                {
                    continue;
                }
                pending = attr.field(b"value").and_then(|value| {
                    let raw = value.text(src);
                    if value.ty() != b"string_literal" || !raw.ends_with(b"\"") || raw.len() < 2 {
                        return None;
                    }
                    Some(value.start() + 1..value.end() - 1)
                });
            }
            b"line_comment" | b"block_comment" => (),
            b"mod_item" if item.field(b"body").is_none() => paths.extend(pending.take()),
            _ => pending = None,
        }
    }
    paths
}

// Signature-based type resolution must see the same projection as the
// source-based passes. Swap the original strings back before returning.
struct Projection {
    module_paths: Vec<std::ops::Range<usize>>,
    content: Vec<u8>,
    signatures: Vec<(usize, String)>,
}

impl Projection {
    fn remap_modules(&mut self, source: &str, aliases: &HashMap<&str, &str>) {
        let dir = source.rsplit_once('/').map_or("", |(dir, _)| dir);
        for range in self.module_paths.drain(..) {
            let Ok(relative) = std::str::from_utf8(&self.content[range.clone()]) else {
                continue;
            };
            if stem(relative).is_none() {
                continue;
            }
            let target = crate::edges::clean_path(dir, relative);
            if let Some(alias) = aliases.get(target.as_str()) {
                // Only the two extension bytes differ, including for .RT.
                // Keep the original relative spelling and every source span.
                self.content[range.end - 2..range.end]
                    .copy_from_slice(&alias.as_bytes()[alias.len() - 2..]);
            }
        }
    }

    fn swap(&mut self, file: &mut File) {
        std::mem::swap(&mut file.content, &mut self.content);
        for (index, signature) in &mut self.signatures {
            std::mem::swap(&mut file.symbols[*index].signature, signature);
        }
    }
}

// Scope and source spans come only from syntax. The runtime resolver gets a
// byte- and line-preserving view without specification text, including text
// that resembles Rust calls. Build it on cache hits as well as cold parses.
fn project(file: &File, emit: &mut dyn FnMut(Relation)) -> Result<Projection, Diagnostic> {
    let src = &file.content;
    let tree = Parser::new(unsafe { tree_sitter_rattle() })
        .parse(src)
        .ok_or_else(|| diagnostic(&file.path, "E_PARSE_TIMEOUT", "Rattle relation tree".into()))?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if let Some(rust) = root.has_error().then(|| plain_rust(src)).flatten() {
        return Ok(Projection {
            module_paths: module_paths(unsafe { ts_tree_root_node(rust.0) }, src),
            content: src.clone(),
            signatures: Vec::new(),
        });
    }
    let mut scopes = vec![Scope::default()];
    let mut headers = Vec::new();
    let mut declarations = HashMap::<usize, Vec<_>>::new();
    for (index, symbol) in file.symbols.iter().enumerate() {
        declarations
            .entry(symbol.source_start_byte)
            .or_default()
            .push((index, symbol));
    }
    let mut stack = vec![(root, 0, None)];
    let mut terms = Vec::new();
    let mut view = src.clone();
    while let Some((n, mut scope, mut owner)) = stack.pop() {
        if n.ty() == b"use_declaration" {
            if let Some(argument) = n.field(b"argument") {
                scopes[scope].bind_import(argument, src);
            }
            continue;
        }
        let outer = scope;
        if matches!(
            n.ty(),
            b"function_item"
                | b"function_signature_item"
                | b"const_item"
                | b"static_item"
                | b"struct_item"
                | b"enum_item"
                | b"trait_item"
                | b"type_item"
                | b"ghost_member"
                | b"ghost_block"
                | b"ghost_field"
                | b"contract_clause"
        ) {
            for &(index, symbol) in declarations.get(&n.start()).into_iter().flatten() {
                if symbol.source_end_byte != n.end() {
                    continue;
                }
                if matches!(n.ty(), b"function_item" | b"function_signature_item") {
                    headers.push((index, n));
                }
                scopes[scope]
                    .names
                    .entry(symbol.name.clone())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(symbol));
                if n.ty() != b"contract_clause" {
                    owner = Some(symbol)
                }
            }
        }
        let generics = n.field(b"type_parameters");
        if generics.is_some()
            || matches!(
                n.ty(),
                b"function_item"
                    | b"function_signature_item"
                    | b"mod_item"
                    | b"declaration_list"
                    | b"field_declaration_list"
                    | b"block"
                    | b"closure_expression"
                    | b"for_expression"
                    | b"match_arm"
                    | b"if_expression"
                    | b"while_expression"
            )
        {
            let parent = if n.ty() == b"mod_item" {
                None
            } else {
                Some(scope)
            };
            let mut nested = Scope {
                parent,
                ..Default::default()
            };
            if matches!(
                n.ty(),
                b"function_item" | b"function_signature_item" | b"closure_expression"
            ) {
                nested.names.insert("result".into(), None);
            }
            nested.bind_parameters(n, generics, src);
            scope = scopes.len();
            scopes.push(nested);
        }
        // Conditions share their scope with the successful branch. A loop
        // binding starts after the iterator, and an arm includes its guard.
        let visible = match n.ty() {
            b"let_declaration" | b"let_condition" => Some(n.end()),
            b"for_expression" => n.field(b"body").map(Node::start),
            b"match_arm" => Some(n.start()),
            _ => None,
        };
        if let Some(start) = visible {
            if let Some(pattern) = n.field(b"pattern") {
                scopes[scope].bind_pattern(pattern, src, start);
            }
        }
        let kind = match n.ty() {
            b"contract_clause" if n.field(b"kind").is_some_and(|k| k.text(src) == b"ghost") => {
                GHOST
            }
            b"contract_clause" => CONTRACT,
            b"prove_expression" => PROOF,
            b"ghost_member" | b"ghost_block" | b"ghost_field" => GHOST,
            _ => {
                stack.extend(n.children().into_iter().rev().map(|child| {
                    let branch = if child.ty() == b"else_clause" {
                        outer
                    } else {
                        scope
                    };
                    (child, branch, owner)
                }));
                continue;
            }
        };
        if let Some(owner) = owner {
            for body in n.children().into_iter().filter(|b| b.ty() == b"antt_text") {
                terms.push(Term {
                    owner,
                    scope,
                    body,
                    kind,
                });
            }
        }
        dialect::blank(&mut view[n.start()..n.end()]);
    }
    if !terms.is_empty() {
        let mut parser = Parser::new(unsafe { tree_sitter_antt() });
        for term in terms {
            references(term, file, &scopes, &mut parser, emit)?;
        }
    }
    let signatures = headers
        .into_iter()
        .filter_map(|(index, node)| {
            let header = node.start()..node.header_end(src);
            (src[header.clone()] != view[header]).then(|| (index, node.signature(&view)))
        })
        .collect();
    Ok(Projection {
        module_paths: module_paths(root, src),
        content: view,
        signatures,
    })
}

// Keep the Rust lookup view private to resolution. Every output channel
// (including both call and declaration SCIP frames) uses source paths.
pub(crate) fn resolve(
    inv: &mut Inventory,
    emit: &mut dyn FnMut(Relation),
    sites: Option<&crate::edges::scip::Sink<'_>>,
) {
    use crate::edges::scip::{Frame, Sink};
    let runtime = Runtime::prepare(inv, emit);
    let forward = |frame: Frame<'_>| {
        if let Some(sink) = sites {
            let file_path = runtime
                .originals
                .get(frame.file_path)
                .map_or(frame.file_path, String::as_str);
            sink(frame.with_path(file_path));
        }
    };
    crate::resolve_runtime(
        inv,
        &mut |mut relation| {
            for site in &mut relation.evidence {
                runtime.restore(&mut site.file_path);
            }
            emit(relation)
        },
        sites.map(|_| &forward as &Sink<'_>),
    );
    runtime.finish(inv);
}

// Rust's module index uses .rs paths. Keep compound IDs unchanged, translating
// only the private lookup paths, and never shadow a real sibling .rs file.
struct Runtime {
    files: Vec<(usize, String, Projection)>,
    originals: HashMap<String, String>,
}

impl Runtime {
    fn prepare(inv: &mut Inventory, emit: &mut dyn FnMut(Relation)) -> Self {
        let mut runtime = Self {
            files: Vec::new(),
            originals: HashMap::new(),
        };
        // Reserve each lookup name once. Real Rust files, skipped files and
        // competing Rattle spellings prevent an alias in either direction.
        let mut candidates = HashMap::new();
        for (index, f) in inv.files.iter().enumerate() {
            if f.path.ends_with(".rs") {
                candidates.insert(f.path.clone(), None);
                continue;
            }
            let Some(stem) = stem(&f.path) else {
                continue;
            };
            let candidate = candidates
                .entry(format!("{stem}.rs"))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(index));
            if f.language != "Rattle" || f.skip {
                *candidate = None;
                continue;
            }
            match project(f, emit) {
                Ok(view) => runtime.files.push((index, f.path.clone(), view)),
                Err(d) => {
                    *candidate = None;
                    inv.failures.push(d);
                }
            }
        }

        // Finalize all aliases before following explicit paths so declaration
        // order and failed projections cannot change which files are visible.
        for (alias, index) in candidates {
            if let Some(index) = index {
                let original = std::mem::replace(&mut inv.files[index].path, alias.clone());
                runtime.originals.insert(alias, original);
            }
        }
        let aliases = runtime
            .originals
            .iter()
            .map(|(alias, original)| (original.as_str(), alias.as_str()))
            .collect();
        for (index, original, view) in &mut runtime.files {
            let f = &mut inv.files[*index];
            view.remap_modules(original, &aliases);
            view.swap(f);
            language(f, "Rust");
        }
        runtime
    }
    fn restore(&self, path: &mut String) {
        if let Some(original) = self.originals.get(path) {
            path.clone_from(original);
        }
    }
    fn finish(mut self, inv: &mut Inventory) {
        for d in &mut inv.failures {
            self.restore(&mut d.file_path);
        }
        for (index, path, mut view) in self.files.drain(..) {
            let f = &mut inv.files[index];
            f.path = path;
            view.swap(f);
            language(f, "Rattle");
        }
    }
}

fn language(f: &mut File, name: &str) {
    name.clone_into(&mut f.language);
    let path = SharedText::from(f.path.as_str());
    let language = SharedText::from(name);
    for s in &mut f.symbols {
        s.file_path = path.clone();
        if !matches!(s.kind.as_str(), "ghost" | "logic") {
            s.language = language.clone();
        }
    }
}

// Match only the written callee token. A caller may invoke several targets
// on one line and the start of a method call can be its receiver's start.
#[cfg(test)]
fn callee_range(call: Node) -> Option<[usize; 4]> {
    let mut name = call.field(b"function")?;
    loop {
        name = match name.ty() {
            b"generic_function" => name.field(b"function")?,
            b"field_expression" => name.field(b"field")?,
            b"scoped_identifier" => name.field(b"name")?,
            b"identifier" | b"field_identifier" => break,
            _ => return None,
        };
    }
    let start = unsafe { ts_node_start_point(name) };
    let end = unsafe { ts_node_end_point(name) };
    Some([
        start.row as usize,
        start.column as usize,
        end.row as usize,
        end.column as usize,
    ])
}

#[cfg(test)]
fn call_targets(
    inv: &mut Inventory,
) -> std::collections::BTreeMap<(String, [usize; 4]), std::collections::BTreeSet<String>> {
    let targets = std::cell::RefCell::new(std::collections::BTreeMap::new());
    crate::resolve_with_sites(
        inv,
        |_| {},
        Some(&|frame| {
            if matches!(frame.kind, "CALLS" | "CONSTRUCTS") {
                for range in frame.sites {
                    targets
                        .borrow_mut()
                        .entry((frame.file_path.to_owned(), range))
                        .or_insert_with(std::collections::BTreeSet::new)
                        .insert(frame.to_id.to_owned());
                }
            }
        }),
    );
    targets.into_inner()
}

// Record coordinates for manual inspection, never source text. Rank by a
// seeded digest so the sample is independent of filesystem traversal order.
#[cfg(test)]
#[test]
#[ignore = "manual binding audit with RATTLE_CHECKOUT"]
fn audit_library_bindings() {
    use std::collections::BTreeMap;
    let root = std::path::PathBuf::from(std::env::var_os("RATTLE_CHECKOUT").unwrap());
    let list = std::process::Command::new("git")
        .current_dir(&root)
        .args(["ls-files", "-z", "rattle/library/*.rt"])
        .output()
        .unwrap();
    assert!(list.status.success());
    let mut inv = Inventory {
        key: "library".into(),
        full: true,
        ..Default::default()
    };
    let mut sample = BTreeMap::new();
    for path in std::str::from_utf8(&list.stdout)
        .unwrap()
        .split_terminator('\0')
    {
        let src = std::fs::read(root.join(path)).unwrap();
        let tree = Parser::new(unsafe { tree_sitter_rattle() })
            .parse(&src)
            .unwrap();
        let mut stack = vec![unsafe { ts_tree_root_node(tree.0) }];
        while let Some(n) = stack.pop() {
            if n.ty() == b"call_expression" {
                let key = hash(&format!("3722:{path}:{}", n.start()));
                sample.insert(key, (inv.files.len(), n.start(), line(n), callee_range(n)));
                if sample.len() > 200 {
                    sample.pop_last();
                }
            }
            stack.extend(n.children());
        }
        inv.files.push(File {
            path: path.into(),
            language: "Rattle".into(),
            id: format!("library:file:{path}"),
            content: src,
            ..Default::default()
        });
    }
    assert_eq!(sample.len(), 200);
    crate::populate_for_provider(&mut inv, 2, false, true);
    let targets = call_targets(&mut inv);
    let mut rows = vec![];
    for (i, pos, line, range) in sample.into_values() {
        let path = &inv.files[i].path;
        let matched = range.and_then(|span| targets.get(&(path.clone(), span)));
        rows.push((path, line, pos, range, matched));
    }
    rows.sort();
    for row in rows {
        println!("site {}", serde_json::to_string(&row).unwrap());
    }
}

#[test]
fn rattle_module_attributes_only_change_in_the_private_view() {
    let source = r##"#[path = "impls.rt"]
fn ordinary() { let _ = "impls.rt"; }
#[path = "impls.rt"]
mod inline {}
example! { #[path = "impls.rt"] mod inner; }
#[path = "./impls.rt"]
#[allow(dead_code)]
pub mod api;"##;
    let tree = Parser::new(unsafe { tree_sitter_rattle() })
        .parse(source.as_bytes())
        .unwrap();
    let root = unsafe { ts_tree_root_node(tree.0) };
    assert!(!root.has_error());
    let mut view = Projection {
        module_paths: module_paths(root, source.as_bytes()),
        content: source.into(),
        signatures: vec![],
    };
    view.remap_modules(
        "src/lib.rt",
        &HashMap::from([("src/impls.rt", "src/impls.rs")]),
    );
    assert_eq!(
        view.content,
        source.replace("./impls.rt", "./impls.rs").as_bytes()
    );
}

#[test]
fn rattle_scip_distinguishes_calls_in_one_caller() {
    let src = b"fn a() {} fn b() {} fn run() { a(); b(); a(); }";
    let mut inv = Inventory {
        full: true,
        key: "repo".into(),
        files: vec![File {
            path: "lib.rt".into(),
            language: "Rattle".into(),
            id: "repo:file:lib.rt".into(),
            content: src.to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate_for_provider(&mut inv, 1, false, true);
    let targets = call_targets(&mut inv);
    assert_eq!(targets.len(), 3, "{targets:?}");
    let tree = Parser::new(unsafe { tree_sitter_rattle() })
        .parse(src)
        .unwrap();
    let mut stack = vec![unsafe { ts_tree_root_node(tree.0) }];
    let mut checked = 0;
    while let Some(n) = stack.pop() {
        if n.ty() == b"call_expression" {
            let range = callee_range(n).unwrap();
            let ids = &targets[&("lib.rt".into(), range)];
            assert_eq!(ids.len(), 1);
            let name = spelling(n.field(b"function").unwrap(), src);
            assert!(ids.iter().all(|id| id.ends_with(&format!(":{name}"))));
            checked += 1;
        }
        stack.extend(n.children());
    }
    assert_eq!(checked, 3);
}
