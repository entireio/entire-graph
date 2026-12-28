//! The modules an OCaml implementation declares and the modules it opens,
//! read from its syntax tree, so a call such as `Square.make 1`, or `make 1`
//! after `open Square`, binds to the module that is in scope.
use super::*;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

mod types;
pub(crate) use types::{interface_modules, type_sites, TypeSites};

/// What an OCaml file declares in its structures or interface signature.
#[derive(Default, Debug)]
pub(crate) struct Modules {
    /// Modules declared directly in the file, in a module structure or
    /// in a module specification's signature. A functor parameter, packed
    /// module, constrained expression or module type does not export its
    /// nested declarations to the surrounding scope.
    pub declared: Vec<Module>,
    /// Directly exported types and their enclosing module declarations,
    /// keyed by start byte. None denotes the compilation unit.
    pub type_owners: HashMap<usize, Option<usize>>,
    /// The `open` and `include` items of the file and of each declared
    /// structure. Each brings the names of its module into scope for the
    /// rest of the structure that holds it.
    pub opens: Vec<Open>,
    /// The local opens, `let open M in` and `M.( ... )`, a class's
    /// `let open M in` included.
    pub local_opens: Vec<LocalOpen>,
    /// Every `struct ... end`: its items are nearer to code inside it than
    /// a local open around it.
    pub structures: Vec<Range<usize>>,
    /// The names binding forms other than items introduce, each with the
    /// code it is in effect for.
    pub binders: Vec<Binder>,
    /// Each named member starts at its own `let` or `and`, but is visible
    /// throughout the same recursive definition, including earlier bodies.
    pub recursive_groups: HashMap<usize, Range<usize>>,
    /// A value defined inside an inline `open` is visible only through the
    /// end of the surrounding structure. Keyed by its definition's start.
    opened_values: HashMap<usize, usize>,
    /// Every first-class module unpacked with `(val e : S)`: its `val`
    /// binds no name.
    pub packed: Vec<Range<usize>>,
    /// The declared modules of each name, the `open` and `include` items
    /// of each declared module's structure (None for the file's own), and
    /// the binders of each name and those that may bind any, so no lookup
    /// reads every item of the file.
    pub named: HashMap<String, Vec<usize>>,
    pub opens_of: HashMap<Option<usize>, Vec<usize>>,
    binders_named: HashMap<String, Vec<usize>>,
    binders_any: Vec<usize>,
    /// The declared modules, the local opens' scopes and the structures,
    /// each as they nest.
    pub nested_declared: Nesting,
    pub nested_opens: Nesting,
    nested_structures: Nesting,
}

/// Ranges that nest or lie apart, as the nodes of a syntax tree do, sorted
/// by start, each with the nearest range that holds it. The innermost
/// range that holds a place is the last one that starts at or before it
/// and ends after it, found in the tree of the ranges' greatest ends; the
/// ranges that hold that one hold the place too.
#[derive(Default, Debug)]
pub(crate) struct Nesting {
    /// Each range's start and end, its index among the ranges given and
    /// the place here of the nearest range that holds it.
    ranges: Vec<(usize, usize, usize, Option<usize>)>,
    /// The greatest end of each run of ranges, the whole at 1, then each
    /// half, down to each range from `size` on.
    ends: Vec<usize>,
    size: usize,
}

