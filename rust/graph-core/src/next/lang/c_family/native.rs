//! Calls and visible bindings from the C++ tree and Objective-C blocks.
//! All offsets refer to the original .mm file, including sites nested in sends.
use super::*;
use std::ops::Range;

#[derive(PartialEq, Eq)]
enum BindingScope {
    Instance,
    Local,
    StaticLocal,
    Prototype(usize),
    // A conflicting block import still hides earlier imports of the name.
    Import(Option<String>),
    Qualifier(String),
    // The declaring block, shared by its types but private to this scope.
    BlockType(String),
}

struct Binding {
    name: String,
    ty: Option<String>,
    visible: Range<usize>,
    // The class or namespace around the declaring block. A local class
    // inside that block introduces a nearer lookup scope.
    declared_in: String,
    scope: BindingScope,
}

// A type or namespace is significant even when it has no matching member:
// it hides the same name in an outer scope. A field with no known type
// likewise hides a file-level object or function.
#[derive(Default)]
struct Names {
    // Fields can be read long after their declaration. Reopening a
    // namespace keeps the introduction point of its original name.
    scopes: HashMap<String, usize>,
    aliases: HashMap<String, (usize, String)>,
    base_aliases: HashMap<String, String>,
    // Possible declaration scopes by the name used in an out-of-line
    // definition. A definition does not introduce a second class.
    header_owners: HashMap<String, HashSet<String>>,
    // Only a member body can see types declared later in the class.
    member_body: Range<usize>,
    // File-scope static declarations confer linkage only on redeclarations
    // of the same function. Keep overloads separate from name lookup.
    internal: HashMap<String, Vec<Option<Parameters>>>,
    values: Vec<Binding>,
}

