//! Full-profile Java receiver declarations and calls, keyed by the byte
//! offset of the method that owns them. A binding is visible in its body,
//! not in the iterable, a sibling handler or the statement after a loop.
use super::{receiver_tree, ts_tree_root_node, Diagnostic, File, Node};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

#[path = "mapper.rs"]
pub(crate) mod mapper;

pub(crate) struct Parameter {
    pub(crate) name: String,
    pub(crate) ty: String,
    pub(crate) range: Range<usize>,
}

pub(crate) struct Facts {
    // Call spans use the tree's byte coordinates. Keep a separate buffer
    // only when the input to this tree differs from the original file.
    pub(crate) projected_source: Option<Box<str>>,
    pub(crate) imports: HashMap<String, String>,
    pub(crate) parameters: Vec<Parameter>,
    pub(crate) call_names: Box<[Box<str>]>,
    pub(crate) methods: HashMap<usize, Method>,
    pub(crate) supertypes: HashMap<usize, Vec<Supertype>>,
    pub(crate) members: Arc<Members>,
}

// Only switch labels and the distinction between fields and enum constants
// are needed by the member pass. Do not pin a file's calls through this view.
#[derive(Default)]
pub(crate) struct Members {
    // Each bare case name by byte offset, with the switch selector's type.
    pub(crate) switch_labels: HashMap<usize, Option<String>>,
    // Field symbols share the declaration's offset, but each name can
    // have its own array dimensions, as in String row[], grid[][].
    pub(crate) fields: HashMap<usize, HashMap<String, String>>,
}

pub(crate) struct Supertype {
    pub(crate) name: String,
    pub(crate) arguments: Vec<TypeUse>,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct TypeUse {
    pub(crate) erased: String,
    // Declaring node offset and position in its type parameter list.
    // A method's <T> and the enclosing type's <T> have different owners.
    pub(crate) parameter: Option<(usize, usize)>,
}

#[derive(Clone, Copy, Default)]
pub(crate) enum Access {
    #[default]
    Package,
    Public,
    Protected,
    Private,
}

#[derive(Default)]
pub(crate) struct Method {
    // The source file and the outermost type declaration identify a Java nest.
    pub(crate) nest: Option<usize>,
    pub(crate) types: Vec<TypeUse>,
    pub(crate) spread: bool,
    pub(crate) is_static: bool,
    pub(crate) is_default: bool,
    pub(crate) access: Access,
    pub(crate) anonymous: bool,
    pub(crate) result: String,
    pub(crate) variable_result: bool,
    pub(crate) calls: Vec<Call>,
    // The method-wide fallback cannot distinguish header declarations
    // from uses of the same name outside that statement.
    pub(crate) header_names: Option<Box<std::collections::HashSet<String>>>,
}

// Invocation labels, receiver types and argument spellings are repeatedly
// copied from the same bindings. Intern them within this one source file.
// No identifier from this table is needed after the caller pass.
#[derive(Clone, Copy)]
pub(crate) struct Name(usize);

#[derive(Default)]
struct CallNames(HashMap<Box<str>, Name>);

impl CallNames {
    fn intern(&mut self, text: &str) -> Name {
        if let Some(&name) = self.0.get(text) {
            return name;
        }
        let name = Name(self.0.len());
        self.0.insert(text.into(), name);
        name
    }

    fn finish(self) -> Box<[Box<str>]> {
        let mut names = vec![Box::<str>::default(); self.0.len()];
        for (text, name) in self.0 {
            names[name.0] = text;
        }
        names.into_boxed_slice()
    }
}

impl Facts {
    pub(crate) fn spelling(&self, name: Name) -> &str {
        &self.call_names[name.0]
    }
}

pub(crate) struct Call {
    pub(crate) receiver: Receiver,
    label: Range<u32>,
    pub(crate) name: Range<usize>,
    pub(crate) arguments: Box<[Argument]>,
}

impl Facts {
    pub(crate) fn label<'a>(&'a self, file: &'a File, call: &Call) -> Option<&'a str> {
        let source = self
            .projected_source
            .as_deref()
            .map_or(file.content.as_slice(), str::as_bytes);
        let range = call.label.start as usize..call.label.end as usize;
        std::str::from_utf8(source.get(range)?).ok()
    }
}

pub(crate) enum Receiver {
    Super,
    QualifiedSuper,
    This,
    Implicit,
    Field,
    Name,
    Constructed(Name),
    Cast(Name),
    Result(usize),
    Parameter(Name),
    Variable(Name),
    Inferred(Name),
    FieldElement(Name),
    Catch(Box<[String]>),
    Element(Name),
}

pub(crate) enum Argument {
    Null,
    Type(Name),
    Signed(Box<Argument>),
    Field(Name),
    Factory(Name, usize),
    QualifiedResult(usize),
    StringResult,
    Unknown,
}

// All legal zero-argument toString overrides have the same final
// java.lang.String result. Never borrow this fact for other overloads.
fn string_expression(n: Node, source: &str) -> bool {
    n.ty() == b"string_literal"
        || n.ty() == b"method_invocation"
            && n.field(b"name")
                .is_some_and(|name| text(name, source) == "toString")
            && n.field(b"arguments")
                .is_some_and(|args| code(args).next().is_none())
}

fn text(n: Node, source: &str) -> &str {
    &source[n.start()..n.end()]
}

fn code(n: Node) -> impl Iterator<Item = Node> {
    n.children()
        .into_iter()
        .filter(|c| !matches!(c.ty(), b"line_comment" | b"block_comment"))
}

// Keep every component of a qualified name, omitting annotations and type
// arguments. In particular, List<Task> is not a declaration of a Task.
fn type_name(n: Node, source: &str) -> String {
    let mut parts = Vec::new();
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"scoped_identifier"
            | b"scoped_type_identifier"
            | b"generic_type"
            | b"annotated_type"
            | b"array_type" => {
                pending.extend(n.children().into_iter().rev());
            }
            b"identifier"
            | b"type_identifier"
            | b"integral_type"
            | b"floating_point_type"
            | b"boolean_type" => {
                parts.push(text(n, source));
            }
            _ => {}
        }
    }
    with_dimensions(n, parts.join("."))
}