impl Nesting {
    /// From each range with its index.
    fn new<'r>(ranges: impl Iterator<Item = (usize, &'r Range<usize>)>) -> Self {
        let mut ranges: Vec<_> = ranges.map(|(i, r)| (r.start, r.end, i, None)).collect();
        ranges.sort_by_key(|&(start, end, i, _)| (start, std::cmp::Reverse(end), i));
        let mut holders: Vec<usize> = Vec::new();
        for k in 0..ranges.len() {
            let end = ranges[k].1;
            while holders.last().is_some_and(|&j| ranges[j].1 < end) {
                holders.pop();
            }
            ranges[k].3 = holders.last().copied();
            holders.push(k);
        }
        let size = ranges.len().next_power_of_two();
        let mut ends = vec![0; 2 * size];
        for (k, r) in ranges.iter().enumerate() {
            ends[size + k] = r.1;
        }
        for k in (1..size).rev() {
            ends[k] = ends[2 * k].max(ends[2 * k + 1]);
        }
        Nesting { ranges, ends, size }
    }

    /// The last of the first `before` ranges that ends after `at`.
    fn last_ending_after(&self, before: usize, at: usize) -> Option<usize> {
        // From the leaf before `before`, up while a node is a left child
        // or its run ends by `at`, then down to the last leaf that does
        // not: a walk of twice the tree's height.
        if before == 0 {
            return None;
        }
        let mut k = self.size + before - 1;
        loop {
            if self.ends[k] > at {
                while k < self.size {
                    k = if self.ends[2 * k + 1] > at {
                        2 * k + 1
                    } else {
                        2 * k
                    };
                }
                return Some(k - self.size);
            }
            // The run before this node: its left sibling, or the left
            // sibling of the nearest ancestor that is a right child.
            while k % 2 == 0 {
                k /= 2;
                if k <= 1 {
                    return None;
                }
            }
            k -= 1;
        }
    }

    /// The ranges that hold `at`, the nearest first, by their index among
    /// the ranges given. None when they nest more than `limit` deep, so a
    /// deep nesting cannot make every lookup walk it.
    pub fn holding(&self, at: usize, limit: usize) -> Option<Vec<usize>> {
        let before = self.ranges.partition_point(|r| r.0 <= at);
        let mut next = self.last_ending_after(before, at);
        let mut out = Vec::new();
        while let Some(k) = next {
            if out.len() == limit {
                return None;
            }
            let (_, _, i, holder) = self.ranges[k];
            out.push(i);
            next = holder;
        }
        Some(out)
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Kind {
    /// A parameter, `let`, pattern or `for` variable.
    Value,
    /// A `let module`, `(module M : S)` pattern or functor parameter.
    Module,
}

/// A name a binding form introduces, and the code it is in effect for:
/// `let p = e1 in e2` binds in `e2`, `let rec` in both, `let module M =
/// me in e` in `e`, a parameter in the body, a match or `try` case in that
/// case, a functor parameter in the functor's body, and a `let` of the file
/// or of a structure from the end of the item to the end of the structure.
#[derive(Debug)]
pub(crate) struct Binder {
    pub kind: Kind,
    /// None for a module binder that may bind any module name: an `open`
    /// or `include` in a structure that declares no module, such as
    /// `include struct ... end`, or a local open in a pattern.
    pub name: Option<String>,
    pub scope: Range<usize>,
}

#[derive(Debug)]
pub(crate) struct Module {
    /// Empty for an anonymous structure owned by an inline include.
    pub name: String,
    /// The whole `module_definition`, the span of its symbol.
    pub range: Range<usize>,
    /// The span that owns nested declarations and opens. For type lookup
    /// each recursive member owns its own body, but the whole group's
    /// range above still determines when every name becomes visible.
    pub scope: Range<usize>,
    /// `module rec`: the name is in effect in its own body as well.
    pub recursive: bool,
    /// The start of the declared module whose structure holds this one.
    pub owner: Option<usize>,
    pub body: Body,
    /// Each explicit constraint narrows the implementation's visible exports.
    pub limits: Vec<Arc<Exports>>,
}

/// A signature filters lookup. Its declarations are never implementation targets.
#[derive(Default, Debug)]
pub(crate) struct Exports {
    pub types: std::collections::HashSet<String>,
    pub modules: HashMap<String, Arc<Exports>>,
    pub incomplete: bool,
}

fn signature(node: Node, text: impl Fn(Node) -> String + Copy, depth: usize) -> Arc<Exports> {
    let mut out = Exports::default();
    if depth < NESTING && node.ty() == b"parenthesized_module_type" {
        if let Some(inner) = node
            .children()
            .into_iter()
            .find(|n| !matches!(n.ty(), b"(" | b")" | b"comment"))
        {
            return signature(inner, text, depth + 1);
        }
    }
    if depth >= NESTING || node.ty() != b"signature" || node.has_error() {
        out.incomplete = true;
        return Arc::new(out);
    }
    for item in node.children() {
        match item.ty() {
            b"type_definition" | b"class_definition" | b"class_type_definition" => {
                for binding in item.children() {
                    if let Some(name) = binding.field(b"name") {
                        out.types.insert(text(name));
                    }
                }
            }
            b"module_definition" => {
                for binding in item
                    .children()
                    .into_iter()
                    .filter(|b| b.ty() == b"module_binding")
                {
                    if let Some(name) = binding.field(b"name") {
                        let child = binding
                            .child(b"signature")
                            .or_else(|| binding.child(b"parenthesized_module_type"))
                            .unwrap_or(binding);
                        out.modules
                            .insert(text(name), signature(child, text, depth + 1));
                    }
                }
            }
            b"include_module_type" | b"extension" | b"item_extension" => out.incomplete = true,
            _ => {}
        }
    }
    Arc::new(out)
}

/// What a module definition binds its name to.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Body {
    /// A structure or an interface specification with an explicit
    /// signature exposes its own members through `M.member`.
    Structure,
    /// `module M (X : S) = struct ... end` or `functor (X : S) -> ...`: its
    /// structure holds the members of each application.
    Functor,
    /// `module S = Square`: the module path it names.
    Alias(String),
    /// `module M = Make (X)`: the module path of the functor applied.
    Application(String),
    /// Anything else, such as a constrained expression, an unpacked
    /// first-class module or, for calls, a `module rec ... and` group member.
    Other,
}