fn qualified(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

// Each inline marker belongs to the following component, including in
// a nested definition such as namespace A::inline B.
fn namespace_parts(n: Node, src: &[u8]) -> Vec<(&str, bool)> {
    if n.field(b"name").is_none() {
        return vec![("<anonymous>", false)];
    }
    let mut parts = Vec::new();
    let mut tokens = n.all_children();
    tokens.reverse();
    let mut inline = false;
    while let Some(token) = tokens.pop() {
        match token.ty() {
            b"nested_namespace_specifier" => tokens.extend(token.all_children().into_iter().rev()),
            b"inline" => inline = true,
            b"namespace_identifier" => {
                parts.push((text(token, src), inline));
                inline = false;
            }
            _ => {}
        }
    }
    parts
}

impl Names {
    fn alias(&self, path: &str, at: usize) -> Option<&str> {
        let (start, target) = self.aliases.get(path)?;
        (*start <= at).then_some(target)
    }

    fn owner(&self, scope: &str, name: &str, at: usize, facts: &Facts) -> Option<String> {
        self.qualified_owner(scope, name, at, &self.values, facts)
    }

    fn qualified_owner(
        &self,
        scope: &str,
        name: &str,
        at: usize,
        locals: &[Binding],
        facts: &Facts,
    ) -> Option<String> {
        // The empty prefix of ::f names the global namespace.
        if name.is_empty() {
            return Some(String::new());
        }
        let component = |scope: &str, part: &str, pos: usize, anchored: bool| {
            let (origin, bound) = facts.lookup_name(
                part,
                scope,
                pos,
                anchored,
                LookupKind::Qualifier(self.header_owners.get(part)),
                |parent, bound| {
                    let path = qualified(parent, part);
                    let start = facts
                        .types
                        .get(parent)
                        .and_then(|types| types.get(part))
                        .or_else(|| self.scopes.get(&path));
                    if start.is_some_and(|&start| {
                        start <= bound
                            || (self.member_body.contains(&bound)
                                && facts.fields.contains_key(parent))
                    }) || self.alias(&path, bound).is_some()
                    {
                        Declaration::Visible
                    } else {
                        Declaration::Missing
                    }
                },
            )?;
            let path = qualified(origin, part);
            Some(self.alias(&path, bound).map(str::to_owned).unwrap_or(path))
        };

        // Only the first component of a relative name searches outwards.
        // A block using-declaration binds it at the import, just like a
        // namespace using-declaration in Facts::lookup.
        let anchored = name.starts_with("::");
        let mut parts = name.trim_start_matches("::").split("::");
        let first = parts.next()?;
        let mut path = if anchored {
            component("", first, at, true)?
        } else if let Some(local) = locals.iter().rev().find(|v| {
            v.name == first
                && v.visible.contains(&at)
                && matches!(
                    v.scope,
                    BindingScope::Qualifier(_)
                        | BindingScope::BlockType(_)
                        | BindingScope::Import(_)
                )
        }) {
            match &local.scope {
                BindingScope::Qualifier(target) => target.clone(),
                // Inside a local class, search its members and bases before
                // the block that introduced the type.
                BindingScope::BlockType(block) => {
                    if enclosing_scopes(scope).any(|s| s == block) {
                        component(scope, first, at, false)?
                    } else {
                        qualified(block, first)
                    }
                }
                BindingScope::Import(Some(owner)) => {
                    component(owner, first, local.visible.start.checked_sub(1)?, true)?
                }
                _ => return None,
            }
        } else {
            component(scope, first, at, false)?
        };
        for part in parts {
            path = component(&path, part, at, true)?;
        }
        Some(path)
    }

    fn namespace_alias(
        &mut self,
        n: Node,
        src: &[u8],
        scope: &str,
        block_end: Option<usize>,
        facts: &Facts,
    ) {
        let Some(id) = n.field(b"name") else { return };
        let Some(target) = n.children().into_iter().find(|c| {
            c.start() >= id.end()
                && matches!(
                    c.ty(),
                    b"namespace_identifier" | b"nested_namespace_specifier"
                )
        }) else {
            return;
        };
        let mut path = String::new();
        let mut pending = vec![target];
        while let Some(part) = pending.pop() {
            match part.ty() {
                b"namespace_identifier" | b"::" => path.push_str(text(part, src)),
                b"nested_namespace_specifier" => {
                    pending.extend(part.all_children().into_iter().rev())
                }
                b"comment" => {}
                _ => return,
            }
        }
        // Bind once, before introducing the alias. A later namespace of
        // the same name cannot change its target. An unknown target still
        // hides any outer namespace with the alias's name.
        let name = text(id, src);
        let owner = self
            .owner(scope, &path, n.start(), facts)
            .filter(|path| self.scopes.contains_key(path))
            .unwrap_or_else(|| format!("<namespace@{}>", n.start()));
        if let Some(end) = block_end {
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: n.end()..end,
                declared_in: scope.to_owned(),
                scope: BindingScope::Qualifier(owner),
            });
        } else {
            self.aliases
                .insert(qualified(scope, name), (n.end(), owner));
        }
    }

    fn import(
        &mut self,
        n: Node,
        src: &[u8],
        scope: &str,
        block_end: Option<usize>,
        facts: &mut Facts,
    ) {
        // A class-scope using-declaration participates in member lookup.
        // A block binding would bypass a member of the derived class.
        if block_end.is_some()
            && n.parent()
                .is_some_and(|p| p.ty() == b"field_declaration_list")
        {
            return;
        }
        let parts = n.all_children();
        if parts.iter().any(|c| c.ty() == b"enum") {
            return;
        }
        if parts.iter().any(|c| c.ty() == b"namespace") {
            // Resolve the namespace (including aliases) now, not a fixed
            // list of its names. An unknown namespace can hide outer calls.
            let owner = parts.into_iter().find_map(|id| {
                let path = match id.ty() {
                    b"identifier" => text(id, src).to_owned(),
                    b"qualified_identifier" => {
                        let (name, prefix) = qualified_name(id, src)?;
                        format!("{prefix}::{}", text(name, src))
                    }
                    _ => return None,
                };
                self.owner(scope, &path, n.start(), facts)
                    .filter(|owner| self.scopes.contains_key(owner))
            });
            facts
                .directives
                .entry(scope.into())
                .or_default()
                .push(UsingDirective {
                    owner,
                    start: n.end(),
                    block_end,
                });
            return;
        }
        let Some((id, path)) = parts
            .into_iter()
            .find(|c| c.ty() == b"qualified_identifier")
            .and_then(|c| qualified_name(c, src))
            .filter(|(id, _)| matches!(id.ty(), b"type_identifier" | b"identifier"))
        else {
            return;
        };
        let name = text(id, src);
        let owner = self.owner(scope, &path, n.start(), facts);
        if let Some(end) = block_end {
            let mut binding = BindingScope::Import(owner);
            // Imports in one block can form an overload set. Keep the
            // shadowing name without selecting a target by source order.
            if self.values.iter().rev().any(|v| {
                v.name == name
                    && v.visible.end == end
                    && matches!(
                        v.scope,
                        BindingScope::Import(_)
                            | BindingScope::Prototype(_)
                            | BindingScope::Local
                            | BindingScope::StaticLocal
                    )
                    && v.scope != binding
            }) {
                binding = BindingScope::Import(None);
            }
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: n.end()..end,
                declared_in: scope.to_owned(),
                scope: binding,
            });
        } else {
            facts
                .imports
                .entry(name.into())
                .or_default()
                .push(UsingDeclaration {
                    scope: scope.into(),
                    owner: owner.unwrap_or_else(|| format!("<namespace@{}>", n.start())),
                    start: n.end(),
                });
        }
    }

    fn internal_linkage(&self, name: &str, parameters: Option<&Parameters>) -> bool {
        self.internal.get(name).is_some_and(|declarations| {
            declarations.iter().any(|prior| {
                // An unknown signature cannot prove a distinct overload.
                prior.is_none() || parameters.is_none() || prior.as_ref() == parameters
            })
        })
    }

    fn declare_function(
        &mut self,
        scope: &str,
        block_end: Option<usize>,
        name: String,
        mut decl: Prototype,
        facts: &mut Facts,
    ) {
        let Some(end) = block_end else {
            if scope.is_empty() && !decl.external {
                self.internal
                    .entry(name.clone())
                    .or_default()
                    .push(decl.parameters.clone());
            }
            decl.external &= scope.is_empty();
            facts
                .prototypes
                .entry(scope.to_owned())
                .or_default()
                .entry(name)
                .and_modify(|old| old.merge(&decl))
                .or_insert(decl);
            return;
        };

        // A block declaration names a free function in the nearest namespace,
        // even when the containing function is a method.
        let namespace = enclosing_scopes(scope)
            .find(|s| self.scopes.contains_key(*s) && !facts.fields.contains_key(*s))
            .unwrap_or_default();
        decl.external &=
            namespace.is_empty() && !self.internal_linkage(&name, decl.parameters.as_ref());

        // Merge into the new entry only. Earlier calls must keep the set of
        // declarations that was visible at their own point of use.
        if let Some(previous) = self
            .values
            .iter()
            .rev()
            .find(|v| v.name == name && v.visible.end == end && v.declared_in == scope)
        {
            match previous.scope {
                BindingScope::Prototype(i) => decl.merge(&facts.block_prototypes[i].1),
                _ => decl.parameters = None,
            }
        }
        self.values.push(Binding {
            name,
            ty: None,
            visible: decl.start..end,
            declared_in: scope.to_owned(),
            scope: BindingScope::Prototype(facts.block_prototypes.len()),
        });
        facts.block_prototypes.push((namespace.to_owned(), decl));
    }

    // Return the private owner, if any, for walking the type's body.
    fn declare_type(
        &mut self,
        n: Node,
        src: &[u8],
        scope: &str,
        global: bool,
        facts: &mut Facts,
    ) -> Option<String> {
        let parent = n.parent()?;
        let alias = matches!(n.ty(), b"alias_declaration" | b"type_definition");
        // An elaborated type in e.g. 'struct Item *p' can refer to an
        // existing tag. Only a definition or standalone declaration
        // establishes a new tag here.
        if !alias && n.field(b"body").is_none() && parent.field(b"declarator").is_some() {
            return None;
        }
        let id = if n.ty() == b"type_definition" {
            n.field(b"declarator")
        } else {
            n.field(b"name")
        };
        let id = id.filter(|id| matches!(id.ty(), b"type_identifier" | b"identifier"))?;
        let name = text(id, src);
        if global && n.ty() == b"alias_declaration" && !n.has_error() {
            let base = n
                .field(b"type")
                .filter(|target| target.field(b"declarator").is_none())
                .and_then(|target| declared_type(target, src))
                .and_then(|ty| self.owner(scope, ty, n.start(), facts))
                .filter(|owner| facts.fields.contains_key(owner));
            if let Some(base) = base {
                self.base_aliases.insert(qualified(scope, name), base);
            }
        }
        // In 'struct Item {} value;' the declaration ends before the
        // block which owns the type. Class members see the whole class.
        let container = match parent.ty() {
            b"declaration" | b"field_declaration" | b"type_definition" => parent.parent(),
            _ => Some(parent),
        };
        let block = container.filter(|b| !global && b.ty() != b"field_declaration_list");
        let private = block.map(|block| {
            // Carry enclosing block types into local classes, including
            // their fields. The class scope already includes its own parents.
            let outer = self
                .values
                .iter()
                .rev()
                .find_map(|v| match &v.scope {
                    BindingScope::BlockType(path) if v.visible.contains(&block.start()) => {
                        Some(path.as_str())
                    }
                    _ => None,
                })
                .filter(|path| enclosing_scopes(path).any(|s| s == scope))
                .unwrap_or(scope);
            let path = qualified(outer, &format!("<block@{}>", block.start()));
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: id.end()..block.end(),
                declared_in: scope.to_owned(),
                scope: BindingScope::BlockType(path.clone()),
            });
            path
        });
        facts
            .types
            .entry(private.as_deref().unwrap_or(scope).into())
            .or_default()
            .entry(name.into())
            .or_insert(id.end());
        private.map(|path| qualified(&path, name))
    }

    // An out-of-line definition can be the only evidence of a header
    // declaration. Check namespace bodies (including reopenings), never
    // local classes or function bodies. Preserve the point of declaration
    // for types defined in this file.
    fn note_header_owners(&mut self, root: Node, src: &[u8]) {
        let mut pending = vec![(String::new(), root)];
        let mut declared = HashSet::new();
        while let Some((scope, body)) = pending.pop() {
            for item in body.children() {
                if item.ty() == b"namespace_definition" {
                    if let Some(body) = item.field(b"body") {
                        let child = namespace_parts(item, src)
                            .into_iter()
                            .fold(scope.clone(), |parent, (name, _)| qualified(&parent, name));
                        declared.insert(child.clone());
                        pending.push((child, body));
                    }
                } else if item.ty() == b"function_definition" {
                    let Some((name, true)) = item
                        .field(b"declarator")
                        .filter(|d| !d.has_error())
                        .and_then(|d| binding(d, src, false))
                    else {
                        continue;
                    };
                    if let Some((owner, _)) = name.rsplit_once("::") {
                        let (parent, name) = owner.rsplit_once("::").map_or_else(
                            || (scope.clone(), owner),
                            |(p, n)| (qualified(&scope, p), n),
                        );
                        self.header_owners
                            .entry(name.into())
                            .or_default()
                            .insert(parent);
                    }
                } else if let Some(id) = item
                    .field(b"name")
                    .or_else(|| item.field(b"type")?.field(b"name"))
                {
                    declared.insert(qualified(&scope, text(id, src)));
                }
            }
        }
        for (name, parents) in &mut self.header_owners {
            parents.retain(|scope| !declared.contains(&qualified(scope, name)));
        }
    }

    fn enter(&mut self, scope: &str, n: Node, src: &[u8], facts: &mut Facts) {
        self.scopes.entry(scope.to_owned()).or_insert(n.start());
        // Member bodies see all fields and nested types. Keep each type's
        // declaration position for parameters and earlier field declarations.
        let Some(body) = n
            .field(b"body")
            .filter(|b| b.ty() == b"field_declaration_list")
        else {
            return;
        };
        if let Some(clause) = n
            .children()
            .into_iter()
            .find(|c| c.ty() == b"base_class_clause")
        {
            // A base must already be defined. Follow a simple local alias
            // for type lookup only. It cannot justify a free function call.
            let mut types = clause
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"access_specifier" | b"comment"));
            let parent = scope.rsplit_once("::").map_or("", |p| p.0);
            let base = types
                .next()
                .filter(|t| matches!(t.ty(), b"type_identifier" | b"qualified_identifier"))
                .filter(|_| types.next().is_none() && !clause.has_error())
                .and_then(|t| self.owner(parent, text(t, src), t.start(), facts))
                .map(|name| {
                    if facts.fields.contains_key(&name) {
                        Base::Direct(name)
                    } else if let Some(class) = self.base_aliases.get(&name) {
                        Base::Alias(class.clone())
                    } else {
                        Base::Unknown
                    }
                })
                .unwrap_or(Base::Unknown);
            facts.bases.insert(scope.to_owned(), base);
        }
        let mut fields = HashMap::new();
        for field in body.children() {
            let ty = if field.ty() == b"field_declaration" {
                field.field(b"type").unwrap_or(field)
            } else {
                field
            };
            if matches!(
                ty.ty(),
                b"class_specifier"
                    | b"struct_specifier"
                    | b"union_specifier"
                    | b"enum_specifier"
                    | b"alias_declaration"
                    | b"type_definition"
            ) {
                self.declare_type(ty, src, scope, false, facts);
            }
            if field.ty() != b"field_declaration" {
                continue;
            }
            let is_static = has_static_specifier(field, src);
            for d in declarators(field) {
                if let Some((name, false)) = binding(d, src, false) {
                    let ty = declared_type(field, src).map(|ty| (ty.to_owned(), field.start()));
                    fields.insert(name, Field { ty, is_static });
                }
            }
        }
        facts.fields.insert(scope.to_owned(), fields);
    }
}

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum Base {
    Direct(String),
    Alias(String),
    Unknown,
}

