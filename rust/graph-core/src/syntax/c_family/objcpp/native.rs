//! Calls and visible bindings from the C++ tree and Objective-C blocks.
//! All offsets refer to the original .mm file, including sites nested in sends.
use super::*;
use std::ops::Range;

#[derive(PartialEq, Eq)]
enum BindingScope {
    Instance,
    Local,
    Import(String),
    Qualifier(String),
}

struct Binding {
    name: String,
    ty: Option<String>,
    visible: Range<usize>,
    scope: BindingScope,
}

// A type or namespace is significant even when it has no matching member:
// it hides the same name in an outer scope. A field with no known type
// likewise hides a file-level object or function.
#[derive(Default)]
struct Names {
    scopes: HashSet<String>,
    aliases: HashMap<String, String>,
    values: Vec<Binding>,
}

fn qualified(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}::{name}")
    }
}

impl Names {
    fn owner(&self, scope: &str, name: &str, facts: &Facts) -> String {
        self.qualified_owner(scope, name, &self.values, facts)
    }

    fn qualified_owner(
        &self,
        scope: &str,
        name: &str,
        locals: &[Binding],
        facts: &Facts,
    ) -> String {
        let (scope, name, locals) = name
            .strip_prefix("::")
            .map_or((scope, name, locals), |n| ("", n, &[]));
        // A private type may be used outside its namespace block. Only
        // the first component of a relative name searches outwards.
        let child = |parent: &str, part: &str| {
            facts
                .namespace_scopes(parent)
                .map(|s| qualified(s, part))
                .find_map(|path| {
                    self.aliases
                        .get(&path)
                        .cloned()
                        .or_else(|| self.scopes.contains(&path).then_some(path))
                })
        };
        let mut parts = name.split("::");
        let first = parts.next().unwrap_or_default();
        let local = locals.iter().rev().find_map(|v| match &v.scope {
            BindingScope::Qualifier(target) if v.name == first => Some(target.clone()),
            _ => None,
        });
        let Some(mut path) =
            local.or_else(|| enclosing_scopes(scope).find_map(|s| child(s, first)))
        else {
            return name.to_owned();
        };
        for part in parts {
            path = child(&path, part).unwrap_or_else(|| qualified(&path, part));
        }
        path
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
        let mut owner = self.owner(scope, &path, facts);
        if !self.scopes.contains(&owner) {
            owner = format!("<namespace@{}>", n.start());
        }
        if let Some(end) = block_end {
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: n.end()..end,
                scope: BindingScope::Qualifier(owner),
            });
        } else {
            self.aliases.insert(qualified(scope, name), owner);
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
                let owner = self.owner(scope, &path, facts);
                self.scopes.contains(&owner).then_some(owner)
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
        let owner = self.owner(scope, &path, facts);
        if let Some(end) = block_end {
            let mut binding = BindingScope::Import(owner);
            // Imports in one block can form an overload set. Keep the
            // shadowing name without selecting a target by source order.
            if self.values.iter().rev().any(|v| {
                v.name == name
                    && v.visible.end == end
                    && matches!(v.scope, BindingScope::Import(_) | BindingScope::Local)
                    && v.scope != binding
            }) {
                binding = BindingScope::Local;
            }
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: n.end()..end,
                scope: binding,
            });
        } else {
            self.scopes.insert(qualified(scope, name));
            facts
                .imports
                .entry(name.into())
                .or_default()
                .push(UsingDeclaration {
                    scope: scope.into(),
                    owner,
                    start: n.end(),
                });
        }
    }

    fn declare_type(&mut self, n: Node, src: &[u8], scope: &str, global: bool, facts: &mut Facts) {
        let Some(parent) = n.parent() else { return };
        let alias = matches!(n.ty(), b"alias_declaration" | b"type_definition");
        // An elaborated type in e.g. 'struct Item *p' can refer to an
        // existing tag. Only a definition or standalone declaration
        // establishes a new tag here.
        if !alias && n.field(b"body").is_none() && parent.field(b"declarator").is_some() {
            return;
        }
        let id = if n.ty() == b"type_definition" {
            n.field(b"declarator")
        } else {
            n.field(b"name")
        };
        let Some(id) = id.filter(|id| matches!(id.ty(), b"type_identifier" | b"identifier")) else {
            return;
        };
        let name = text(id, src);
        // In 'struct Item {} value;' the declaration ends before the
        // block which owns the type. Class members see the whole class.
        let container = match parent.ty() {
            b"declaration" | b"field_declaration" | b"type_definition" => parent.parent(),
            _ => Some(parent),
        };
        if let Some(block) = container.filter(|b| !global && b.ty() != b"field_declaration_list") {
            // A block type hides an outer namespace alias. A type alias
            // alone does not identify the class that owns its methods.
            let owner = if alias {
                format!("<type@{}>", id.start())
            } else {
                qualified(scope, name)
            };
            self.values.push(Binding {
                name: name.into(),
                ty: None,
                visible: id.end()..block.end(),
                scope: BindingScope::Qualifier(owner),
            });
        } else {
            if alias && !scope.is_empty() {
                self.scopes.insert(qualified(scope, name));
            }
            facts
                .types
                .entry(scope.into())
                .or_default()
                .entry(name.into())
                .or_insert(id.end());
        }
    }

    fn enter(&mut self, scope: &str, n: Node, src: &[u8], facts: &mut Facts) {
        self.scopes.insert(scope.to_owned());
        // Member function bodies see the whole class, including later
        // fields. Keep these names for out-of-line definitions as well.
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
            // A base must already be defined. An alias, an unknown type
            // or multiple bases cannot justify falling back to a free function.
            let mut types = clause
                .children()
                .into_iter()
                .filter(|c| !matches!(c.ty(), b"access_specifier" | b"comment"));
            let parent = scope.rsplit_once("::").map_or("", |p| p.0);
            let base = types
                .next()
                .filter(|t| matches!(t.ty(), b"type_identifier" | b"qualified_identifier"))
                .filter(|_| types.next().is_none() && !clause.has_error())
                .map(|t| self.owner(parent, text(t, src), facts))
                .filter(|name| facts.fields.contains_key(name));
            facts.bases.insert(scope.to_owned(), base);
        }
        let fields = facts.fields.entry(scope.to_owned()).or_default();
        for field in body
            .children()
            .into_iter()
            .filter(|c| c.ty() == b"field_declaration")
        {
            let is_static = has_static_specifier(field, src);
            for d in declarators(field) {
                if let Some((name, false)) = binding(d, src, false) {
                    let ty = declared_type(field, src).map(str::to_owned);
                    fields.insert(name, Field { ty, is_static });
                }
            }
        }
    }
}