#[derive(Debug)]
pub(crate) struct LocalOpen {
    /// The start of the expression, where its module path is looked up.
    pub start: usize,
    /// The code the opened names are in effect for.
    pub scope: Range<usize>,
    /// The module path it opens, when it opens a plain path.
    pub path: Option<String>,
}

#[derive(Debug)]
pub(crate) struct Open {
    /// The `open` or `include` item.
    pub range: Range<usize>,
    /// The end of the structure the item is in effect for.
    pub scope: usize,
    /// The module path it opens, when it opens a plain path or a functor
    /// application, whose functor path it then is.
    pub path: Option<String>,
    /// `open F (X)` or `include F (X)`: the path names a functor.
    pub applied: bool,
    pub include: bool,
    /// Anonymous structure whose members this include exports, for types only.
    pub inline: Option<usize>,
    /// The start of the declared module whose structure holds the item.
    pub owner: Option<usize>,
}

/// How deep one lookup goes: how many module paths it follows inside
/// another, so a long chain of aliases cannot exhaust the stack, and how
/// many nested ranges it walks to find those that hold a place, so a deep
/// nesting is not walked once per lookup. Beyond, it cannot tell.
pub(crate) const NESTING: usize = 64;

impl Modules {
    /// Includes in source order, without opens that only affect lexical scope.
    pub fn includes_of(&self, owner: Option<usize>) -> impl Iterator<Item = &Open> {
        self.opens_of
            .get(&owner)
            .into_iter()
            .flatten()
            .map(|&i| &self.opens[i])
            .filter(|o| o.include)
    }

    /// The last directly declared module of this name in one structure.
    pub fn child(&self, owner: Option<usize>, name: &str) -> Option<usize> {
        self.named
            .get(name)?
            .iter()
            .copied()
            .filter(|&i| self.declared[i].owner == owner)
            .max_by_key(|&i| self.declared[i].range.start)
    }

    /// All the members of a split group share the scope of its `let`.
    pub fn opened_until(&self, start: usize) -> Option<usize> {
        if self.opened_values.is_empty() {
            return None;
        }
        let item = self.recursive_groups.get(&start).map_or(start, |r| r.start);
        self.opened_values.get(&item).copied()
    }

    /// Whether a structure inside a local open whose scope starts at
    /// `after` holds code at `at`, so its items come before the open.
    /// Structures nested too deep to tell count as one.
    pub fn shielded(&self, after: usize, at: usize) -> bool {
        let Some(holders) = self.nested_structures.holding(at, NESTING) else {
            return true;
        };
        // The nearest structure that starts before the code decides: the
        // others start before it.
        (holders.into_iter().map(|i| &self.structures[i]))
            .find(|r| r.start < at)
            .is_some_and(|r| r.start >= after)
    }