impl Base {
    fn scope(&self, kind: LookupKind<'_>) -> Option<&str> {
        match self {
            Self::Direct(name) => Some(name),
            Self::Alias(name) if matches!(kind, LookupKind::Qualifier(_)) => Some(name),
            _ => None,
        }
    }
}

impl Prototype {
    fn merge(&mut self, other: &Self) {
        self.external &= other.external;
        if self.parameters != other.parameters {
            self.parameters = None;
        }
    }
}

/// A conservative equality check for pairing a declaration with a
/// definition. Parameter names and default values can differ. A complex
/// declarator we cannot compare does not license a match by spelling.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Parameters {
    types: Vec<String>,
    qualifiers: Vec<String>,
}

fn parameters(mut d: Node, src: &[u8]) -> Option<Parameters> {
    while d.ty() != b"function_declarator" {
        d = d.field(b"declarator")?;
    }
    let list = d.field(b"parameters")?;
    if list.has_error() {
        return None;
    }
    let mut types = Vec::new();
    for p in list.all_children() {
        match p.ty() {
            b"(" | b")" | b"comment" | b"," => continue,
            b"parameter_declaration" | b"optional_parameter_declaration" => {}
            _ => return None,
        }
        let mut parts = vec![text(p.field(b"type")?, src)];
        parts.extend(
            p.children()
                .into_iter()
                .filter(|n| n.ty() == b"type_qualifier")
                .map(|n| text(n, src)),
        );
        let mut declarator = p.field(b"declarator");
        while let Some(n) = declarator {
            match n.ty() {
                b"identifier" => break,
                b"pointer_declarator"
                | b"abstract_pointer_declarator"
                | b"reference_declarator"
                | b"abstract_reference_declarator" => {}
                _ => return None,
            }
            parts.extend(
                n.all_children()
                    .into_iter()
                    .filter(|t| matches!(t.ty(), b"*" | b"&" | b"&&" | b"type_qualifier"))
                    .map(|t| text(t, src)),
            );
            declarator = n.field(b"declarator").or_else(|| {
                n.children()
                    .into_iter()
                    .find(|c| c.ty().ends_with(b"declarator"))
            });
        }
        if parts != ["void"] {
            types.push(parts.join(" "));
        }
    }
    let qualifiers = d
        .children()
        .into_iter()
        .filter(|n| matches!(n.ty(), b"type_qualifier" | b"ref_qualifier"))
        .map(|n| text(n, src).into())
        .collect();
    Some(Parameters { types, qualifiers })
}