/// A conservative equality check for pairing a declaration with a
/// definition. Parameter names and default values can differ. A complex
/// declarator we cannot compare does not license a match by spelling.
#[derive(Debug, PartialEq, Eq)]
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

enum Lookup<'a> {
    Missing,
    Blocked,
    Found {
        origin: &'a str,
        imported_at: Option<usize>,
    },
}

impl Facts {
    // Return the declaring scope and the point at which the name was bound.
    // A using-declaration fixes that point. A directive keeps the use site.
    pub(crate) fn lookup<'a>(
        &'a self,
        name: &str,
        mut start: &'a str,
        mut at: usize,
        mut qualified: bool,
        probe: impl Fn(&'a str, usize) -> Declaration,
    ) -> Option<(&'a str, usize)> {
        let imports = self.imports.get(name).into_iter().flatten();
        loop {
            let mut later = None;
            let mut competitor = false;
            let fallback = if qualified { start } else { "" };
            let result = self.lookup_scopes(start, at, qualified, |candidate| {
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
        let (owner, pos) = self.lookup(name, scope, at, qualified, |origin, pos| {
            match object(origin, pos) {
                Some(Some(_)) => Declaration::Visible,
                Some(None) => Declaration::Blocked,
                None => Declaration::Missing,
            }
        })?;
        object(owner, pos).flatten().map(str::to_owned)
    }

    // Both a receiver and a bare callee search the class and its bases
    // before the enclosing namespace. A base's namespace is not on this path.
    fn lookup_scopes<'a>(
        &'a self,
        start: &'a str,
        at: usize,
        qualified: bool,
        mut probe: impl FnMut(&'a str) -> Lookup<'a>,
    ) -> Lookup<'a> {
        let mut deferred = HashMap::<_, Vec<_>>::new();
        let mut nominated = HashSet::new();
        'enclosing: for enclosing in enclosing_scopes(start) {
            let mut current = enclosing;
            for _ in 0..=self.bases.len() {
                let mut found = Lookup::Missing;
                let mut pending = deferred.remove(current).unwrap_or_default();
                let mut next = Some(current);
                while let Some(scope) = next {
                    for candidate in self.namespace_scopes(scope) {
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
                                // Qualified lookup follows directives only
                                // on a miss in the named namespace.
                                if qualified {
                                    break;
                                }
                            }
                        }
                        for directive in self.directives.get(candidate).into_iter().flatten() {
                            if directive.start > at
                                || directive
                                    .block_end
                                    .is_some_and(|end| qualified || at >= end)
                            {
                                continue;
                            }
                            // Even a direct unqualified hit can compete with
                            // an unseen declaration in an included header.
                            let Some(target) = directive.owner.as_deref() else {
                                return Lookup::Blocked;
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
                                pending.push(target);
                            } else {
                                deferred.entry(level).or_default().push(target);
                            }
                        }
                    }
                    next = pending.pop();
                }
                if qualified || !matches!(found, Lookup::Missing) {
                    return found;
                }
                match self.bases.get(current) {
                    None => continue 'enclosing,
                    Some(None) => return Lookup::Blocked,
                    Some(Some(base)) => current = base,
                }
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
fn value_names(d: Node, src: &[u8], mut register: impl FnMut(String)) {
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
            register(text(id, src).into());
        }
    } else if let Some((name, false)) = binding(d, src, false) {
        // The inner declarator distinguishes a callback from a prototype.
        register(name);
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
        value_names(d, src, |name| {
            let ty = declared_type(n, src).map(|ty| names.owner(scope, ty, facts));
            if global && n.ty() == b"declaration" {
                facts.bind_namespace_value(scope, name, visible.start, ty);
            } else {
                names.values.push(Binding {
                    name,
                    ty,
                    visible: visible.clone(),
                    scope: BindingScope::Local,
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
        // A nested C++ class has its own member scope.
        names.values.iter().rev().find(|v| {
            v.name == name
                && v.visible.contains(&n.start())
                && (v.scope != BindingScope::Instance || scope.is_empty())
        })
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
                        .as_deref()
                        .map(|ty| names.qualified_owner(owner, ty, &[], facts)),
                );
            }
            let Some(base) = facts.bases.get(owner)?.as_deref() else {
                break;
            };
            owner = base;
        }
        Some(None)
    };
    let (token, owner) = match callee.ty() {
        b"identifier" => {
            let name = text(callee, src);
            // A local wins immediately. Both trees can see the same file
            // declaration, which only hides a target at file scope.
            let mut imported = None;
            if let Some(value) = visible(name) {
                match &value.scope {
                    BindingScope::Import(owner) => imported = Some(owner.clone()),
                    _ => return None,
                }
            }
            if imported.is_none()
                && facts
                    .objc
                    .binding(name, n.start())
                    .is_some_and(|(_, param)| {
                        param || facts.namespace_value("", name, n.start()).is_none()
                    })
            {
                return None;
            }
            (callee, imported)
        }
        b"qualified_identifier" => {
            let (name, path) = qualified_name(callee, src)?;
            (name, Some(names.owner(scope, &path, facts)))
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
                    // The two trees share a lexical scope. A C++ local
                    // shadows a method parameter, which in turn shadows
                    // an instance variable or a file-level C++ object.
                    if let Some(local) = visible(name) {
                        match &local.scope {
                            BindingScope::Import(owner) => facts.receiver_type(
                                name,
                                owner,
                                local.visible.start.checked_sub(1)?,
                                true,
                            )?,
                            _ => local.ty.clone()?,
                        }
                    } else if let Some(field) =
                        enclosing_scopes(scope).find_map(|class| member(class, name))
                    {
                        field?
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

fn lambda_children(n: Node, src: &[u8], values: &mut Vec<Binding>) -> Vec<Node> {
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
            b"namespace_definition"
            | b"class_specifier"
            | b"struct_specifier"
            | b"union_specifier" => {
                let name = n.field(b"name").map(|id| text(id, src));
                let namespace = n.ty() == b"namespace_definition";
                if !namespace {
                    names.declare_type(n, src, &scope, global, facts);
                }
                end = n.end();
                global &= namespace;
                // Unnamed namespace blocks reopen the same private scope
                // within one parent. Unnamed classes are always distinct.
                let child = match name {
                    Some(name) => qualified(&scope, name),
                    None if namespace => qualified(&scope, "<anonymous>"),
                    None => qualified(&scope, &format!("<unnamed@{}>", n.start())),
                };
                if namespace && name.is_none() {
                    facts.anonymous.insert(scope.to_string(), child.clone());
                }
                // A nested namespace definition introduces each qualifier.
                if namespace
                    && n.field(b"name")
                        .is_some_and(|id| id.ty() == b"nested_namespace_specifier")
                {
                    names.scopes.extend(
                        enclosing_scopes(&child)
                            .skip(1)
                            .take_while(|parent| *parent != scope.as_ref())
                            .map(str::to_owned),
                    );
                }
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
                            let mut path = names.owner(&scope, owner, facts);
                            // An out-of-line definition must be in an enclosing
                            // namespace of its class. We may only see the
                            // definition when the declaration is in a header.
                            if !owner.starts_with("::")
                                && !enclosing_scopes(&path).any(|s| s == scope.as_ref())
                            {
                                path = qualified(&scope, owner);
                            }
                            names.scopes.insert(path.clone());
                            scope = path.into();
                        }
                    }
                }
                if !scope.is_empty() {
                    facts.scopes.insert(n.start(), scope.to_string());
                } else if global && !has_static_specifier(n, src) {
                    facts.exported.insert(n.start());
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
                if n.ty() == b"declaration" && global {
                    let external = scope.is_empty() && !has_static_specifier(n, src);
                    for d in declarators(n) {
                        if let Some((name, true)) = binding(d, src, false) {
                            let key = parameters(d, src);
                            facts
                                .prototypes
                                .entry(scope.to_string())
                                .or_default()
                                .entry(name)
                                .and_modify(|old| {
                                    old.external &= external;
                                    if old.parameters != key {
                                        old.parameters = None;
                                    }
                                })
                                .or_insert(Prototype {
                                    start: d.end(),
                                    parameters: key,
                                    external,
                                });
                        }
                    }
                }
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
            lambda_children(n, src, &mut names.values)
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
