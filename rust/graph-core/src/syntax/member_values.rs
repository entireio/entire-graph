//! Functions a Java, C# or Rust file names without calling them: a method
//! reference (`Type::method`, `this::m`), a method group (`list.Select(Dbl)`)
//! or a function item (`iter.map(dbl)`).
//!
//! A bare name counts only where the enclosing member binds it nowhere, as a
//! local, a parameter or a pattern variable, whatever the block: the walk
//! keeps names by member, never by nested block, so it stays linear and a
//! doubtful name gives no use. The declaration a name of this file means is
//! decided here. A path to another type or module is left to the relation
//! phase.
use super::{csharp_patterns, receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::{HashMap, HashSet, VecDeque};

/// The most enclosing classes or modules a bare name is searched through.
const DEPTH: usize = 32;

pub(crate) struct Use {
    /// The name as the use spells it.
    pub(crate) name: String,
    /// The name of the function, which an import can rename.
    pub(crate) function: String,
    /// The offset of the name.
    pub(crate) at: usize,
    pub(crate) target: Target,
}

pub(crate) enum Target {
    /// The function or method this file declares, by the offset of its name.
    Declared(usize),
    /// The path before the name and its offset, as `Type` in `Type::method`.
    Path(String, usize),
    /// A function of the Rust module in another file that the path names from
    /// the module of this file.
    Module(String, Option<Import>),
}

/// The `use` a name comes from: the name it gives the function and the whole
/// path as written.
pub(crate) struct Import {
    pub(crate) local: String,
    pub(crate) path: String,
}

/// Whether a Rust macro of that name leaves the names around its call alone.
fn binds_nothing(name: &str) -> bool {
    ["assert", "debug_assert", "print", "eprint", "write"]
        .iter()
        .any(|start| name.starts_with(start))
        || matches!(
            name,
            "panic"
                | "todo"
                | "unimplemented"
                | "unreachable"
                | "dbg"
                | "vec"
                | "format"
                | "matches"
                | "trace"
                | "debug"
                | "info"
                | "warn"
                | "error"
                | "join"
                | "try_join"
                | "select"
        )
}

pub(crate) fn supported(language: &str) -> bool {
    matches!(language, "Java" | "C#" | "Rust")
}

/// The functions one class or module declares by name: the offset of the
/// name, or None for an overloaded or conditional one or for another member.
type Members = HashMap<String, Option<usize>>;

struct Scope<'s> {
    outer: Option<usize>,
    members: Members,
    /// The whole path of each name the `use` items of a Rust module bring,
    /// None for a name two of them bring from different places.
    imports: HashMap<&'s str, Option<Vec<&'s str>>>,
    /// The modules and types a Rust module declares.
    modules: HashMap<&'s str, Module>,
    /// The words of the macro calls among the items of a Rust module, which
    /// can declare any of them.
    macros: HashSet<&'s str>,
    /// Whether every name around the scope stays visible in it: a C# type
    /// without a base or another part, or a Rust module with
    /// `use super::*;`.
    open: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Module {
    /// Its scope in `Walk::scopes`.
    Inline(usize),
    /// `mod name;`
    File,
    /// A type, or a module declared twice.
    Other,
}

/// What a Rust path to a function leads to.
enum Found<'s> {
    /// The declaration of this file, by the offset of its name.
    Here(usize, &'s str),
    /// The path of a module outside the file, from the file's own module, the
    /// function in it, and the `use` that wrote the path.
    Outside(Vec<&'s str>, &'s str, Option<Import>),
    /// A path that starts with a name the file does not declare.
    Unknown(Vec<&'s str>, &'s str, Option<Import>),
    /// No function, or none for sure.
    Nothing,
}

#[derive(Clone, Copy)]
struct Place {
    /// The innermost class or module in `Walk::scopes`.
    scope: Option<usize>,
    /// The offset of the outermost member or function, zero outside one.
    member: usize,
    /// Directly in a C# field declaration or in the body of a Rust module.
    direct: bool,
    /// The span of the type a Rust impl block is for, when it is one name.
    this: Option<(usize, usize)>,
}

struct Walk<'s> {
    source: &'s str,
    scopes: Vec<Scope<'s>>,
    /// Every name a member binds.
    bound: HashSet<(usize, &'s str)>,
    /// The Rust functions with a glob import, which can bring any name, and
    /// whether it can bring types and modules: one of an enum cannot.
    globs: HashMap<usize, bool>,
    names: Vec<(Place, Node)>,
    /// `this::name` or `this.name`.
    own: Vec<(Place, Node)>,
    paths: Vec<(Place, Node, Node)>,
}

fn code(n: Node) -> impl DoubleEndedIterator<Item = Node> {
    n.children().into_iter().filter(|c| {
        !matches!(
            c.ty(),
            b"comment" | b"line_comment" | b"block_comment" | b"attribute_item"
        )
    })
}

fn last(n: Node) -> Option<Node> {
    code(n).next_back()
}

impl<'s> Walk<'s> {
    fn text(&self, n: Node) -> &'s str {
        self.source.get(n.start()..n.end()).unwrap_or_default()
    }

    fn bind(&mut self, place: Place, name: Node) {
        let name = self.text(name);
        self.bound
            .insert((place.member, name.trim_start_matches('@')));
    }

    /// Every identifier of a pattern, including the names it only tests.
    fn bind_all(&mut self, place: Place, pattern: Node) {
        let mut pending = vec![pattern];
        while let Some(n) = pending.pop() {
            if matches!(n.ty(), b"identifier" | b"shorthand_field_identifier") {
                self.bind(place, n);
            }
            pending.extend(n.children());
        }
    }

    fn declare(&mut self, scope: Option<usize>, name: Node, function: bool) {
        let key = self.text(name).trim_start_matches('@').to_owned();
        if let Some(scope) = scope.and_then(|i| self.scopes.get_mut(i)) {
            scope
                .members
                .entry(key)
                .and_modify(|at| *at = None)
                .or_insert(function.then(|| name.start()));
        }
    }

    fn module(&mut self, scope: Option<usize>, name: Node, module: Module) {
        let key = self.text(name);
        if let Some(scope) = scope.and_then(|i| self.scopes.get_mut(i)) {
            scope
                .modules
                .entry(key)
                .and_modify(|old| *old = Module::Other)
                .or_insert(module);
        }
    }

    fn enter(&mut self, outer: Option<usize>, open: bool) -> Option<usize> {
        self.scopes.push(Scope {
            outer,
            members: Members::new(),
            imports: HashMap::new(),
            modules: HashMap::new(),
            macros: HashSet::new(),
            open,
        });
        Some(self.scopes.len() - 1)
    }

    /// The functions `value` can evaluate to. A tested condition is not one.
    fn value(&mut self, place: Place, value: Node) {
        let mut pending = vec![value];
        while let Some(value) = pending.pop() {
            match value.ty() {
                b"identifier" => self.names.push((place, value)),
                b"parenthesized_expression" | b"reference_expression" | b"cast_expression" => {
                    pending.extend(last(value));
                }
                b"type_cast_expression" => pending.extend(value.field(b"value")),
                b"generic_function" => pending.extend(value.field(b"function")),
                b"conditional_expression" => {
                    pending.extend(value.field(b"alternative"));
                    pending.extend(value.field(b"consequence"));
                }
                b"binary_expression"
                    if value
                        .field(b"operator")
                        .is_some_and(|op| self.text(op) == "??") =>
                {
                    pending.extend(value.field(b"right"));
                    pending.extend(value.field(b"left"));
                }
                b"scoped_identifier" => {
                    if let (Some(path), Some(name)) = (value.field(b"path"), value.field(b"name")) {
                        self.paths.push((place, path, name));
                    }
                }
                b"member_access_expression" => {
                    let (object, name) = (value.field(b"expression"), value.field(b"name"));
                    if let (Some(object), Some(name)) = (object, name) {
                        if name.ty() != b"identifier" {
                            continue;
                        }
                        if object.ty() == b"this" {
                            self.own.push((place, name));
                        } else {
                            self.paths.push((place, object, name));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn java(&mut self, n: Node, mut place: Place) -> Place {
        match n.ty() {
            b"class_body" | b"interface_body" | b"enum_body" | b"annotation_type_body" => {
                place.scope = self.enter(place.scope, false);
            }
            b"method_declaration" => {
                if let Some(name) = n.field(b"name") {
                    self.declare(place.scope, name, true);
                }
            }
            // A type's name starts with a capital. A variable that shadows
            // one anywhere in the file is enough to doubt it.
            b"variable_declarator"
            | b"enhanced_for_statement"
            | b"annotation_type_declaration"
            | b"formal_parameter"
            | b"catch_formal_parameter"
            | b"resource"
            | b"enum_constant"
            | b"record_pattern_component"
            | b"instanceof_expression"
            | b"type_pattern" => {
                for name in n.field(b"name").into_iter().chain(
                    code(n)
                        .filter(|c| c.ty() == b"identifier")
                        .take(usize::from(matches!(
                            n.ty(),
                            b"type_pattern" | b"record_pattern_component"
                        ))),
                ) {
                    self.bind(place, name);
                }
            }
            b"type_parameter" => {
                // Annotations stand before the name and its bound after it.
                if let Some(name) =
                    code(n).find(|c| matches!(c.ty(), b"type_identifier" | b"identifier"))
                {
                    self.bind(place, name);
                }
            }
            b"inferred_parameters" => {
                for name in code(n) {
                    self.bind(place, name);
                }
            }
            b"lambda_expression" => {
                if let Some(name) = n.field(b"parameters").filter(|p| p.ty() == b"identifier") {
                    self.bind(place, name);
                }
            }
            b"method_reference" => {
                let parts: Vec<_> = code(n).collect();
                if let (Some(&object), Some(&name)) = (parts.first(), parts.last()) {
                    if parts.len() > 1 && name.ty() == b"identifier" {
                        match object.ty() {
                            b"this" => self.own.push((place, name)),
                            b"identifier"
                            | b"field_access"
                            | b"type_identifier"
                            | b"scoped_type_identifier" => self.paths.push((place, object, name)),
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
        place
    }

    fn csharp(&mut self, n: Node, parent: Option<Node>, mut place: Place) -> Place {
        let direct = place.direct;
        place.direct = direct && n.ty() == b"variable_declaration";
        let in_type = parent.is_some_and(|p| p.ty() == b"declaration_list")
            && place.scope.is_some()
            && place.member == 0;
        if in_type {
            place.member = n.start();
        }
        for name in csharp_patterns::declares(n) {
            self.bind(place, name);
        }
        match n.ty() {
            b"class_declaration"
            | b"struct_declaration"
            | b"interface_declaration"
            | b"record_declaration"
            | b"record_struct_declaration" => {
                let open = !code(n).any(|c| {
                    c.ty() == b"base_list" || c.ty() == b"modifier" && self.text(c) == "partial"
                });
                place.scope = self.enter(place.scope, open);
                place.member = 0;
                // A primary constructor's parameters are visible in the body.
                for name in code(n)
                    .filter(|c| c.ty() == b"parameter_list")
                    .flat_map(code)
                    .filter_map(|p| match p.ty() {
                        // `params T[] name` has no node of its own.
                        b"identifier" => Some(p),
                        _ => p.field(b"name"),
                    })
                {
                    self.declare(place.scope, name, false);
                }
            }
            b"field_declaration" | b"event_field_declaration" => place.direct = in_type,
            b"method_declaration" if in_type => {
                // Only an interface reaches an explicit implementation.
                if !code(n).any(|c| c.ty() == b"explicit_interface_specifier") {
                    if let Some(name) = n.field(b"name") {
                        self.declare(place.scope, name, true);
                    }
                }
            }
            b"property_declaration" | b"event_declaration" if in_type => {
                if let Some(name) = n.field(b"name") {
                    self.declare(place.scope, name, false);
                }
                if let Some(value) = n.field(b"value") {
                    self.value(place, value);
                }
            }
            b"variable_declarator" => {
                let parts: Vec<_> = code(n).collect();
                if let Some(name) = n.field(b"name").or(parts.first().copied()) {
                    if direct {
                        self.declare(place.scope, name, false);
                    } else {
                        self.bind(place, name);
                    }
                }
                if let [_, .., value] = parts.as_slice() {
                    self.value(place, *value);
                }
            }
            b"parameter"
            | b"type_parameter"
            | b"catch_declaration"
            | b"local_function_statement" => {
                if let Some(name) = n
                    .field(b"name")
                    .or_else(|| code(n).rfind(|c| c.ty() == b"identifier"))
                {
                    self.bind(place, name);
                }
            }
            b"implicit_parameter" => self.bind(place, n),
            b"parameter_list" | b"bracketed_parameter_list" | b"extern_alias_directive" => {
                for name in code(n).filter(|c| c.ty() == b"identifier") {
                    self.bind(place, name);
                }
            }
            // Every accessor but `get` receives `value`.
            b"accessor_declaration" => {
                self.bound.insert((place.member, "value"));
            }
            b"foreach_statement" => {
                if let Some(name) = n.field(b"left").filter(|l| l.ty() == b"identifier") {
                    self.bind(place, name);
                }
            }
            b"argument" => {
                if let Some(value) = last(n) {
                    self.value(place, value);
                }
            }
            b"return_statement" | b"arrow_expression_clause" => {
                if let Some(value) = last(n) {
                    self.value(place, value);
                }
            }
            b"assignment_expression" => {
                if let Some(value) = n.field(b"right") {
                    self.value(place, value);
                }
            }
            b"initializer_expression" => {
                for value in code(n) {
                    self.value(place, value);
                }
            }
            _ => {}
        }
        place
    }

    /// The names a `use` brings into its module. A glob brings none: a name
    /// two globs bring, or one that `use super::*;` also brings, compiles only
    /// when both mean the same item.
    fn imports(&mut self, scope: Option<usize>, item: Node) {
        let mut found: Vec<(&'s str, Vec<&'s str>)> = Vec::new();
        let mut pending: Vec<_> = item
            .field(b"argument")
            .map(|n| (n, Vec::new()))
            .into_iter()
            .collect();
        let join = |prefix: &[&'s str], path: &'s str| -> Vec<&'s str> {
            let own = path.split("::").map(str::trim);
            prefix.iter().copied().chain(own).collect()
        };
        while let Some((n, prefix)) = pending.pop() {
            match n.ty() {
                b"use_as_clause" => {
                    if let (Some(path), Some(name)) = (n.field(b"path"), n.field(b"alias")) {
                        found.push((self.text(name), join(&prefix, self.text(path))));
                    }
                }
                b"scoped_use_list" => {
                    let prefix = n
                        .field(b"path")
                        .map_or(prefix.clone(), |p| join(&prefix, self.text(p)));
                    pending.extend(n.field(b"list").map(|list| (list, prefix)));
                }
                b"use_list" => pending.extend(code(n).map(|c| (c, prefix.clone()))),
                b"scoped_identifier" | b"identifier" | b"self" => {
                    let path = join(&prefix, self.text(n));
                    if let Some(&name) = path.iter().rev().find(|part| **part != "self") {
                        found.push((name, path));
                    }
                }
                _ => {}
            }
        }
        let Some(scope) = scope.and_then(|i| self.scopes.get_mut(i)) else {
            return;
        };
        for (name, mut path) in found {
            // `use tool::{self};` brings the module itself.
            if path.len() > 1 && path.last() == Some(&"self") {
                path.pop();
            }
            scope
                .imports
                .entry(name)
                .and_modify(|old| {
                    if old.as_ref() != Some(&path) {
                        *old = None;
                    }
                })
                .or_insert(Some(path));
        }
    }

    /// The function a Rust path means in the module `scope`, through the
    /// inline modules of the file and their imports.
    fn resolve(&self, scope: Option<usize>, path: Vec<&'s str>, root: bool) -> Found<'s> {
        let Some(mut at) = scope else {
            return Found::Nothing;
        };
        let mut rest = VecDeque::from(path);
        // Whether nothing of the path was followed yet.
        let mut head = true;
        let mut import: Option<Import> = None;
        for _ in 0..2 * DEPTH {
            let (Some(part), Some(scope)) = (rest.pop_front(), self.scopes.get(at)) else {
                break;
            };
            if rest.len() > DEPTH {
                break;
            }
            let split = |first: &[&'s str], rest: VecDeque<&'s str>| {
                let mut path: Vec<_> = first.iter().copied().chain(rest).collect();
                let name = path.pop().unwrap_or_default();
                (path, name)
            };
            match part {
                "crate" if head && !rest.is_empty() => {
                    if !root {
                        let (path, name) = split(&[part], rest);
                        return Found::Outside(path, name, import);
                    }
                    at = 0;
                    head = false;
                    continue;
                }
                "self" if head && !rest.is_empty() => {
                    head = false;
                    continue;
                }
                "super" if !rest.is_empty() => {
                    head = false;
                    let Some(outer) = scope.outer else {
                        let (path, name) = split(&[part], rest);
                        return Found::Outside(path, name, import);
                    };
                    at = outer;
                    continue;
                }
                "crate" | "self" | "super" => break,
                _ => {}
            }
            // The scope that declares or imports the name, through each
            // `use super::*;`.
            let last = rest.is_empty();
            let holder = std::iter::successors(Some(at), |&i| {
                self.scopes.get(i).filter(|s| s.open).and_then(|s| s.outer)
            })
            .take(DEPTH)
            .find_map(|i| {
                let scope = self.scopes.get(i)?;
                let declared = if last {
                    scope.members.contains_key(part)
                } else {
                    scope.modules.contains_key(part)
                };
                (declared || scope.imports.contains_key(part) || scope.macros.contains(part))
                    .then_some((i, scope, declared))
            });
            let Some((i, scope, declared)) = holder else {
                // In an inner module a name of the file's own module means a
                // crate, or the module itself in the 2015 edition.
                let hidden = at != 0
                    && self.scopes.first().is_some_and(|root| {
                        root.modules.contains_key(part) || root.imports.contains_key(part)
                    });
                if head && !last && !hidden {
                    let (path, name) = split(&[part], rest);
                    return Found::Unknown(path, name, import);
                }
                break;
            };
            let imported = scope.imports.get(part);
            if declared {
                // An import of the same name is of another kind of item, or
                // compiled in place of the declaration.
                if imported.is_some() {
                    break;
                }
                if last {
                    return match scope.members.get(part) {
                        Some(&Some(offset)) => Found::Here(offset, part),
                        _ => Found::Nothing,
                    };
                }
                match scope.modules.get(part) {
                    Some(&Module::Inline(inner)) => at = inner,
                    // Only a file's own module has its children beside it.
                    Some(Module::File) if scope.outer.is_none() => {
                        let (path, name) = split(&["self", part], rest);
                        return Found::Outside(path, name, import);
                    }
                    _ => break,
                }
                head = false;
                continue;
            }
            let Some(Some(path)) = imported else { break };
            // `super` and `self` of an inner module are not those of the file.
            let relative = matches!(path.first(), Some(&("super" | "self")));
            import = (last && (scope.outer.is_none() || !relative)).then(|| Import {
                local: part.to_owned(),
                path: path.join("::"),
            });
            // `use tool;` names a crate or a module, never a function.
            if last && path.len() < 2 {
                break;
            }
            for part in path.iter().rev() {
                rest.push_front(part);
            }
            // An import never names itself: a path that starts with its own
            // name starts with a crate.
            if path.first() == Some(&part) {
                let (path, name) = split(&[], rest);
                return Found::Unknown(path, name, import);
            }
            at = i;
            head = true;
        }
        Found::Nothing
    }

    /// The identifiers a macro call is given, but for the parts of a path or a
    /// member access, which no macro can declare.
    fn words(&self, call: Node) -> Vec<&'s str> {
        let mut found = Vec::new();
        let mut pending: Vec<_> = code(call).filter(|c| c.ty() == b"token_tree").collect();
        while let Some(n) = pending.pop() {
            if n.ty() == b"identifier" {
                let before = self.source.get(..n.start()).unwrap_or_default().trim_end();
                let after = self.source.get(n.end()..).unwrap_or_default().trim_start();
                let member = before.ends_with('.') && !before.ends_with("..");
                if !member && !before.ends_with("::") && !after.starts_with("::") {
                    found.push(self.text(n));
                }
            }
            pending.extend(n.children());
        }
        found
    }

    fn rust(&mut self, n: Node, parent: Option<Node>, mut place: Place) -> Place {
        let direct = place.direct;
        let statement =
            parent.is_some_and(|p| matches!(p.ty(), b"expression_statement" | b"block"));
        // An item macro at the top is an expression statement too.
        place.direct = direct
            && matches!(
                n.ty(),
                b"declaration_list" | b"foreign_mod_item" | b"expression_statement"
            );
        match n.ty() {
            b"source_file" => {
                place.scope = self.enter(None, false);
                place.direct = true;
            }
            b"mod_item" => {
                let body = n.field(b"body");
                let open = body.is_some_and(|b| {
                    code(b).any(|item| {
                        item.ty() == b"use_declaration"
                            && item.field(b"argument").is_some_and(|path| {
                                let text = self.text(path);
                                text.split_whitespace().collect::<String>() == "super::*"
                            })
                    })
                });
                let outer = place.scope;
                if body.is_some() {
                    place.scope = self.enter(outer, open);
                    place.direct = true;
                }
                if let Some(name) = n.field(b"name") {
                    if place.member != 0 {
                        self.bind(place, name);
                    } else if direct {
                        let module = match place.scope {
                            Some(inner) if body.is_some() => Module::Inline(inner),
                            _ => Module::File,
                        };
                        self.module(outer, name, module);
                    }
                }
            }
            b"impl_item" => {
                let ty = n.field(b"type").and_then(|ty| match ty.ty() {
                    b"generic_type" => ty.field(b"type"),
                    _ => Some(ty),
                });
                place.this = ty
                    .filter(|ty| ty.ty() == b"type_identifier")
                    .map(|ty| (ty.start(), ty.end()));
            }
            b"function_item" => {
                if let Some(name) = n.field(b"name") {
                    if place.member != 0 {
                        self.bind(place, name);
                    } else if direct {
                        self.declare(place.scope, name, true);
                    }
                }
                if place.member == 0 {
                    place.member = n.start().max(1);
                    place.this = None;
                }
                self.tail(n.field(b"body"), place);
            }
            b"const_item" | b"static_item" => {
                if let Some(name) = n.field(b"name") {
                    if place.member != 0 {
                        self.bind(place, name);
                    } else if direct {
                        self.declare(place.scope, name, false);
                    }
                }
                // A block in the value has names of its own.
                if place.member == 0 {
                    place.member = n.start().max(1);
                }
                if let Some(value) = n.field(b"value") {
                    self.value(place, value);
                }
            }
            // A function an `extern` block declares, and the constant or
            // constructor of a struct without named fields, are values too.
            b"function_signature_item" | b"struct_item" => {
                if n.ty() == b"struct_item" && direct && place.member == 0 {
                    if let Some(name) = n.field(b"name") {
                        self.module(place.scope, name, Module::Other);
                    }
                }
                let value = n.ty() != b"struct_item"
                    || n.field(b"body")
                        .is_none_or(|b| b.ty() == b"ordered_field_declaration_list");
                if let Some(name) = n.field(b"name").filter(|_| value) {
                    if place.member != 0 {
                        self.bind(place, name);
                    } else if direct {
                        self.declare(place.scope, name, false);
                    }
                }
            }
            b"use_declaration" if place.member != 0 => {
                self.bind_all(place, n);
                let mut pending = vec![n];
                while let Some(part) = pending.pop() {
                    if part.ty() == b"use_wildcard" {
                        let path = self.text(part);
                        let mut path = path.trim_end_matches('*').trim_end().split(':');
                        // The part before the last `::`.
                        let last = path.rfind(|p| !p.trim().is_empty()).unwrap_or_default();
                        let types = !last.trim().starts_with(char::is_uppercase);
                        *self.globs.entry(place.member).or_default() |= types;
                    }
                    pending.extend(part.children());
                }
            }
            b"macro_invocation" if direct => {
                let words = self.words(n);
                if let Some(scope) = place.scope.and_then(|i| self.scopes.get_mut(i)) {
                    scope.macros.extend(words);
                }
            }
            // A macro called as a statement can bind the names it is given.
            b"macro_invocation"
                if place.member != 0
                    && statement
                    && !n.field(b"macro").is_some_and(|name| {
                        let name = self.text(name);
                        binds_nothing(name.rsplit("::").next().unwrap_or(name))
                    }) =>
            {
                for word in self.words(n) {
                    self.bound.insert((place.member, word));
                }
            }
            b"use_declaration" if direct => self.imports(place.scope, n),
            b"enum_item" | b"union_item" | b"type_item" | b"trait_item" if direct => {
                if let Some(name) = n.field(b"name") {
                    self.module(place.scope, name, Module::Other);
                }
            }
            b"parameter" | b"let_condition" | b"for_expression" => {
                if let Some(pattern) = n.field(b"pattern") {
                    self.bind_all(place, pattern);
                }
            }
            b"let_declaration" => {
                if let Some(pattern) = n.field(b"pattern") {
                    self.bind_all(place, pattern);
                }
                if let Some(value) = n.field(b"value") {
                    self.value(place, value);
                }
            }
            b"match_arm" => {
                if let Some(pattern) = n.field(b"pattern") {
                    self.bind_all(place, pattern);
                }
                if let Some(value) = n.field(b"value") {
                    self.value(place, value);
                }
            }
            b"const_parameter" => {
                if let Some(name) = n.field(b"name") {
                    self.bind(place, name);
                }
            }
            b"closure_parameters" => {
                for parameter in code(n).filter(|p| p.ty() != b"parameter") {
                    self.bind_all(place, parameter);
                }
            }
            b"closure_expression" => {
                if let Some(value) = n.field(b"body") {
                    self.value(place, value);
                }
            }
            b"arguments" | b"array_expression" | b"tuple_expression" | b"return_expression" => {
                for value in code(n) {
                    self.value(place, value);
                }
            }
            b"field_initializer" => {
                if let Some(value) = n.field(b"value") {
                    self.value(place, value);
                }
            }
            b"shorthand_field_initializer" => {
                if let Some(value) = last(n) {
                    self.value(place, value);
                }
            }
            b"assignment_expression" => {
                if let Some(value) = n.field(b"right") {
                    self.value(place, value);
                }
            }
            b"if_expression" => self.tail(n.field(b"consequence"), place),
            b"else_clause" => self.tail(last(n), place),
            _ => {}
        }
        place
    }

    /// The value a Rust block ends with. A statement ends in a semicolon and
    /// is an `expression_statement` of its own.
    fn tail(&mut self, block: Option<Node>, place: Place) {
        if let Some(value) = block.filter(|b| b.ty() == b"block").and_then(last) {
            self.value(place, value);
        }
    }

    /// The use a followed path gives, if any.
    fn rust_use(&self, node: Node, found: Found<'s>) -> Option<Use> {
        let (target, function) = match found {
            Found::Here(at, function) => (Target::Declared(at), function),
            Found::Outside(path, function, import) | Found::Unknown(path, function, import) => {
                // A capital starts a type, a constant or a constructor.
                let capital = |part: &&str| part.starts_with(char::is_uppercase);
                if capital(&function) || path.iter().any(|part| capital(part)) {
                    return None;
                }
                (Target::Module(path.join("::"), import), function)
            }
            Found::Nothing => return None,
        };
        Some(Use {
            name: self.text(node).to_owned(),
            function: function.to_owned(),
            at: node.start(),
            target,
        })
    }

    fn finish(self, language: &str, root: bool) -> Vec<Use> {
        let mut uses = Vec::new();
        let text = |n: Node| self.source.get(n.start()..n.end()).unwrap_or_default();
        let hidden = |place: Place, name: &str| {
            let global = place.member != 0 && self.bound.contains(&(0, name));
            global || self.bound.contains(&(place.member, name))
        };
        let glob = |place: Place| self.globs.get(&place.member).copied();
        for &(place, node) in &self.names {
            let name = text(node).trim_start_matches('@');
            if hidden(place, name) || glob(place).is_some() {
                continue;
            }
            if language == "Rust" {
                let found = self.resolve(place.scope, vec![name], root);
                uses.extend(self.rust_use(node, found));
                continue;
            }
            let mut next = place.scope;
            let mut target = None;
            for _ in 0..DEPTH {
                let Some(scope) = next.and_then(|i| self.scopes.get(i)) else {
                    break;
                };
                if let Some(found) = scope.members.get(name) {
                    target = found.map(Target::Declared);
                    break;
                }
                if !scope.open {
                    break;
                }
                next = scope.outer;
            }
            if let Some(target) = target {
                uses.push(Use {
                    name: name.to_owned(),
                    function: name.to_owned(),
                    at: node.start(),
                    target,
                });
            }
        }
        for &(place, node) in &self.own {
            let name = text(node).trim_start_matches('@');
            let scope = place.scope.and_then(|i| self.scopes.get(i));
            if let Some(&Some(at)) = scope.and_then(|s| s.members.get(name)) {
                uses.push(Use {
                    name: name.to_owned(),
                    function: name.to_owned(),
                    at: node.start(),
                    target: Target::Declared(at),
                });
            }
        }
        for &(place, path, name) in &self.paths {
            let mut spelled: String = text(path).split_whitespace().collect();
            // A constant of an impl block has no method around it.
            if let Some((start, end)) = place.this {
                if spelled == "Self" {
                    spelled = self.source.get(start..end).unwrap_or_default().to_owned();
                }
            }
            let head = spelled.split(['.', ':']).next().unwrap_or_default();
            let plain = spelled
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':'));
            if plain && !head.is_empty() && !hidden(place, head) && glob(place) != Some(true) {
                // A path without a type can lead through the file's modules.
                let parts: Vec<_> = text(path).split("::").map(str::trim).collect();
                if language == "Rust" && !parts.iter().any(|p| p.starts_with(char::is_uppercase)) {
                    let parts = parts.into_iter().chain([text(name)]).collect();
                    let found = self.resolve(place.scope, parts, root);
                    match found {
                        Found::Nothing => continue,
                        Found::Here(..) => {
                            uses.extend(self.rust_use(name, found));
                            continue;
                        }
                        // The phase that follows path calls reads them from
                        // the file's own module.
                        Found::Outside(..) if place.scope != Some(0) => {
                            uses.extend(self.rust_use(name, found));
                            continue;
                        }
                        _ => {}
                    }
                }
                let name_text = text(name).trim_start_matches('@');
                uses.push(Use {
                    name: name_text.to_owned(),
                    function: name_text.to_owned(),
                    at: name.start(),
                    target: Target::Path(spelled, path.start()),
                });
            }
        }
        uses.sort_by_key(|u| u.at);
        uses
    }
}

/// Every use of a function or method as a value in a Java, C# or Rust file,
/// in source order. `own_crate` tells that `crate` is this Rust file's own module.
pub(crate) fn read(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
    own_crate: bool,
) -> Result<Vec<Use>, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut walk = Walk {
        source,
        scopes: Vec::new(),
        bound: HashSet::new(),
        globs: HashMap::new(),
        names: Vec::new(),
        own: Vec::new(),
        paths: Vec::new(),
    };
    let start = Place {
        scope: None,
        member: 0,
        direct: false,
        this: None,
    };
    let mut pending = vec![(root, None, start)];
    while let Some((n, parent, place)) = pending.pop() {
        // `nameof(Method)` is the name's text.
        let named = n.ty() == b"invocation_expression"
            && n.field(b"function")
                .is_some_and(|f| walk.text(f) == "nameof");
        if n.ty() == b"ERROR" {
            // What did not parse can declare any name it holds.
            walk.bind_all(place, n);
            continue;
        }
        if named {
            continue;
        }
        let place = match file.language.as_str() {
            "Java" => walk.java(n, place),
            "C#" => walk.csharp(n, parent, place),
            _ => walk.rust(n, parent, place),
        };
        pending.extend(n.children().into_iter().rev().map(|c| (c, Some(n), place)));
    }
    Ok(walk.finish(&file.language, own_crate))
}

/// Whether `source` can hold a use at all, read without a parse: a Java
/// `::`, or in a place a value can stand a name that `known` accepts, given
/// the type, module or `this` right before it.
pub(crate) fn possible(
    language: &str,
    source: &str,
    known: impl Fn(Option<&str>, &str) -> bool,
) -> bool {
    if language == "Java" {
        return source.contains("::");
    }
    let member = if language == "Rust" { "::" } else { "." };
    let bytes = source.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii();
    // The word before the one read, and what stands between the two.
    let mut before = "";
    let mut end = 0;
    let mut i = 0;
    while i < bytes.len() {
        if !word(bytes[i]) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && word(bytes[i]) {
            i += 1;
        }
        let name = source.get(start..i).unwrap_or_default();
        let gap = source.get(end..start).unwrap_or_default();
        let previous = std::mem::replace(&mut before, name);
        end = i;
        let rest = source.get(i..).unwrap_or_default().trim_start();
        let closes = rest.is_empty()
            || rest.starts_with([',', ')', ';', ']', '}', ':', '?', '/'])
            || rest.starts_with("as ");
        if !closes {
            continue;
        }
        let between = gap.trim();
        // The word on the line above can belong to a comment.
        let line = gap.contains(['\n', '\r']);
        // `int Count` declares the name, and `item.count` reads a member.
        let bare = match between {
            "" => line || matches!(previous, "" | "return" | "else" | "move"),
            _ => line || !between.ends_with('.') && !between.ends_with("::"),
        };
        if between.ends_with(member) && known(Some(previous), name) || bare && known(None, name) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::possible;

    #[test]
    fn a_file_without_a_value_position_is_not_parsed() {
        let known = |owner: Option<&str>, name: &str| {
            matches!(name, "Work" | "work")
                && matches!(owner, None | Some("this" | "Tool" | "m" | "T"))
        };
        for source in [
            "Run(Work);",
            "x = Work;",
            "return Work;",
            "Run(this.Work)",
            "Run(Tool.Work)",
            "Run(a, // the next\n Work)",
            "Run(Work /* later */)",
            "c ? Work : other",
        ] {
            assert!(possible("C#", source, known), "{source}");
        }
        for source in [
            "Work(1);",
            "void Work() {}",
            "int Work;",
            "Run(item.Work);",
            "// Work",
        ] {
            let source = format!("{source}\nend(1)");
            assert!(!possible("C#", &source, known), "{source}");
        }
        for source in [
            "run(work)",
            "H { f: work }",
            "map(work as _)",
            "map(m::work)",
        ] {
            assert!(possible("Rust", source, known), "{source}");
        }
        for source in [
            "work(1)",
            "s.work;",
            "let work;",
            "map(U::work)",
            "fn work() {}",
        ] {
            assert!(!possible("Rust", source, known), "{source}");
        }
        assert!(possible("Java", "run(A::work)", known));
        assert!(!possible("Java", "run(work)", known));
    }
}