fn declared_type(n: Node, src: &[u8]) -> Option<&str> {
    n.field(b"type")
        .filter(|c| {
            !c.has_error() && matches!(c.ty(), b"type_identifier" | b"qualified_identifier")
        })
        .map(|c| text(c, src))
}

impl Facts {
    pub(crate) fn namespace_scopes<'a>(&'a self, scope: &'a str) -> impl Iterator<Item = &'a str> {
        std::iter::successors(Some(scope), |s| self.anonymous.get(*s).map(String::as_str))
    }

    fn inline_scopes<'a>(&'a self, scope: &'a str) -> impl Iterator<Item = &'a str> {
        let mut first = Some(scope);
        let mut pending = Vec::new();
        std::iter::from_fn(move || {
            let next = first.take().or_else(|| pending.pop())?;
            if let Some(children) = self.inline_namespaces.get(next) {
                pending.extend(children.iter().map(String::as_str));
            }
            Some(next)
        })
    }

    fn bind_namespace_value(
        &mut self,
        scope: &str,
        name: String,
        start: usize,
        ty: Option<String>,
    ) {
        self.namespace_values
            .entry(scope.to_owned())
            .or_default()
            .entry(name)
            .or_insert(NamespaceValue { start, ty });
    }

    pub(crate) fn namespace_value(
        &self,
        scope: &str,
        name: &str,
        at: usize,
    ) -> Option<&NamespaceValue> {
        self.namespace_values
            .get(scope)?
            .get(name)
            .filter(|value| value.start <= at)
    }
}

fn enclosing_scopes(scope: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(scope), |s| {
        (!s.is_empty()).then(|| s.rsplit_once("::").map_or("", |p| p.0))
    })
}

// For a bare name, a using-directive contributes at the nearest namespace
// enclosing both the directive and its target. A nearer declaration wins.
fn common_namespace<'a>(scope: &'a str, target: &str) -> &'a str {
    enclosing_scopes(scope)
        .find(|&s| {
            target == s
                || target
                    .strip_prefix(s)
                    .is_some_and(|rest| rest.starts_with("::"))
        })
        .unwrap_or_default()
}

// A lookup can advance to the enclosing scope only on a proven miss.
pub(crate) enum Declaration {
    Missing,
    Later,
    Blocked,
    Visible,
}

#[derive(Clone, Copy)]
enum LookupKind<'a> {
    Value,
    Block(&'a BlockBinding),
    Qualifier(Option<&'a HashSet<String>>),
}

enum Lookup<'a> {
    Missing,
    Blocked,
    Found {
        origin: &'a str,
        imported_at: Option<usize>,
    },
}

impl Facts {
    pub(crate) fn lookup_call<'a>(
        &'a self,
        site: &'a Call,
        start: &'a str,
        probe: impl Fn(&'a str, usize) -> Declaration,
    ) -> Option<(&'a str, Option<&'a Prototype>)> {
        let kind = site
            .block
            .as_ref()
            .map_or(LookupKind::Value, LookupKind::Block);
        let (owner, at) = self.lookup_name(
            &site.name,
            start,
            site.at,
            site.owner.is_some(),
            kind,
            probe,
        )?;
        if let Some(BlockBinding::Local { scope, prototype }) = &site.block {
            if scope == owner && at == site.at {
                // Other locals, including callbacks, supply no direct target.
                let (namespace, prototype) = self.block_prototypes.get((*prototype)?)?;
                return Some((namespace, Some(prototype)));
            }
        }
        let prototype = self
            .prototypes
            .get(owner)
            .and_then(|m| m.get(&site.name))
            .filter(|p| p.start <= at);
        Some((owner, prototype))
    }