    /// The binders of a kind in effect at `at` that start at or after
    /// `after` and may bind the name.
    pub fn binders<'s>(
        &'s self,
        kind: Kind,
        name: &'s str,
        after: usize,
        at: usize,
    ) -> impl Iterator<Item = &'s Binder> {
        let named = self.binders_named.get(name).into_iter().flatten();
        (self.binders_any.iter().chain(named))
            .map(|&i| &self.binders[i])
            .filter(move |b| b.kind == kind && b.scope.start >= after && b.scope.contains(&at))
    }

    /// Whether a binder other than an item or a local open, from `after`
    /// on, may bind the module name in code at `at`.
    pub fn rebound(&self, name: &str, after: usize, at: usize) -> bool {
        self.binders(Kind::Module, name, after, at).next().is_some()
    }
}

/// Both the declaration walk and the binding scan must agree on which
/// values get their own symbols. None keeps the ordinary single item.
pub(super) enum StructureItem {
    Private,
    Group(Vec<Member>),
}

pub(super) fn structure_item(n: Node, parent: Node, src: &[u8]) -> Option<StructureItem> {
    if parent.ty() != b"structure" {
        return None;
    }
    if structure_owner(parent)?.ty() == b"module_binding" {
        return recursive_members(n, src).map(StructureItem::Group);
    }
    // Packed structures and functor arguments do not declare members
    // of the enclosing module or the result of the application.
    Some(StructureItem::Private)
}

/// An inline include or open gives its bindings the surrounding lexical
/// owner. Only the include exports them. See [`Modules::opened_until`].
/// At file scope there is no module to own separate member symbols.
pub(super) fn structure_owner(mut body: Node) -> Option<Node> {
    loop {
        let owner = body.parent()?;
        match owner.ty() {
            b"parenthesized_module_expression" | b"typed_module_expression" | b"functor" => {
                body = owner;
            }
            b"include_module" | b"open_module" => {
                let outer = owner.parent()?;
                match outer.ty() {
                    b"structure" => body = outer,
                    b"compilation_unit" => return None,
                    _ => return Some(owner),
                }
            }
            _ => return Some(owner),
        }
    }
}

/// One binding in a module's `let rec ... and ...` item. The keyword is a
/// sibling of the binding in the tree, outside the binding's own span.
pub(super) struct Member {
    pub keyword: Node,
    pub binding: Node,
    pub name: Node,
}

/// Split only intact groups of simple names in a module body.
fn recursive_members(n: Node, src: &[u8]) -> Option<Vec<Member>> {
    if n.has_error() {
        return None;
    }
    let children = n.all_children();
    if !children.iter().any(|c| c.ty() == b"rec") {
        return None;
    }
    let mut keyword = Some(n);
    let mut members = Vec::new();
    for child in children {
        match child.ty() {
            b"and" => keyword = Some(child),
            b"let_binding" => {
                let name = child.field(b"pattern")?;
                if name.ty() != b"value_name" || name.text(src) == b"_" {
                    return None;
                }
                members.push(Member {
                    keyword: keyword.take()?,
                    binding: child,
                    name,
                });
            }
            _ => {}
        }
    }
    (members.len() > 1).then_some(members)
}

/// None when the tree has an error, so no module of the file is known.
pub(crate) fn read(src: &[u8], for_types: bool) -> Option<Modules> {
    let masked = module_sites::parse_text(Language::OCaml, src);
    let mut parser = Parser::new(unsafe { tree_sitter_ocaml() });
    let tree = parser.parse(&masked)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    if root.has_error() {
        return None;
    }
    let text = |n: Node| module_text(n, src);
    let mut out = declarations(root, 0, text, for_types);
    implementation_bindings(&mut out, root, src, text);
    Some(indexed(out))
}

fn module_text(node: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(node.text(src))
        .split_whitespace()
        .collect()
}