// Java permits dimensions on both the type and the declarator. Each
// declarator in a comma-separated declaration has its own suffix.
fn with_dimensions(n: Node, mut name: String) -> String {
    if let Some(dimensions) = n.field(b"dimensions") {
        for _ in dimensions.all_children().iter().filter(|c| c.ty() == b"[") {
            name.push_str("[]");
        }
    }
    name
}

fn unwrapped(mut n: Node) -> Option<Node> {
    while n.ty() == b"parenthesized_expression" {
        n = code(n).next()?;
    }
    Some(n)
}

// Only carry a match past an if when the other branch cannot fall through.
fn exits(n: Node, source: &str, depth: usize) -> bool {
    if depth == 0 {
        return false;
    }
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"return_statement"
            | b"throw_statement"
            | b"yield_statement"
            | b"break_statement"
            | b"continue_statement" => {}
            b"block" => {
                let Some(last) = code(n).last() else {
                    return false;
                };
                pending.push(last);
            }
            b"if_statement" => {
                let (Some(yes), Some(no)) = (n.field(b"consequence"), n.field(b"alternative"))
                else {
                    return false;
                };
                pending.extend([yes, no]);
            }
            b"synchronized_statement" | b"catch_clause" | b"finally_clause" => {
                let Some(body) = code(n).find(|c| c.ty() == b"block") else {
                    return false;
                };
                pending.push(body);
            }
            b"try_statement" | b"try_with_resources_statement" => {
                // A finally that always exits overrides all try and catch paths.
                if code(n).any(|c| c.ty() == b"finally_clause" && exits(c, source, depth - 1)) {
                    continue;
                }
                let Some(body) = n.field(b"body") else {
                    return false;
                };
                pending.push(body);
                pending.extend(code(n).filter(|c| c.ty() == b"catch_clause"));
            }
            b"labeled_statement" => {
                let mut parts = code(n);
                let (Some(label), Some(body)) = (parts.next(), parts.next()) else {
                    return false;
                };
                if bypasses(n, &[text(label, source)], source) {
                    return false;
                }
                pending.push(body);
            }
            b"while_statement" | b"for_statement" | b"do_statement" => {
                let endless = match n.field(b"condition") {
                    Some(test) => unwrapped(test).is_some_and(|test| test.ty() == b"true"),
                    None => n.ty() == b"for_statement",
                };
                if !endless || bypasses(n, &[], source) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

// A label forwards the binding introduced by its statement unless a
// reachable break targets that label. Unlabeled breaks belong to the
// innermost loop or switch, even when the outer statement has a label.
fn bypasses(statement: Node, labels: &[&str], source: &str) -> bool {
    let is_loop = matches!(
        statement.ty(),
        b"while_statement" | b"do_statement" | b"for_statement"
    );
    if !is_loop && labels.is_empty() {
        return false;
    }
    let mut pending: Vec<_> = code(statement).map(|child| (child, is_loop)).collect();
    while let Some((n, mut plain)) = pending.pop() {
        match n.ty() {
            b"break_statement" => {
                let targets = match code(n).next() {
                    Some(label) => labels.contains(&text(label, source)),
                    None => plain,
                };
                if targets {
                    return true;
                }
                continue;
            }
            b"while_statement"
            | b"do_statement"
            | b"for_statement"
            | b"enhanced_for_statement"
            | b"switch_expression" => {
                if labels.is_empty() {
                    continue;
                }
                plain = false;
            }
            b"lambda_expression" | b"class_body" | b"interface_body" | b"enum_body" => continue,
            _ => {}
        }
        pending.extend(code(n).map(|child| (child, plain)));
    }
    false
}

// Only a statement in a list can introduce a binding at the following
// statement. Cross a chain of labels, never a block or another control arm.
fn following(
    statement: Node,
    ancestors: impl Iterator<Item = Node>,
    source: &str,
) -> Option<Range<usize>> {
    let mut labels = Vec::new();
    for parent in ancestors {
        match parent.ty() {
            b"labeled_statement" => {
                let label = code(parent).find(|node| node.ty() == b"identifier")?;
                labels.push(text(label, source));
            }
            b"block" | b"constructor_body" | b"switch_block_statement_group" => {
                return (!bypasses(statement, &labels, source))
                    .then(|| statement.end()..parent.end());
            }
            _ => return None,
        }
    }
    None
}

// Resources are visible from the declaration through the last resource
// and the try body. The catch and finally clauses are outside this range.
pub(super) fn resource_binding(n: Node, parents: &[Node]) -> Option<(Node, Node, Range<usize>)> {
    let name = n.field(b"name")?;
    let owner = parents
        .iter()
        .rev()
        .find(|p| p.ty() == b"try_with_resources_statement")?;
    Some((
        name,
        n.field(b"type")?,
        name.start()..owner.field(b"body")?.end(),
    ))
}

// Walk out from the declaration while the result of the enclosing
// expression still proves a match. A plain lexical block would hide
// the field in the other branch and after the condition as well.
pub(super) fn pattern_ranges(
    n: Node,
    parents: &[Node],
    source: &str,
    mut emit: impl FnMut(Node, Node, Range<usize>),
) {
    let (ty, name) = if n.ty() == b"instanceof_expression" {
        (n.field(b"right"), n.field(b"name"))
    } else {
        let mut parts = code(n).filter(|c| c.ty() != b"modifiers");
        (parts.next(), parts.next())
    };
    let (Some(ty), Some(name)) = (ty, name.filter(|c| c.ty() == b"identifier")) else {
        return;
    };
    let mut bind = |range| emit(name, ty, range);
    let mut on_true = true;
    let mut operands: Option<Range<usize>> = None;
    let mut child = n;
    let mut path = parents.iter().rev().copied();
    while let Some(parent) = path.next() {
        match parent.ty() {
            b"parenthesized_expression"
            | b"pattern"
            | b"record_pattern"
            | b"record_pattern_body" => {}
            b"instanceof_expression" if child.ty() == b"record_pattern" => {}
            b"unary_expression" if parent.field(b"operator").is_some_and(|op| op.ty() == b"!") => {
                on_true = !on_true;
            }
            b"binary_expression" => {
                // The right operand sees the left's true bindings for
                // && and its false bindings for ||.
                let op = if on_true { b"&&" } else { b"||" };
                if !parent.field(b"operator").is_some_and(|c| c.ty() == op) {
                    break;
                }
                if let Some(right) = parent.field(b"right").filter(|c| c.start() >= child.end()) {
                    // Store one range per pattern even in a long chain.
                    operands.get_or_insert(right.start()..right.end()).end = right.end();
                }
            }
            b"if_statement" | b"ternary_expression" => {
                if !parent
                    .field(b"condition")
                    .is_some_and(|c| c.start() == child.start())
                {
                    break;
                }
                let yes = parent.field(b"consequence");
                let no = parent.field(b"alternative");
                let (inside, other) = if on_true { (yes, no) } else { (no, yes) };
                if let Some(branch) = inside {
                    bind(branch.start()..branch.end());
                }
                if parent.ty() == b"if_statement" && other.is_some_and(|arm| exits(arm, source, 64))
                {
                    if let Some(range) = following(parent, path, source) {
                        bind(range);
                    }
                }
                break;
            }
            b"while_statement" | b"for_statement" | b"do_statement" => {
                if !parent
                    .field(b"condition")
                    .is_some_and(|c| c.start() == child.start())
                {
                    break;
                }
                if on_true {
                    // A basic for update follows a successful test. A do
                    // body precedes the test, even on its first iteration.
                    if parent.ty() != b"do_statement" {
                        bind(child.end()..parent.end());
                    }
                } else if let Some(range) = following(parent, path, source) {
                    bind(range);
                }
                break;
            }
            b"guard" if on_true => {}
            b"switch_label" => {
                if let Some(arm) = path
                    .next()
                    .filter(|p| matches!(p.ty(), b"switch_rule" | b"switch_block_statement_group"))
                {
                    bind(child.end()..arm.end());
                }
                break;
            }
            _ => break,
        }
        child = parent;
    }
    if let Some(range) = operands {
        bind(range);
    }
}

#[derive(Clone)]
enum Kind {
    Parameter,
    Variable,
    Collection(String),
    Initializer(usize),
    Inferred,
    FieldElement(String),
    Catch(Vec<String>),
    Spread,
    Lambda,
}

struct Binding {
    range: Range<usize>,
    ty: String,
    kind: Kind,
}

struct TypeParameter {
    scope: Range<usize>,
    index: usize,
    bound: String,
}

#[derive(Default)]
struct JavaBindings<'s> {
    values: HashMap<&'s str, Vec<Binding>>,
    imports: HashMap<String, String>,
    // A type parameter shadows a concrete type even if its bound is unknown.
    type_params: HashMap<&'s str, Vec<TypeParameter>>,
}

impl<'s> JavaBindings<'s> {
    fn binding_at(&self, name: &str, at: usize) -> Option<&Binding> {
        self.values
            .get(name)?
            .iter()
            .rev()
            .find(|b| b.range.contains(&at))
    }

    fn add(&mut self, name: &'s str, ty: String, kind: Kind, range: Range<usize>) {
        self.values
            .entry(name)
            .or_default()
            .push(Binding { range, ty, kind });
    }

    fn switch_type(&self, switch: Node, parents: &[Node], source: &'s str) -> Option<String> {
        let selector = unwrapped(switch.field(b"condition")?)?;
        let mut bodies = parents.windows(2).rev().filter(|pair| {
            matches!(
                pair[1].ty(),
                b"class_body" | b"enum_body" | b"interface_body"
            )
        });
        let enclosing = bodies.next()?;
        let name = match selector.ty() {
            b"this" => {
                // A constant-specific class shares its enum's case names.
                // An ordinary nested class has its own receiver.
                let mut owner = enclosing[0];
                if owner.ty() == b"enum_constant" {
                    owner = bodies.next()?[0];
                }
                if owner.ty() != b"enum_declaration" {
                    return None;
                }
                return Some(text(owner.field(b"name")?, source).to_owned());
            }
            b"identifier" => {
                let name = text(selector, source);
                if let Some(binding) = self.binding_at(name, selector.start()) {
                    return matches!(binding.kind, Kind::Parameter | Kind::Variable)
                        .then(|| binding.ty.clone());
                }
                name
            }
            b"field_access" if selector.field(b"object")?.ty() == b"this" => {
                text(selector.field(b"field")?, source)
            }
            _ => return None,
        };

        // Fields are visible before their declaration. Search only the
        // nearest body, even for an explicitly qualified this.field.
        let body = enclosing[1];
        let declarations = if body.ty() == b"enum_body" {
            code(body).find(|n| n.ty() == b"enum_body_declarations")?
        } else {
            body
        };
        for field in code(declarations).filter(|n| n.ty() == b"field_declaration") {
            for decl in code(field).filter(|n| n.ty() == b"variable_declarator") {
                if text(decl.field(b"name")?, source) == name {
                    let ty = self.java_type_name(field.field(b"type")?, source);
                    return Some(with_dimensions(decl, ty));
                }
            }
        }
        None
    }

    // Fields of a local class hide captured names throughout its body,
    // including in methods that precede the field declaration.
    fn local_fields(&mut self, body: Node, children: &[Node], source: &'s str) {
        if self.values.is_empty() {
            return;
        }
        for field in children.iter().filter(|n| n.ty() == b"field_declaration") {
            for decl in code(*field).filter(|n| n.ty() == b"variable_declarator") {
                let Some(name) = decl.field(b"name") else {
                    continue;
                };
                let label = text(name, source);
                if self.binding_at(label, body.start()).is_some() {
                    let ty = field
                        .field(b"type")
                        .map_or_else(String::new, |n| self.java_type_name(n, source));
                    self.add(
                        label,
                        with_dimensions(decl, ty),
                        Kind::Variable,
                        body.start()..body.end(),
                    );
                }
            }
        }
    }

    // Only infer the element of a known iterable declaration. A single
    // type argument on an arbitrary class does not establish iteration.
    fn declared_variable_kind(&self, ty: Node, source: &str) -> Kind {
        if ty.ty() == b"generic_type" {
            let name = type_name(ty, source);
            let path = self.imports.get(&name).unwrap_or(&name);
            if matches!(
                path.as_str(),
                "java.util.List" | "java.util.Set" | "java.util.Collection" | "java.lang.Iterable"
            ) {
                if let Some(args) = code(ty).find(|c| c.ty() == b"type_arguments") {
                    let mut types = code(args);
                    if let (Some(arg), None) = (types.next(), types.next()) {
                        return Kind::Collection(self.java_type_name(arg, source));
                    }
                }
            }
        }
        Kind::Variable
    }

    fn initializer(&self, decl: Node, source: &str) -> (String, Kind) {
        let Some(value) = decl.field(b"value").and_then(unwrapped) else {
            return (String::new(), Kind::Variable);
        };
        match value.ty() {
            b"object_creation_expression" => value.field(b"type").map(|ty| {
                (
                    self.java_type_name(ty, source),
                    self.declared_variable_kind(ty, source),
                )
            }),
            b"array_access" => value
                .field(b"array")
                .and_then(unwrapped)
                .filter(|a| a.ty() == b"identifier")
                .and_then(|a| self.element_type(a, source))
                .map(|ty| (ty, Kind::Inferred)),
            b"method_invocation" => value
                .field(b"name")
                .map(|name| (String::new(), Kind::Initializer(name.start()))),
            _ => None,
        }
        .unwrap_or_else(|| (String::new(), Kind::Variable))
    }

    fn type_parameters(&mut self, owner: Node, source: &'s str) {
        let Some(params) = owner.field(b"type_parameters") else {
            return;
        };
        for (index, param) in code(params)
            .filter(|p| p.ty() == b"type_parameter")
            .enumerate()
        {
            let Some(name) = code(param).find(|n| n.ty() == b"type_identifier") else {
                continue;
            };
            let bound = code(param)
                .find(|n| n.ty() == b"type_bound")
                .and_then(|bounds| {
                    let mut types = code(bounds);
                    let first = types.next()?;
                    types
                        .next()
                        .is_none()
                        .then(|| self.java_type_name(first, source))
                })
                .unwrap_or_default();
            self.type_params
                .entry(text(name, source))
                .or_default()
                .push(TypeParameter {
                    scope: owner.start()..owner.end(),
                    index,
                    bound,
                });
        }
    }

    fn java_type_name(&self, n: Node, source: &str) -> String {
        self.type_use(n, source).erased
    }

    fn type_use(&self, n: Node, source: &str) -> TypeUse {
        let ty = type_name(n, source);
        let base = ty.trim_end_matches("[]");
        if let Some(param) = self
            .type_params
            .get(base)
            .and_then(|entries| entries.iter().rev().find(|p| p.scope.contains(&n.start())))
        {
            return TypeUse {
                erased: format!("{}{}", param.bound, &ty[base.len()..]),
                parameter: Some((param.scope.start, param.index)),
            };
        }
        TypeUse {
            erased: ty,
            parameter: None,
        }
    }

    // Only direct extends/implements types supply arguments. For example,
    // the List in Port<List<T>> is an argument, never another supertype.
    fn generic_supertypes(&self, children: &[Node], source: &str) -> Vec<Supertype> {
        let mut pending: Vec<_> = children
            .iter()
            .copied()
            .filter(|n| {
                matches!(
                    n.ty(),
                    b"superclass" | b"super_interfaces" | b"extends_interfaces"
                )
            })
            .collect();
        let mut bases = Vec::new();
        while let Some(node) = pending.pop() {
            match node.ty() {
                b"superclass"
                | b"super_interfaces"
                | b"extends_interfaces"
                | b"type_list"
                | b"annotated_type" => pending.extend(code(node)),
                b"generic_type" => {
                    if let Some(args) = code(node).find(|c| c.ty() == b"type_arguments") {
                        bases.push(Supertype {
                            name: type_name(node, source),
                            arguments: code(args).map(|arg| self.type_use(arg, source)).collect(),
                        });
                    }
                }
                _ => {}
            }
        }
        bases
    }

    fn argument(&self, n: Node, source: &str, names: &mut CallNames) -> Argument {
        let Some(mut n) = unwrapped(n) else {
            return Argument::Unknown;
        };
        if n.ty() == b"unary_expression" {
            // Any number of signs has the same unary numeric promotion.
            while n.ty() == b"unary_expression" {
                if !n
                    .field(b"operator")
                    .is_some_and(|op| matches!(op.ty(), b"+" | b"-"))
                {
                    return Argument::Unknown;
                }
                let Some(value) = n.field(b"operand").and_then(unwrapped) else {
                    return Argument::Unknown;
                };
                n = value;
            }
            return Argument::Signed(Box::new(self.argument(n, source, names)));
        }
        let ty = match n.ty() {
            b"identifier" => {
                let name = text(n, source);
                let Some(b) = self.binding_at(name, n.start()) else {
                    return Argument::Field(names.intern(name));
                };
                Some(if matches!(b.kind, Kind::Spread) {
                    format!("{}[]", b.ty)
                } else {
                    b.ty.clone()
                })
            }
            b"field_access" if n.field(b"object").is_some_and(|obj| obj.ty() == b"this") => {
                if let Some(field) = n.field(b"field") {
                    return Argument::Field(names.intern(text(field, source)));
                }
                None
            }
            b"array_access" => n
                .field(b"array")
                .and_then(unwrapped)
                .filter(|a| a.ty() == b"identifier")
                .and_then(|a| self.element_type(a, source)),
            b"object_creation_expression" | b"cast_expression" => {
                n.field(b"type").map(|n| self.java_type_name(n, source))
            }
            b"null_literal" => return Argument::Null,
            b"ternary_expression" => {
                // A null arm is compatible with every reference parameter.
                // Only the String-producing arm can distinguish overloads.
                let arms = [b"consequence".as_slice(), b"alternative"]
                    .map(|field| n.field(field).and_then(unwrapped));
                let [Some(a), Some(b)] = arms else {
                    return Argument::Unknown;
                };
                if (string_expression(a, source)
                    && matches!(b.ty(), b"null_literal" | b"string_literal"))
                    || (matches!(a.ty(), b"null_literal" | b"string_literal")
                        && string_expression(b, source))
                {
                    return Argument::StringResult;
                }
                None
            }
            b"string_literal" => Some("java.lang.String".into()),
            _ if string_expression(n, source) => return Argument::StringResult,
            b"character_literal" => Some("char".into()),
            b"true" | b"false" => Some("boolean".into()),
            b"decimal_integer_literal"
            | b"hex_integer_literal"
            | b"octal_integer_literal"
            | b"binary_integer_literal" => Some(
                if text(n, source).ends_with(['L', 'l']) {
                    "long"
                } else {
                    "int"
                }
                .into(),
            ),
            b"decimal_floating_point_literal" | b"hex_floating_point_literal" => Some(
                if text(n, source).ends_with(['F', 'f']) {
                    "float"
                } else {
                    "double"
                }
                .into(),
            ),
            b"method_invocation" if n.field(b"object").is_none_or(|obj| obj.ty() == b"this") => {
                if let (Some(name), Some(args)) = (n.field(b"name"), n.field(b"arguments")) {
                    return Argument::Factory(names.intern(text(name, source)), code(args).count());
                }
                None
            }
            b"method_invocation" => {
                if let Some(name) = n.field(b"name") {
                    return Argument::QualifiedResult(name.start());
                }
                None
            }
            _ => None,
        };
        ty.filter(|ty| !ty.is_empty())
            .map_or(Argument::Unknown, |ty| Argument::Type(names.intern(&ty)))
    }

    fn element_type(&self, array: Node, source: &str) -> Option<String> {
        let binding = self.binding_at(text(array, source), array.start())?;
        if matches!(binding.kind, Kind::Spread) {
            Some(binding.ty.clone())
        } else {
            binding.ty.strip_suffix("[]").map(str::to_owned)
        }
    }

    fn iteration_binding(&self, value: Node, source: &str) -> Option<(String, Kind)> {
        let value = unwrapped(value)?;
        let field =
            |name: Node| Some((String::new(), Kind::FieldElement(text(name, source).into())));
        match value.ty() {
            b"identifier" => {
                let Some(binding) = self.binding_at(text(value, source), value.start()) else {
                    return field(value);
                };
                let ty = match &binding.kind {
                    Kind::Collection(ty) if !binding.ty.ends_with("[]") => ty.clone(),
                    _ => self.element_type(value, source)?,
                };
                Some((ty, Kind::Inferred))
            }
            b"field_access" if value.field(b"object")?.ty() == b"this" => {
                field(value.field(b"field")?)
            }
            _ => None,
        }
    }

    fn call(&self, n: Node, source: &str, names: &mut CallNames) -> Option<Call> {
        let name = n.field(b"name")?;
        let args = n.field(b"arguments")?;
        if n.has_error() {
            return None;
        }
        let (receiver, label) = match n.field(b"object").and_then(unwrapped) {
            None => (Receiver::Implicit, None),
            Some(obj) => match obj.ty() {
                b"super" => (Receiver::Super, Some(obj)),
                b"object_creation_expression" => {
                    let ty = obj.field(b"type")?;
                    (
                        Receiver::Constructed(names.intern(&self.java_type_name(ty, source))),
                        Some(ty),
                    )
                }
                b"cast_expression" if crate::next::use_family("Java") => {
                    // An intersection has several bounds. Choosing just its
                    // first type could hide an overload from another bound.
                    if obj.all_children().iter().any(|c| c.ty() == b"&") {
                        return None;
                    }
                    let ty = obj.field(b"type")?;
                    (
                        Receiver::Cast(names.intern(&self.java_type_name(ty, source))),
                        Some(ty),
                    )
                }
                b"method_invocation" => {
                    let inner = obj.field(b"name")?;
                    (Receiver::Result(inner.start()), Some(inner))
                }
                b"this" => (Receiver::This, Some(obj)),
                // Interface.super.m() has a separate super child.
                b"identifier" if code(n).any(|c| c.ty() == b"super") => {
                    (Receiver::QualifiedSuper, Some(obj))
                }
                b"identifier" => {
                    let label = text(obj, source);
                    let receiver = match self.binding_at(label, obj.start()) {
                        Some(b) => match &b.kind {
                            Kind::Inferred => Receiver::Inferred(names.intern(&b.ty)),
                            Kind::FieldElement(field) => {
                                Receiver::FieldElement(names.intern(field))
                            }
                            Kind::Catch(types) => Receiver::Catch(types.clone().into_boxed_slice()),
                            Kind::Initializer(site) => Receiver::Result(*site),
                            Kind::Parameter => Receiver::Parameter(names.intern(&b.ty)),
                            Kind::Spread => Receiver::Variable(names.intern("")),
                            _ => Receiver::Variable(names.intern(&b.ty)),
                        },
                        None => Receiver::Name,
                    };
                    (receiver, Some(obj))
                }
                b"field_access" if obj.field(b"object")?.ty() == b"this" => {
                    (Receiver::Field, Some(obj.field(b"field")?))
                }
                b"array_access" => {
                    let array = unwrapped(obj.field(b"array")?)?;
                    if array.ty() != b"identifier" {
                        return None;
                    }
                    let label = text(array, source);
                    let b = self.binding_at(label, array.start())?;
                    if !matches!(b.kind, Kind::Spread) {
                        return None;
                    }
                    (Receiver::Element(names.intern(&b.ty)), Some(array))
                }
                _ => return None,
            },
        };
        // The upper bound counts the already collected children, including
        // comments. Reserve it once so small calls avoid Vec's growth slack.
        let args = code(args);
        let mut arguments = Vec::with_capacity(args.size_hint().1.unwrap_or_default());
        arguments.extend(args.map(|arg| self.argument(arg, source, names)));
        Some(Call {
            receiver,
            label: match label {
                Some(node) => u32::try_from(node.start()).ok()?..u32::try_from(node.end()).ok()?,
                None => 0..0,
            },
            name: name.start()..name.end(),
            arguments: arguments.into_boxed_slice(),
        })
    }
}

fn formal(n: Node, source: &str, bindings: &JavaBindings<'_>) -> Option<(Node, TypeUse)> {
    if n.ty() == b"spread_parameter" {
        let declarator = code(n).find(|c| c.ty() == b"variable_declarator")?;
        let ty = code(n).find(|c| c.ty() != b"modifiers" && c.ty() != b"variable_declarator")?;
        return Some((declarator.field(b"name")?, bindings.type_use(ty, source)));
    }
    let name = n
        .field(b"name")
        .or_else(|| (n.ty() == b"identifier").then_some(n))?;
    let mut ty = n
        .field(b"type")
        .map_or_else(TypeUse::default, |ty| bindings.type_use(ty, source));
    ty.erased = with_dimensions(n, ty.erased);
    Some((name, ty))
}

pub(super) fn project(file: &mut File, tree: &super::Tree) {
    if let Ok(source) = std::str::from_utf8(&file.content) {
        let mut lexical = super::lexical::Scopes::default();
        let facts = from_tree(source, tree, Some(&mut lexical));
        // A negative switch lookup is conclusive. Files without labels
        // need no second owner even for their field maps.
        let members = (!facts.members.switch_labels.is_empty()).then(|| facts.members.clone());
        file.project(crate::next::Projection::Java {
            lexical: lexical.into(),
            receivers: Some(Box::new(facts)).into(),
            members,
        });
    }
}

// The receiver index takes the only copy. A constant lookup before or
// after this transfer reads the independent member view below.
pub(crate) fn take_receivers(file: &File, source: &str) -> Option<Box<Facts>> {
    let crate::next::Projection::Java { receivers, .. } = file.projection()? else {
        return None;
    };
    if source.as_bytes() != file.content.as_slice() {
        return None;
    }
    receivers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take()
}

pub(crate) fn read_members(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Option<Arc<Members>>, Diagnostic> {
    if source.as_bytes() == file.content.as_slice() {
        if let Some(crate::next::Projection::Java { members, .. }) = file.projection() {
            return Ok(members.clone());
        }
    }
    Ok(Some(read(file, source, budget)?.members))
}

pub(crate) fn read(
    file: &File,
    source: &str,
    budget: Option<&(u64, String)>,
) -> Result<Box<Facts>, Diagnostic> {
    let tree = receiver_tree(file, source, budget)?;
    let mut facts = from_tree(source, &tree, None);
    if source.as_bytes() != file.content.as_slice() {
        facts.projected_source = Some(source.into());
    }
    Ok(Box::new(facts))
}

fn from_tree(
    source: &str,
    tree: &super::Tree,
    mut lexical: Option<&mut super::lexical::Scopes>,
) -> Facts {
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut pending = vec![(root, None, root.end(), false, 0)];
    let mut parents = Vec::new();
    let mut members = Members::default();
    let mut supertypes = HashMap::new();
    let mut methods = HashMap::<usize, Method>::new();
    let mut switch_types = HashMap::new();
    let mut bindings = JavaBindings::default();
    let mut names = CallNames::default();
    while let Some((n, mut owner, mut end, anonymous, depth)) = pending.pop() {
        parents.truncate(depth);
        let children = n.children();
        let mut header_name = |name: Node| {
            if let Some(method) = owner.and_then(|key| methods.get_mut(&key)) {
                method
                    .header_names
                    .get_or_insert_with(Default::default)
                    .insert(text(name, source).to_owned());
            }
        };
        match n.ty() {
            b"import_declaration"
                if !n
                    .all_children()
                    .iter()
                    .any(|c| matches!(c.ty(), b"asterisk" | b"static")) =>
            {
                if let Some(name) = code(n).find(|c| c.ty() == b"scoped_identifier") {
                    let path = type_name(name, source);
                    if let Some((_, simple)) = path.rsplit_once('.') {
                        bindings.imports.insert(simple.to_owned(), path);
                    }
                }
            }
            b"class_declaration"
            | b"interface_declaration"
            | b"record_declaration"
            | b"enum_declaration" => {
                bindings.type_parameters(n, source);
                let bases = bindings.generic_supertypes(&children, source);
                if !bases.is_empty() {
                    supertypes.insert(n.start(), bases);
                }
            }
            b"class_body" | b"interface_body" | b"enum_body" => {
                owner = None;
                bindings.local_fields(n, &children, source);
            }
            b"block" | b"constructor_body" | b"for_statement" | b"switch_block" => end = n.end(),
            b"instanceof_expression" | b"type_pattern" | b"record_pattern_component" => {
                pattern_ranges(n, &parents, source, |name, ty, range| {
                    // An inferred component hides a field without naming a type.
                    let ty = match bindings.java_type_name(ty, source) {
                        ty if ty == "var" => String::new(),
                        ty => ty,
                    };
                    bindings.add(text(name, source), ty, Kind::Inferred, range);
                });
            }
            b"resource" => {
                if let Some((name, ty, range)) = resource_binding(n, &parents) {
                    header_name(name);
                    let ty = bindings.java_type_name(ty, source);
                    let (ty, kind) = if ty == "var" {
                        bindings.initializer(n, source)
                    } else {
                        (ty, Kind::Variable)
                    };
                    bindings.add(text(name, source), ty, kind, range);
                }
            }
            b"field_declaration" | b"local_variable_declaration" => {
                if let Some(type_node) = n.field(b"type") {
                    let ty = bindings.java_type_name(type_node, source);
                    for d in children.iter().filter(|d| d.ty() == b"variable_declarator") {
                        let Some(name) = d.field(b"name") else {
                            continue;
                        };
                        let ty = with_dimensions(*d, ty.clone());
                        if n.ty() == b"field_declaration" {
                            members
                                .fields
                                .entry(n.start())
                                .or_default()
                                .insert(text(name, source).into(), ty);
                        } else {
                            let (ty, kind) = if ty == "var" {
                                bindings.initializer(*d, source)
                            } else {
                                (ty, bindings.declared_variable_kind(type_node, source))
                            };
                            if parents
                                .last()
                                .is_some_and(|parent: &Node| parent.ty() == b"for_statement")
                            {
                                header_name(name);
                            }
                            bindings.add(text(name, source), ty, kind, name.start()..end);
                        }
                    }
                }
            }
            b"method_declaration"
            | b"constructor_declaration"
            | b"annotation_type_element_declaration" => {
                if let Some(scopes) = lexical.as_deref_mut() {
                    super::lexical::java_node(n, scopes, source);
                }
                bindings.type_parameters(n, source);
                owner = Some(n.start());
                let method = methods.entry(n.start()).or_default();
                method.anonymous = anonymous;
                if n.ty() == b"annotation_type_element_declaration" {
                    method.access = Access::Public;
                }
                method.nest = parents
                    .iter()
                    .find(|p| {
                        matches!(
                            p.ty(),
                            b"class_declaration"
                                | b"interface_declaration"
                                | b"enum_declaration"
                                | b"record_declaration"
                                | b"annotation_type_declaration"
                        )
                    })
                    .map(|p| p.start());
                if let Some(modifiers) = children.iter().find(|c| c.ty() == b"modifiers") {
                    for modifier in modifiers.all_children() {
                        match modifier.ty() {
                            b"public" => method.access = Access::Public,
                            b"private" => method.access = Access::Private,
                            b"protected" => method.access = Access::Protected,
                            b"default" => method.is_default = true,
                            b"static" => method.is_static = true,
                            _ => {}
                        }
                    }
                }
                if let Some(ty) = n.field(b"type") {
                    let result = bindings.type_use(ty, source);
                    method.variable_result = result.parameter.is_some();
                    method.result = with_dimensions(n, result.erased);
                }
                if let Some(params) = n.field(b"parameters") {
                    for param in code(params)
                        .filter(|p| matches!(p.ty(), b"formal_parameter" | b"spread_parameter"))
                    {
                        let Some((name, mut ty)) = formal(param, source, &bindings) else {
                            continue;
                        };
                        let spread = param.ty() == b"spread_parameter";
                        let kind = if spread {
                            method.spread = true;
                            Kind::Spread
                        } else {
                            match param
                                .field(b"type")
                                .map(|t| bindings.declared_variable_kind(t, source))
                            {
                                Some(kind @ Kind::Collection(_)) => kind,
                                _ => Kind::Parameter,
                            }
                        };
                        if let Some(body) = n.field(b"body") {
                            bindings.add(
                                text(name, source),
                                ty.erased.clone(),
                                kind,
                                body.start()..body.end(),
                            );
                        }
                        // Varargs and array spellings override the same signature.
                        if spread {
                            ty.erased.push_str("[]");
                        }
                        method.types.push(ty);
                    }
                }
            }
            b"catch_clause" => {
                if let (Some(body), Some(param)) = (
                    n.field(b"body"),
                    code(n).find(|c| c.ty() == b"catch_formal_parameter"),
                ) {
                    if let (Some(name), Some(types)) = (
                        param.field(b"name"),
                        code(param).find(|c| c.ty() == b"catch_type"),
                    ) {
                        header_name(name);
                        let types: Vec<_> = code(types)
                            .map(|ty| bindings.java_type_name(ty, source))
                            .collect();
                        let ty = if let [only] = &types[..] {
                            only.clone()
                        } else {
                            String::new()
                        };
                        bindings.add(
                            text(name, source),
                            ty,
                            Kind::Catch(types),
                            body.start()..body.end(),
                        );
                    }
                }
            }
            b"enhanced_for_statement" | b"lambda_expression" => {
                if let Some(body) = n.field(b"body") {
                    let (params, kind) = match n.ty() {
                        b"enhanced_for_statement" => (vec![n], Kind::Inferred),
                        _ => (
                            n.field(b"parameters").map_or_else(Vec::new, |list| {
                                if list.ty() == b"identifier" {
                                    vec![list]
                                } else {
                                    code(list).collect()
                                }
                            }),
                            Kind::Lambda,
                        ),
                    };
                    for param in params {
                        let Some((name, ty)) = formal(param, source, &bindings) else {
                            continue;
                        };
                        let mut ty = ty.erased;
                        if n.ty() == b"enhanced_for_statement" {
                            header_name(name);
                        }
                        let mut binding = kind.clone();
                        if ty == "var" {
                            (ty, binding) = n
                                .field(b"value")
                                .and_then(|v| bindings.iteration_binding(v, source))
                                .unwrap_or_else(|| (String::new(), binding));
                        }
                        bindings.add(text(name, source), ty, binding, body.start()..body.end());
                    }
                }
            }
            b"switch_label" => {
                let Some(&switch) = parents
                    .iter()
                    .rev()
                    .find(|p| p.ty() == b"switch_expression")
                else {
                    continue;
                };
                let selector = switch_types
                    .entry(switch.start())
                    .or_insert_with(|| bindings.switch_type(switch, &parents, source));
                // Keep unknown selectors too. A case name cannot fall back
                // to a different enum brought into scope by a static import.
                for label in children.iter().filter(|c| c.ty() == b"identifier") {
                    members
                        .switch_labels
                        .insert(label.start(), selector.clone());
                }
            }
            b"method_invocation" => {
                if let Some(method) = owner.and_then(|owner| methods.get_mut(&owner)) {
                    if let Some(call) = bindings.call(n, source, &mut names) {
                        method.calls.push(call);
                    }
                }
            }
            _ => {}
        }
        parents.push(n);
        pending.extend(children.into_iter().rev().map(|c| {
            // Methods in an anonymous body are not overloads on the
            // surrounding class, even when the symbol owner is shared.
            let nested = if c.ty() == b"class_body" {
                matches!(n.ty(), b"object_creation_expression" | b"enum_constant")
            } else {
                anonymous
            };
            (c, owner, end, nested, depth + 1)
        }));
    }
    // Visit initializers before their uses, and each receiver call before
    // the next link in a chain. Syntax traversal visits outer calls first.
    for method in methods.values_mut() {
        method.calls.sort_by_key(|call| call.name.start);
        method.calls.shrink_to_fit();
        method.types.shrink_to_fit();
    }
    let mut parameters = Vec::new();
    for (name, entries) in bindings.values {
        for b in entries {
            if !matches!(
                b.kind,
                Kind::Variable | Kind::Parameter | Kind::Collection(_) | Kind::Initializer(_)
            ) {
                parameters.push(Parameter {
                    name: name.into(),
                    ty: if matches!(b.kind, Kind::Spread) {
                        String::new()
                    } else {
                        b.ty
                    },
                    range: b.range,
                });
            }
        }
    }
    parameters.sort_by_key(|p| p.range.start);
    Facts {
        projected_source: None,
        imports: bindings.imports,
        call_names: names.finish(),
        parameters,
        methods,
        supertypes,
        members: Arc::new(members),
    }
}