    // Return the declaring scope and the point at which the name was bound.
    // A using-declaration fixes that point. A directive keeps the use site.
    fn lookup_name<'a>(
        &'a self,
        name: &str,
        mut start: &'a str,
        mut at: usize,
        mut qualified: bool,
        kind: LookupKind<'a>,
        probe: impl Fn(&'a str, usize) -> Declaration,
    ) -> Option<(&'a str, usize)> {
        let imports = self.imports.get(name).into_iter().flatten();
        loop {
            let mut competitor = false;
            let fallback = if qualified { start } else { "" };
            // A header can supply a missing qualifier. Keep the written
            // path for an out-of-line definition only on a clean miss.
            let mut later = matches!(kind, LookupKind::Qualifier(_)).then_some(fallback);
            let result = self.lookup_scopes(start, at, qualified, kind, |candidate| {
                let direct = probe(candidate, at);
                let mut visible = imports
                    .clone()
                    .filter(|i| i.start <= at && i.scope == candidate);
                if let Some(import) = visible.next() {
                    if matches!(direct, Declaration::Visible | Declaration::Blocked)
                        || visible.any(|i| i.owner != import.owner)
                    {
                        return Lookup::Blocked;
                    }
                    return Lookup::Found {
                        origin: &import.owner,
                        imported_at: Some(import.start),
                    };
                }
                match direct {
                    Declaration::Visible => Lookup::Found {
                        origin: candidate,
                        imported_at: None,
                    },
                    Declaration::Later => {
                        // A header could declare this function. Only infer
                        // a file target without a nearer competitor.
                        if candidate == fallback {
                            later = Some(candidate);
                        } else {
                            competitor = true;
                        }
                        Lookup::Missing
                    }
                    Declaration::Missing => Lookup::Missing,
                    Declaration::Blocked => Lookup::Blocked,
                }
            });
            match result {
                Lookup::Found {
                    origin,
                    imported_at: None,
                } => return Some((origin, at)),
                Lookup::Found {
                    origin,
                    imported_at: Some(pos),
                } => {
                    start = origin;
                    at = pos.checked_sub(1)?;
                    qualified = true;
                }
                Lookup::Missing if qualified || !competitor => return Some((later?, at)),
                Lookup::Missing | Lookup::Blocked => return None,
            }
        }
    }

    // A file object competes at global scope. A declaration without a
    // known type hides outer objects just as a typed declaration does.
    fn receiver_type(&self, name: &str, scope: &str, at: usize, qualified: bool) -> Option<String> {
        let object = |origin: &str, pos| {
            if let Some(value) = self.namespace_value(origin, name, pos) {
                Some(value.ty.as_deref())
            } else if origin.is_empty() {
                self.objc
                    .binding(name, pos)
                    .and_then(|(ty, param)| (!param).then_some(ty))
            } else {
                None
            }
        };
        let (owner, pos) = self.lookup_name(
            name,
            scope,
            at,
            qualified,
            LookupKind::Value,
            |origin, pos| match object(origin, pos) {
                Some(Some(_)) => Declaration::Visible,
                Some(None) => Declaration::Blocked,
                None => Declaration::Missing,
            },
        )?;
        object(owner, pos).flatten().map(str::to_owned)
    }

    // Both a receiver and a bare callee search the class and its bases
    // before the enclosing namespace. A base's namespace is not on this path.
    fn lookup_scopes<'a>(
        &'a self,
        start: &'a str,
        at: usize,
        qualified: bool,
        kind: LookupKind<'a>,
        mut probe: impl FnMut(&'a str) -> Lookup<'a>,
    ) -> Lookup<'a> {
        let mut deferred = HashMap::<_, Vec<_>>::new();
        let mut nominated = HashSet::new();
        'enclosing: for enclosing in enclosing_scopes(start) {
            // Intervening classes and their bases are nearer than the block.
            // At its boundary the block wins before any namespace imports.
            if !qualified {
                match kind {
                    LookupKind::Block(BlockBinding::Local { scope, .. }) if scope == enclosing => {
                        return Lookup::Found {
                            origin: enclosing,
                            imported_at: None,
                        };
                    }
                    LookupKind::Block(BlockBinding::Import(import))
                        if import.scope == enclosing =>
                    {
                        return Lookup::Found {
                            origin: &import.owner,
                            imported_at: Some(import.start),
                        };
                    }
                    _ => {}
                }
            }
            let mut current = enclosing;
            for _ in 0..=self.bases.len() {
                let mut found = Lookup::Missing;
                let mut unknown = false;
                let mut declared_here = false;
                let mut pending = deferred.remove(current).unwrap_or_default();
                let mut next = Some((current, true));
                while let Some((scope, local_scope)) = next {
                    // Inline namespaces are part of the direct lookup set.
                    // Merge the whole set before following any directives.
                    let mut direct = false;
                    for candidate in self.inline_scopes(scope) {
                        match probe(candidate) {
                            Lookup::Missing => {}
                            Lookup::Blocked => return Lookup::Blocked,
                            Lookup::Found {
                                origin,
                                imported_at,
                            } => {
                                if matches!(found, Lookup::Found { origin: other, .. } if other != origin)
                                {
                                    return Lookup::Blocked;
                                }
                                if matches!(found, Lookup::Missing) || candidate == origin {
                                    found = Lookup::Found {
                                        origin,
                                        imported_at,
                                    };
                                }
                                direct = true;
                                // A named using-declaration introduces
                                // the name at its own lookup level.
                                declared_here |= local_scope;
                            }
                        }
                    }
                    if !qualified || !direct {
                        for candidate in self.inline_scopes(scope) {
                            if let Some(private) = self.anonymous.get(candidate) {
                                pending.push((private.as_str(), local_scope));
                            }
                            for directive in self.directives.get(candidate).into_iter().flatten() {
                                if directive.start > at
                                    || directive
                                        .block_end
                                        .is_some_and(|end| qualified || at >= end)
                                {
                                    continue;
                                }
                                let Some(target) = directive.owner.as_deref() else {
                                    unknown = true;
                                    continue;
                                };
                                if !nominated.insert(target) {
                                    continue;
                                }
                                let level = if qualified {
                                    current
                                } else {
                                    common_namespace(current, target)
                                };
                                if level == current {
                                    pending.push((target, false));
                                } else {
                                    deferred.entry(level).or_default().push((target, false));
                                }
                            }
                        }
                    }
                    next = pending.pop();
                }
                // A written owner can stand for a declaration from a header
                // only on a miss. Never add it to the set of visible types.
                if matches!(found, Lookup::Missing)
                    && matches!(kind, LookupKind::Qualifier(Some(scopes)) if scopes.contains(current))
                    && !self.fields.contains_key(current)
                {
                    return Lookup::Found {
                        origin: current,
                        imported_at: None,
                    };
                }
                // Unseen imports can hide an outer name or add an overload.
                // A unique type at this level, including in a private
                // namespace, needs neither an outer scope nor an overload.
                if unknown && !(matches!(kind, LookupKind::Qualifier(_)) && declared_here) {
                    return Lookup::Blocked;
                }
                if qualified || !matches!(found, Lookup::Missing) {
                    return found;
                }
                let Some(base) = self.bases.get(current) else {
                    continue 'enclosing;
                };
                let Some(owner) = base.scope(kind) else {
                    return Lookup::Blocked;
                };
                current = owner;
            }
            // More hops than declared bases implies a cycle.
            return Lookup::Blocked;
        }
        Lookup::Missing
    }
}