// Interface declarations use the same scope rules as structures. Their
// syntax tree includes a synthetic signature prefix, unlike symbol spans.
fn declarations(
    root: Node,
    offset: usize,
    text: impl Fn(Node) -> String + Copy,
    for_types: bool,
) -> Modules {
    // Only type lookup unwraps grouping and explicit signature constraints.
    // Calls keep the original expression and its existing resolution.
    let unpack = |mut body: Node, limits: &mut Vec<_>| {
        loop {
            if !for_types {
                break;
            }
            match body.ty() {
                b"parenthesized_module_expression" => {
                    body = body
                        .children()
                        .into_iter()
                        .find(|n| !matches!(n.ty(), b"(" | b")" | b":" | b"comment"))?;
                }
                b"typed_module_expression" => {
                    let mut parts = body
                        .children()
                        .into_iter()
                        .filter(|n| !matches!(n.ty(), b"(" | b")" | b":" | b"comment"));
                    body = parts.next()?;
                    limits.push(signature(parts.next()?, text, 0));
                }
                _ => break,
            }
        }
        Some(body)
    };
    let mut out = Modules::default();
    // Declarations: the items of the file, then of each declared structure,
    // with the index of the declared module that holds them.
    let mut items = vec![(root, None::<usize>)];
    while let Some((container, owner)) = items.pop() {
        for n in container.children() {
            // Index only direct members. A type inside a module type or a
            // functor parameter lies in the same span but is not exported.
            if for_types
                && matches!(
                    n.ty(),
                    b"type_definition"
                        | b"class_definition"
                        | b"class_type_definition"
                        | b"module_definition"
                )
            {
                out.type_owners.insert(n.start() - offset, owner);
            }
            match n.ty() {
                b"open_module" | b"include_module" => {
                    let include = n.ty() == b"include_module";
                    let mut limits = Vec::new();
                    let target = n
                        .children()
                        .into_iter()
                        .find(|c| {
                            matches!(c.ty(), b"module_path" | b"module_application")
                                || for_types
                                    && include
                                    && matches!(
                                        c.ty(),
                                        b"structure"
                                            | b"parenthesized_module_expression"
                                            | b"typed_module_expression"
                                    )
                        })
                        .and_then(|body| unpack(body, &mut limits));
                    let applied = target.is_some_and(|t| t.ty() == b"module_application");
                    let path = target.and_then(|t| match t.ty() {
                        b"module_path" => Some(text(t)),
                        b"module_application" => self::applied(t).map(text),
                        _ => None,
                    });
                    // Give an inline structure a lexical owner. Its opens stay
                    // inside, and its exports compete at the include's position.
                    let inline = target
                        .filter(|t| {
                            t.ty() == b"structure" || !limits.is_empty() && t.ty() == b"module_path"
                        })
                        .map(|body| {
                            let i = out.declared.len();
                            let scope = body.start() - offset..body.end() - offset;
                            out.declared.push(Module {
                                name: String::new(),
                                range: scope.clone(),
                                scope,
                                recursive: false,
                                owner: owner.map(|j| out.declared[j].scope.start),
                                body: if body.ty() == b"module_path" {
                                    Body::Alias(text(body))
                                } else {
                                    Body::Structure
                                },
                                limits,
                            });
                            items.push((body, Some(i)));
                            i
                        });
                    out.opens.push(Open {
                        range: n.start() - offset..n.end() - offset,
                        scope: container.end() - offset,
                        path,
                        applied,
                        include,
                        inline,
                        owner: owner.map(|i| out.declared[i].scope.start),
                    });
                }
                b"module_definition" => {
                    let recursive = n.all_children().iter().any(|c| c.ty() == b"rec");
                    let bindings: Vec<_> = n
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"module_binding")
                        .collect();
                    for &binding in &bindings {
                        let Some(name) = binding.field(b"name").map(text) else {
                            continue;
                        };
                        let mut limits = Vec::new();
                        let body = binding.field(b"body");
                        let body = if container.ty() == b"signature" {
                            binding.child(b"signature").or(body)
                        } else {
                            if for_types {
                                if let Some(spec) = binding.children().into_iter().find(|c| {
                                    body.is_none_or(|b| c.start() < b.start())
                                        && matches!(
                                            c.ty(),
                                            b"signature"
                                                | b"module_type_path"
                                                | b"parenthesized_module_type"
                                                | b"module_type_of"
                                                | b"module_type_constraint"
                                        )
                                }) {
                                    limits.push(signature(spec, text, 0));
                                }
                            }
                            body
                        }
                        .and_then(|b| unpack(b, &mut limits));
                        // `module Square = Square` names what was in scope.
                        if limits.is_empty()
                            && body.is_some_and(|b| b.ty() == b"module_path" && text(b) == name)
                        {
                            continue;
                        }
                        let functor = binding
                            .children()
                            .iter()
                            .any(|c| c.ty() == b"module_parameter")
                            || body.is_some_and(|b| b.ty() == b"functor");
                        let grouped = bindings.len() > 1;
                        let member = for_types && recursive && grouped;
                        let kind = match body {
                            Some(b)
                                if !functor
                                    && (!grouped || member)
                                    && matches!(b.ty(), b"structure" | b"signature") =>
                            {
                                Body::Structure
                            }
                            _ if grouped => Body::Other,
                            Some(_) if functor => Body::Functor,
                            Some(b) if b.ty() == b"module_path" => Body::Alias(text(b)),
                            Some(b) if b.ty() == b"module_application" => {
                                applied(b).map_or(Body::Other, |f| Body::Application(text(f)))
                            }
                            _ => Body::Other,
                        };
                        out.declared.push(Module {
                            name,
                            range: n.start() - offset..n.end() - offset,
                            scope: if member {
                                binding.start() - offset..binding.end() - offset
                            } else {
                                n.start() - offset..n.end() - offset
                            },
                            recursive,
                            owner: owner.map(|i| out.declared[i].scope.start),
                            body: kind,
                            limits,
                        });
                        // A functor's body holds its own declarations.
                        let mut body = body;
                        while let Some(b) = body.filter(|b| b.ty() == b"functor") {
                            body = b.field(b"body").and_then(|n| unpack(n, &mut Vec::new()));
                        }
                        if let Some(b) =
                            body.filter(|b| matches!(b.ty(), b"structure" | b"signature"))
                        {
                            items.push((b, Some(out.declared.len() - 1)));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn implementation_bindings(
    out: &mut Modules,
    root: Node,
    src: &[u8],
    text: impl Fn(Node) -> String + Copy,
) {
    let bound: std::collections::HashSet<usize> = out.opens.iter().map(|o| o.range.start).collect();
    let module = |out: &mut Modules, name: Option<String>, scope: Range<usize>| {
        out.binders.push(Binder {
            kind: Kind::Module,
            name,
            scope,
        })
    };
    // The packed module patterns a binding form gives a span.
    let mut spanned = std::collections::HashSet::new();
    // Each node with its parent and the item of the file or of a structure
    // that holds it: asking a node for its parent walks down from the root,
    // which a deep nesting makes costly.
    let mut stack = vec![(root, None::<Node>, root, None)];
    while let Some((n, parent, item, mut open_end)) = stack.pop() {
        // Carry the scope through parentheses, constraints and includes.
        // A nested open ends at its own enclosing structure.
        if n.ty() == b"open_module" {
            open_end = parent.map(Node::end);
        }
        if let Some(end) = open_end.filter(|_| n.ty() == b"value_definition") {
            out.opened_values.insert(n.start(), end);
        }
        let children = n.children();
        let group = |start, range| {
            out.recursive_groups.insert(start, range);
        };
        for (pattern, scope, values) in
            super::call_sites::ocaml::patterns(n, || parent, &children, src, group)
        {
            if values {
                let mut names = Vec::new();
                super::call_sites::ocaml::bind(pattern, src, scope.clone(), &mut names);
                out.binders
                    .extend(names.into_iter().map(|(name, _, _)| Binder {
                        kind: Kind::Value,
                        name: Some(String::from_utf8_lossy(name).into_owned()),
                        scope: scope.clone(),
                    }));
            }
            let mut inner = vec![pattern];
            while let Some(p) = inner.pop() {
                if p.ty() == b"package_pattern" {
                    spanned.insert(p.start());
                    let name = p.children().into_iter().find(|c| c.ty() == b"module_name");
                    module(out, name.map(text), scope.clone());
                }
                inner.extend(p.children());
            }
        }
        match n.ty() {
            b"open_module" | b"include_module"
                if !bound.contains(&n.start())
                    && !parent.is_some_and(|p| {
                        matches!(
                            p.ty(),
                            b"let_open_expression" | b"let_open_class_expression"
                        )
                    }) =>
            {
                module(out, None, n.start()..parent.map_or(n.end(), Node::end));
            }
            // A generative functor's `()` binds no name.
            b"module_parameter" => {
                let name = children.iter().find(|c| c.ty() == b"module_name");
                if let Some(&name) = name {
                    let scope = n.end()..parent.map_or(n.end(), Node::end);
                    module(out, Some(text(name)), scope);
                }
            }
            // A pattern no binding form gives a span hides its name up to
            // the end of the item that holds it.
            b"package_pattern" if !spanned.contains(&n.start()) => {
                let name = children.iter().find(|c| c.ty() == b"module_name");
                module(out, name.map(|&c| text(c)), n.start()..item.end());
            }
            b"let_open_expression" | b"let_open_class_expression" | b"local_open_expression" => {
                let open = if n.ty() == b"local_open_expression" {
                    Some(n)
                } else {
                    children.iter().copied().find(|c| c.ty() == b"open_module")
                };
                let path = open
                    .and_then(|o| o.children().into_iter().find(|c| c.ty() == b"module_path"))
                    .map(text);
                if let Some(scope) = super::call_sites::ocaml::opened_scope(n) {
                    out.local_opens.push(LocalOpen {
                        start: n.start(),
                        scope,
                        path,
                    });
                }
            }
            // `let module M = me in e` binds `M` in `e`, not in `me`.
            b"let_module_expression" => {
                if let Some(definition) = children.iter().find(|c| c.ty() == b"module_definition") {
                    let name = definition
                        .children()
                        .into_iter()
                        .find(|c| c.ty() == b"module_binding")
                        .and_then(|b| b.field(b"name"))
                        .map(text);
                    module(out, name, definition.end()..n.end());
                }
            }
            b"local_open_pattern" => module(out, None, n.start()..n.end()),
            b"structure" => out.structures.push(n.start()..n.end()),
            b"packed_module" => out.packed.push(n.start()..n.end()),
            _ => {}
        }
        let items = matches!(n.ty(), b"compilation_unit" | b"structure");
        stack.extend(
            (children.into_iter()).map(|c| (c, Some(n), if items { c } else { item }, open_end)),
        );
    }
}

fn indexed(mut out: Modules) -> Modules {
    out.opens.sort_by_key(|o| o.range.start);
    for (i, m) in out.declared.iter().enumerate() {
        if !m.name.is_empty() {
            out.named.entry(m.name.clone()).or_default().push(i);
        }
    }
    for (i, o) in out.opens.iter().enumerate() {
        out.opens_of.entry(o.owner).or_default().push(i);
    }
    for (i, b) in out.binders.iter().enumerate() {
        match &b.name {
            Some(name) => out.binders_named.entry(name.clone()).or_default().push(i),
            None => out.binders_any.push(i),
        }
    }
    // Calls still share a single span for a recursive group. Type lookup
    // indexes the individual scopes so siblings cannot see each other's items.
    let mut spans = std::collections::HashSet::new();
    let declared = out.declared.iter().enumerate();
    let declared = declared.filter(|(_, m)| spans.insert((m.scope.start, m.scope.end)));
    out.nested_declared = Nesting::new(declared.map(|(i, m)| (i, &m.scope)));
    out.nested_opens = Nesting::new(out.local_opens.iter().map(|o| &o.scope).enumerate());
    out.nested_structures = Nesting::new(out.structures.iter().enumerate());
    out
}

/// The functor of an application, `Make` in `Make (A) (B)`, when it is a
/// plain module path.
fn applied(mut n: Node) -> Option<Node> {
    while n.ty() == b"module_application" || n.ty() == b"parenthesized_module_expression" {
        n = if n.ty() == b"module_application" {
            n.field(b"functor")?
        } else {
            n.children()
                .into_iter()
                .find(|c| !matches!(c.ty(), b"(" | b")"))?
        };
    }
    (n.ty() == b"module_path").then_some(n)
}