// The C++ grammar can parse `int (*cb)() = f;` as
// nested calls. Only accept a primitive type, a single pointer or
// reference to an identifier and an empty parameter list.
fn callback_declaration(statement: Node) -> Option<(Node, usize)> {
    if statement.has_error() {
        return None;
    }
    let named = |n: Node| n.children().into_iter().filter(|c| c.ty() != b"comment");
    let only_child = |n: Node| {
        let mut children = named(n);
        let child = children.next()?;
        children.next().is_none().then_some(child)
    };
    let mut decl = only_child(statement)?;
    if decl.ty() == b"assignment_expression" && decl.field(b"operator")?.ty() == b"=" {
        decl = decl.field(b"left")?;
    }
    if decl.ty() != b"call_expression" || named(decl.field(b"arguments")?).next().is_some() {
        return None;
    }
    let inner = decl.field(b"function")?;
    if inner.ty() != b"call_expression" || inner.field(b"function")?.ty() != b"primitive_type" {
        return None;
    }
    let pointer = only_child(inner.field(b"arguments")?)?;
    if pointer.ty() != b"pointer_expression" {
        return None;
    }
    let id = pointer.field(b"argument")?;
    (id.ty() == b"identifier").then_some((id, decl.end()))
}

// A structured binding declares every identifier in the list. Only follow
// the declarator, never identifiers in the initializer or a callback signature.
fn binding_names(d: Node, src: &[u8], mut register: impl FnMut(String, bool)) {
    let decl = if d.ty() == b"init_declarator" {
        d.field(b"declarator").unwrap_or(d)
    } else {
        d
    };
    let group = match decl.ty() {
        b"structured_binding_declarator" => Some(decl),
        b"reference_declarator" => decl
            .children()
            .into_iter()
            .find(|c| c.ty() == b"structured_binding_declarator"),
        _ => None,
    };
    if let Some(group) = group {
        for id in group
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"identifier")
        {
            register(text(id, src).into(), false);
        }
    } else if let Some((name, callable)) = binding(d, src, false) {
        // The inner declarator distinguishes a callback from a prototype.
        register(name, callable);
    }
}

fn bindings(
    n: Node,
    end: usize,
    global: bool,
    src: &[u8],
    scope: &str,
    names: &mut Names,
    facts: &mut Facts,
) {
    for d in declarators(n) {
        let visible = if n.ty() == b"for_range_loop" {
            // The range expression still uses the enclosing bindings.
            let Some(body) = n.field(b"body") else { return };
            body.start()..body.end()
        } else {
            d.field(b"declarator").unwrap_or(d).end()..end
        };
        binding_names(d, src, |name, callable| {
            if callable && n.ty() == b"declaration" {
                names.declare_function(
                    scope,
                    (!global).then_some(end),
                    name,
                    Prototype {
                        start: d.end(),
                        parameters: parameters(d, src),
                        external: !has_static_specifier(n, src),
                    },
                    facts,
                );
                return;
            }
            // A function parameter is a callback, never a receiver of its
            // declared return type.
            let ty = if callable {
                None
            } else {
                declared_type(n, src).and_then(|ty| names.owner(scope, ty, n.start(), facts))
            };
            if global && n.ty() == b"declaration" {
                facts.bind_namespace_value(scope, name, visible.start, ty);
            } else {
                names.values.push(Binding {
                    name,
                    ty,
                    visible: visible.clone(),
                    declared_in: scope.to_owned(),
                    scope: if n.ty() == b"declaration"
                        && n.children().iter().any(|c| {
                            c.ty() == b"storage_class_specifier"
                                && matches!(c.text(src), b"static" | b"extern" | b"thread_local")
                        }) {
                        BindingScope::StaticLocal
                    } else {
                        BindingScope::Local
                    },
                });
            }
        });
    }
}

// The native tree contains the body but not its Objective-C header. Carry
// the method's declared C++ values and references into that same block.
fn method_bindings(
    method: Node,
    body: Node,
    src: &[u8],
    embedded: &Embedded,
    facts: &Facts,
    values: &mut Vec<Binding>,
) {
    // Lookup runs in reverse. Parameters and locals shadow instance variables,
    // which in turn shadow file-level values, including untyped callbacks.
    if !facts.ivars.is_empty() {
        if let Some((class, false)) = facts.objc.method(body.start()) {
            for (name, ty) in facts.ivars.get(class).into_iter().flatten() {
                values.push(Binding {
                    name: name.clone(),
                    ty: ty.clone(),
                    visible: body.start()..body.end(),
                    declared_in: String::new(),
                    scope: BindingScope::Instance,
                });
            }
        }
    }
    for param in method
        .children()
        .into_iter()
        .filter(|p| p.ty() == b"method_parameter")
    {
        let parts = param.children();
        let Some(name) = parts.iter().rev().find(|c| c.ty() == b"identifier") else {
            continue;
        };
        let ty = parts
            .iter()
            .find(|c| c.ty() == b"method_type" && !c.has_error())
            .and_then(|t| t.children().into_iter().find(|c| c.ty() == b"type_name"))
            .and_then(|t| {
                t.children()
                    .into_iter()
                    .find(|c| c.ty() == b"type_identifier")
            });
        values.push(Binding {
            name: text(*name, src).into(),
            ty: ty.map(|t| embedded.type_name(t, src)),
            visible: body.start()..body.end(),
            declared_in: String::new(),
            scope: BindingScope::Local,
        });
    }
}

// Calls and using-declarations have the same nested qualified identifiers.
// Only the final token names the callable and supplies its measured site.
fn qualified_name(mut name: Node, src: &[u8]) -> Option<(Node, String)> {
    let mut owners = Vec::new();
    while name.ty() == b"qualified_identifier" {
        if let Some(owner) = name.field(b"scope") {
            owners.push(text(owner, src));
        } else if owners.is_empty() && name.all_children().first()?.ty() == b"::" {
            owners.push("");
        } else {
            return None;
        }
        name = name.field(b"name")?;
    }
    Some((name, owners.join("::")))
}

fn call(
    n: Node,
    src: &[u8],
    names: &Names,
    facts: &Facts,
    scope: &str,
    initializer: bool,
) -> Option<Call> {
    let callee = n.field(b"function")?;
    if n.has_error() {
        return None;
    }
    let visible = |name: &str| {
        names
            .values
            .iter()
            .rev()
            .find(|v| v.name == name && v.visible.contains(&n.start()))
    };
    // Search one class and its bases. Only a proven miss permits outer
    // lookup. An unknown type, uncertain base or cycle hides outer values.
    let member = |class: &str, name: &str| {
        let mut owner = class;
        for _ in 0..=facts.bases.len() {
            if let Some(field) = facts.fields.get(owner)?.get(name) {
                // A nested class has no implicit object for its enclosing class.
                if class != scope && !field.is_static {
                    return Some(None);
                }
                // Resolve relative types where the field was declared.
                return Some(
                    field
                        .ty
                        .as_ref()
                        .and_then(|(ty, at)| names.qualified_owner(owner, ty, *at, &[], facts)),
                );
            }
            let Some(base) = facts.bases.get(owner)?.scope(LookupKind::Value) else {
                break;
            };
            owner = base;
        }
        Some(None)
    };
    let mut block = None;
    let (token, owner) = match callee.ty() {
        b"identifier" => {
            let name = text(callee, src);
            // A local in this method wins immediately. An enclosing
            // callback can hide a free function but not a nearer method.
            if let Some(value) = visible(name) {
                block = Some(match &value.scope {
                    BindingScope::Import(Some(owner)) => BlockBinding::Import(UsingDeclaration {
                        scope: value.declared_in.clone(),
                        owner: owner.clone(),
                        start: value.visible.start,
                    }),
                    _ => {
                        let prototype = match value.scope {
                            BindingScope::Prototype(index) => Some(index),
                            _ if value.declared_in != scope => None,
                            _ => return None,
                        };
                        BlockBinding::Local {
                            scope: value.declared_in.clone(),
                            prototype,
                        }
                    }
                });
            } else if facts
                .objc
                .binding(name, n.start())
                .is_some_and(|(_, param)| {
                    param || facts.namespace_value("", name, n.start()).is_none()
                })
            {
                return None;
            }
            (callee, None)
        }
        b"qualified_identifier" => {
            let (name, path) = qualified_name(callee, src)?;
            (name, Some(names.owner(scope, &path, n.start(), facts)?))
        }
        b"field_expression" => {
            let receiver = callee.field(b"argument")?;
            let ty = match receiver.ty() {
                b"this" if !scope.is_empty() => scope.to_owned(),
                b"field_expression" if receiver.field(b"argument")?.ty() == b"this" => {
                    let field = text(receiver.field(b"field")?, src);
                    member(scope, field)??
                }
                b"identifier" => {
                    let name = text(receiver, src);
                    // Search just the classes between this use and the
                    // nearest block binding. A field of unknown type still
                    // hides that binding. An enclosing automatic variable or
                    // ivar blocks fallback even when it cannot supply an object.
                    let local = visible(name);
                    if let Some(field) = enclosing_scopes(scope)
                        .take_while(|&class| local.is_none_or(|v| v.declared_in != class))
                        .find_map(|class| member(class, name))
                    {
                        field?
                    } else if let Some(local) = local {
                        match &local.scope {
                            BindingScope::Import(Some(owner)) => facts.receiver_type(
                                name,
                                owner,
                                local.visible.start.checked_sub(1)?,
                                true,
                            )?,
                            BindingScope::Local | BindingScope::Instance
                                if local.declared_in != scope =>
                            {
                                return None
                            }
                            _ => local.ty.clone()?,
                        }
                    } else if let Some((class, true)) = facts.objc.binding(name, n.start()) {
                        class?.to_owned()
                    } else {
                        facts.receiver_type(name, scope, n.start(), false)?
                    }
                }
                _ => return None,
            };
            (callee.field(b"field")?, Some(ty))
        }
        _ => return None,
    };
    if !matches!(token.ty(), b"identifier" | b"field_identifier") {
        return None;
    }
    Some(Call {
        at: token.start(),
        name: text(token, src).into(),
        owner,
        block,
        initializer_scope: initializer.then(|| scope.to_owned()),
    })
}

// The C++ grammar represents [x = init], [x(init)] and [x{init}] as
// expressions. Only the initializer is evaluated in the enclosing scope.
// In particular, the apparent call to x in the second form is a declaration.
fn lambda_capture(mut n: Node) -> Option<(Node, Option<Node>)> {
    let without_reference = |node: Node| match node.ty() {
        b"pointer_expression" if node.field(b"operator")?.ty() == b"&" => node.field(b"argument"),
        _ => Some(node),
    };
    if n.ty() == b"parameter_pack_expansion" {
        n = n.field(b"pattern")?;
    }
    n = without_reference(n)?;
    let (name, init) = match n.ty() {
        b"identifier" => (n, None),
        b"assignment_expression" if n.field(b"operator")?.ty() == b"=" => (
            without_reference(n.field(b"left")?)?,
            Some(n.field(b"right")?),
        ),
        b"call_expression" => (n.field(b"function")?, Some(n.field(b"arguments")?)),
        b"compound_literal_expression" => (n.field(b"type")?, Some(n.field(b"value")?)),
        _ => return None,
    };
    matches!(name.ty(), b"identifier" | b"type_identifier").then_some((name, init))
}

fn lambda_children(n: Node, src: &[u8], scope: &str, values: &mut Vec<Binding>) -> Vec<Node> {
    let (Some(captures), Some(body)) = (n.field(b"captures"), n.field(b"body")) else {
        return n.children();
    };
    let mut children = Vec::new();
    for capture in captures.children() {
        let Some((id, init)) = lambda_capture(capture) else {
            children.push(capture);
            continue;
        };
        let name = text(id, src);
        if let Some(expr) = init {
            children.push(expr);
        } else if values
            .iter()
            .rev()
            .any(|v| v.name == name && v.visible.contains(&capture.start()))
        {
            // A simple capture retains the enclosing local's receiver type.
            continue;
        }
        values.push(Binding {
            name: name.into(),
            ty: None,
            visible: body.start()..body.end(),
            declared_in: scope.to_owned(),
            scope: BindingScope::Local,
        });
    }
    children.extend(
        n.children()
            .into_iter()
            .filter(|c| c.ty() != b"lambda_capture_specifier"),
    );
    children
}

pub(super) fn native_calls(root: Node, src: &[u8], embedded: &Embedded, facts: &mut Facts) {
    let source = String::from_utf8_lossy(src);
    let mut names = Names::default();
    names.note_header_owners(root, src);
    let mut stack = vec![(root, root.end(), std::rc::Rc::<str>::from(""), false, true)];
    while let Some((n, mut end, mut scope, mut initializer, mut global)) = stack.pop() {
        while names
            .values
            .last()
            .is_some_and(|v| v.visible.end <= n.start())
        {
            names.values.pop();
        }
        let n = if n.ty() == b"number_literal" {
            embedded.bodies.get(&n.start()).copied().unwrap_or(n)
        } else {
            n
        };
        match n.ty() {
            b"namespace_definition" => {
                end = n.end();
                for (name, inline) in namespace_parts(n, src) {
                    let child = qualified(&scope, name);
                    if n.field(b"name").is_none() {
                        facts.anonymous.insert(scope.to_string(), child.clone());
                    } else if inline {
                        let children = facts
                            .inline_namespaces
                            .entry(scope.to_string())
                            .or_default();
                        if !children.contains(&child) {
                            children.push(child.clone());
                        }
                    }
                    names.scopes.entry(child.clone()).or_insert(n.start());
                    scope = child.into();
                }
            }
            b"class_specifier" | b"struct_specifier" | b"union_specifier" => {
                let child = names
                    .declare_type(n, src, &scope, global, facts)
                    .unwrap_or_else(|| match n.field(b"name") {
                        Some(id) => qualified(&scope, text(id, src)),
                        None => qualified(&scope, &format!("<unnamed@{}>", n.start())),
                    });
                end = n.end();
                global = false;
                scope = child.into();
                names.enter(&scope, n, src, facts);
            }
            b"alias_declaration" | b"type_definition" | b"enum_specifier" => {
                names.declare_type(n, src, &scope, global, facts);
            }
            b"namespace_alias_definition" if !n.has_error() => {
                names.namespace_alias(n, src, &scope, (!global).then_some(end), facts);
            }
            b"using_declaration" if !n.has_error() => {
                names.import(n, src, &scope, (!global).then_some(end), facts);
            }
            b"function_definition" => {
                end = n.end();
                if let Some(d) = n.field(b"declarator") {
                    if let Some(key) = parameters(d, src) {
                        facts.parameters.insert(n.start(), key);
                    }
                    // Resolve the written qualifier from here. A public
                    // qualified name omits unnamed namespace components.
                    if let Some((name, _)) = binding(d, src, false) {
                        if let Some((owner, _)) = name.rsplit_once("::") {
                            let mut path = names
                                .owner(&scope, owner, n.start(), facts)
                                .unwrap_or_else(|| owner.trim_start_matches("::").to_owned());
                            // An out-of-line definition must be in an enclosing
                            // namespace of its class. We may only see the
                            // definition when the declaration is in a header.
                            if !owner.starts_with("::")
                                && !enclosing_scopes(&path).any(|s| s == scope.as_ref())
                            {
                                path = qualified(&scope, owner);
                            }
                            names.scopes.entry(path.clone()).or_insert(n.start());
                            scope = path.into();
                        } else if global
                            && scope.is_empty()
                            && !has_static_specifier(n, src)
                            && !names.internal_linkage(&name, facts.parameters.get(&n.start()))
                        {
                            facts.exported.insert(n.start());
                        }
                    }
                }
                if !scope.is_empty() {
                    if facts.fields.contains_key(scope.as_ref())
                        && !names.member_body.contains(&n.start())
                    {
                        if let Some(body) = n.field(b"body") {
                            names.member_body = body.start()..body.end();
                        }
                    }
                    facts.scopes.insert(n.start(), scope.to_string());
                }
                global = false;
                if facts.objc.sends_in(n.start()..end).next().is_some() {
                    facts.objc.function_parameters(n, &source);
                }
            }
            b"for_range_loop" => {
                bindings(n, n.end(), false, src, &scope, &mut names, facts);
                // An init-statement can introduce values for the whole loop.
                // Names inside a callback signature end with its declarator.
                for child in n.children().into_iter().rev() {
                    let end = if child.ty() == b"init_statement" {
                        n.end()
                    } else {
                        child.end()
                    };
                    stack.push((child, end, scope.clone(), initializer, false));
                }
                continue;
            }
            b"compound_statement"
            | b"block_literal"
            | b"for_statement"
            | b"catch_clause"
            | b"if_statement"
            | b"while_statement"
            | b"switch_statement"
            | b"lambda_expression" => {
                if n.ty() == b"compound_statement" {
                    if let Some(&method) = embedded.bodies.get(&n.start()) {
                        method_bindings(method, n, src, embedded, facts, &mut names.values);
                    }
                }
                global = false;
                end = n.end()
            }
            b"declaration" | b"parameter_declaration" | b"optional_parameter_declaration" => {
                bindings(n, end, global, src, &scope, &mut names, facts);
                // Parameters inside a prototype are local to that declaration.
                end = n.end();
            }
            b"expression_statement" => {
                if let Some((id, start)) = callback_declaration(n) {
                    let name = text(id, src).into();
                    if global {
                        facts.bind_namespace_value(&scope, name, start, None);
                        initializer = true;
                    } else {
                        names.values.push(Binding {
                            name,
                            ty: None,
                            visible: start..end,
                            declared_in: scope.to_string(),
                            scope: BindingScope::Local,
                        });
                    }
                }
            }
            b"field_declaration" => {
                end = n.end();
                facts.scopes.insert(n.start(), scope.to_string());
                if let [decl] = declarators(n).as_slice() {
                    if let Some(key) = parameters(*decl, src) {
                        facts.parameters.insert(n.start(), key);
                    }
                }
            }
            b"init_declarator" => initializer = true,
            b"call_expression" => {
                if let Some(c) = call(n, src, &names, facts, &scope, initializer) {
                    facts.calls.push(c);
                }
            }
            _ => {}
        }
        let children = if n.ty() == b"lambda_expression" {
            lambda_children(n, src, &scope, &mut names.values)
        } else {
            n.children()
        };
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|c| (c, end, scope.clone(), initializer, global)),
        );
    }
    facts.calls.sort_by_key(|c| c.at);
}

fn has_static_specifier(n: Node, src: &[u8]) -> bool {
    n.children()
        .iter()
        .any(|c| c.ty() == b"storage_class_specifier" && c.text(src) == b"static")
}
