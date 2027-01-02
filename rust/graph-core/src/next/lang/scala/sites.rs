//! Facts from the same Scala tree as declarations, including cached restores.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Facts {
    pub direct: Vec<ScalaCall>,
    pub this_calls: Vec<ThisCall>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selections: Vec<Selection>,
    // Template, caller and bare expression identifier. Only matching local
    // parameterless declarations are retained after lexical shadow checks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bare: Vec<(usize, usize, Range<usize>)>,
    // Keep private fact frames byte-stable across a cache round trip.
    aliases: BTreeMap<String, Vec<LocalAlias>>,
    locals: BTreeMap<String, Vec<LocalReceiver>>,
    shadows: Bindings,
    factories: BTreeMap<String, Vec<(usize, LocalReceiver)>>,
    // Opening parenthesis to selected method name, for Factory.make().run().
    pub qualified_factories: BTreeMap<usize, usize>,
    constructors: BTreeMap<String, Vec<usize>>,
    qualified_constructors: BTreeMap<usize, (String, usize)>,
    packages: Vec<(Range<usize>, String)>,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Selection {
    pub owner: usize,
    pub caller: usize,
    pub receiver: Range<usize>,
    pub method: Range<usize>,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct LocalReceiver {
    visible: Range<usize>,
    ty: String,
    at: usize,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct LocalAlias {
    scope: Range<usize>,
    at: usize,
    target: Option<TypeName>,
}

impl Facts {
    // Script calls have no enclosing declaration to supply a package.
    // Nested clauses occupy a smaller range than their parents.
    pub(crate) fn script_package(&self, at: usize) -> &str {
        self.packages
            .iter()
            .filter(|(range, _)| range.contains(&at))
            .min_by_key(|(range, _)| range.len())
            .map_or("", |(_, path)| path.as_str())
    }

    // The chain matcher sees only the final identifier. Its end byte is
    // also the end of the parsed type, even with spaces around the dots.
    pub(crate) fn qualified_constructor(&self, end: usize) -> Option<(&str, usize)> {
        let (name, start) = self.qualified_constructors.get(&end)?;
        Some((name, *start))
    }

    pub(crate) fn constructor_sites(
        &self,
        name: &str,
        range: Range<usize>,
    ) -> impl Iterator<Item = usize> + '_ {
        self.constructors
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |at| range.contains(at))
    }

    fn shadowing_parameter(&mut self, n: Node, region: Node, src: &[u8]) {
        let Some(name) = n.field(b"name").and_then(|p| path(p, src)) else {
            return;
        };
        let Some(locals) = self.locals.get_mut(&name) else {
            return;
        };
        if !locals
            .iter()
            .any(|local| local.visible.contains(&n.start()))
        {
            return;
        }
        if let Some(ty) = n.field(b"type").and_then(outer_type) {
            if let Some(spelling) = path(ty, src) {
                locals.push(LocalReceiver {
                    visible: region.start()..region.end(),
                    ty: spelling,
                    at: ty.start(),
                });
            }
        }
    }

    // None leaves ordinary receiver inference open. Some(None) means
    // a more deeply nested binding hides the local but has no known type.
    pub(crate) fn local_receiver(&self, name: &str, at: usize) -> Option<Option<(&str, usize)>> {
        let local = self
            .locals
            .get(name)?
            .iter()
            .filter(|binding| binding.visible.contains(&at))
            .min_by_key(|binding| binding.visible.len())?;
        if self
            .shadows
            .binding(name, at)
            .is_some_and(|(start, _)| start > local.at)
        {
            return Some(None);
        }
        Some(Some((&local.ty, local.at)))
    }

    pub(crate) fn declared_result(&self, name: &str, start: usize) -> Option<(&str, usize)> {
        let (_, result) = self
            .factories
            .get(name)?
            .iter()
            .find(|(at, _)| *at == start)?;
        Some((&result.ty, result.at))
    }

    pub(crate) fn factory_result(&self, name: &str, at: usize) -> Option<(&str, usize)> {
        let mut visible = self
            .factories
            .get(name)?
            .iter()
            .map(|(_, result)| result)
            .filter(|r| r.visible.contains(&at));
        let result = visible.clone().min_by_key(|r| r.visible.len())?;
        // Overload selection belongs to the ordinary call resolver.
        if visible.any(|r| r.visible == result.visible && r.at != result.at) {
            return None;
        }
        Some((&result.ty, result.at))
    }

    // Keep block aliases with transient call sites. An alias's target
    // uses the imports visible at its definition, even inside a later block.
    pub(crate) fn type_argument<'a>(
        &'a self,
        mut ty: &'a TypeName,
        mut at: usize,
    ) -> Option<(&'a TypeName, usize)> {
        let mut remaining = self.aliases.len();
        while let [name] = ty.0.as_slice() {
            let Some(aliases) = self.aliases.get(name) else {
                break;
            };
            let visible = aliases.iter().filter(|alias| alias.scope.contains(&at));
            let Some(alias) = visible.clone().min_by_key(|alias| alias.scope.len()) else {
                break;
            };
            if visible.filter(|a| a.scope == alias.scope).count() != 1 {
                return None;
            }
            remaining = remaining.checked_sub(1)?;
            ty = alias.target.as_ref()?;
            at = alias.at;
        }
        Some((ty, at))
    }
}

// Persist file-local declarations independently of transient call sites.
// A failed site restore must not break lookup from another file.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Declarations {
    pub types: BTreeMap<usize, Declaration>,
    // A template def binds its name even when its signature is unsupported.
    // Local functions have no entry here.
    pub methods: BTreeMap<usize, MethodDeclaration>,
    pub imports: Imports,
    // A Scala 3 function outside a template has no owner to supply its package.
    #[serde(default)]
    pub function_packages: BTreeMap<usize, String>,
}

impl Declarations {
    pub(crate) fn in_block(&self, decl: &Declaration) -> bool {
        std::iter::successors(Some(decl), |d| self.types.get(&d.enclosing?))
            .any(|d| d.local_scope.is_some())
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Parameter {
    pub name: String,
    pub ty: TypeName,
    pub default: bool,
    pub repeated: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum PrivateScope {
    Template,
    This,
    Qualified(String),
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MethodDeclaration {
    // Access is known even when a parameter cannot be represented.
    pub private_to: Option<PrivateScope>,
    pub signature: Option<Method>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Method {
    pub formals: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub constrained: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bounds: Vec<TypeBound>,
    // None is a parameterless method. An explicit () is an empty list.
    pub params: Option<Vec<Parameter>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_inputs: Option<Vec<TypeName>>,
    pub abstract_decl: bool,
}

impl Method {
    pub(crate) fn parameters(&self) -> &[Parameter] {
        self.params.as_deref().unwrap_or_default()
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TypeBound<T = TypeName> {
    pub parameter: usize,
    pub kind: BoundKind,
    pub ty: T,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum BoundKind {
    Upper,
    Lower,
    Context,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Literal {
    Int(i32),
    Other(#[serde(deserialize_with = "literal_name")] LiteralName),
}

impl Literal {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Int(_) => "Int",
            Self::Other(name) => name,
        }
    }
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Argument {
    pub name: Option<String>,
    pub literal: Option<Literal>,
    // A simple argument can use the caller's declared parameter type
    // only when its nearest binding belongs to that method.
    pub parameter: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Form {
    Selected,
    Infix,
    Bare,
    Local(usize),
    Shadowed,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Receiver {
    Current,
    Qualified(Range<usize>),
    Unresolved,
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ThisCall {
    // The caller's lexical template may differ from the receiver.
    pub owner: usize,
    pub receiver: Receiver,
    pub caller: Option<usize>,
    pub method: Range<usize>,
    pub type_args: Option<Vec<TypeName>>,
    pub args: Vec<Argument>,
    pub form: Form,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Declaration {
    pub path: String,
    pub start: usize,
    pub enclosing: Option<usize>,
    // A class declared in a block is visible only in that block. It
    // is not an inherited member of the enclosing template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_scope: Option<Range<usize>>,
    pub in_package: bool,
    pub singleton: bool,
    // Abstract type members bind a name even without a known definition.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub type_members: BTreeMap<String, Option<TypeName>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub private_to: Option<PrivateScope>,
    // Preserve unknown positions without losing the other bases.
    pub parents: Vec<Option<Parent>>,
    pub formals: Vec<String>,
}

// The receiver of pkg.Product[T] is the outer path pkg.Product. Keep its
// source range so imports are evaluated where that type was written.
fn outer_type(ty: Node) -> Option<Node> {
    if ty.ty() == b"generic_type" {
        ty.field(b"type")
    } else {
        Some(ty)
    }
}

fn constructed(n: Node) -> Option<Node> {
    (n.ty() == b"instance_expression")
        .then(|| expressions(n).next())
        .flatten()
        .and_then(outer_type)
}

fn path(n: Node, src: &[u8]) -> Option<String> {
    let mut parts = Vec::new();
    let mut stack = vec![n];
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"identifier" | b"type_identifier" => {
                parts.push(std::str::from_utf8(node.text(src)).ok()?);
            }
            b"package_identifier" | b"stable_identifier" | b"stable_type_identifier" => {
                stack.extend(node.children().into_iter().rev());
            }
            b"block_comment" | b"comment" => {}
            _ => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("."))
}

// Resolve explicit and wildcard imports at their lexical scope and source
// position once all candidate types in the workspace are known.
pub(crate) type Imports = BTreeMap<String, Vec<Import>>;

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Import {
    pub visible: Range<usize>,
    pub target: String,
    pub excluded: Vec<String>,
    #[serde(default)]
    pub block_local: bool,
}

fn import(n: Node, region: Node, scope: &str, src: &[u8], imports: &mut Imports) {
    let mut bind = |name: String, target: String, excluded: Vec<String>| {
        imports
            .entry(qualified(scope, name))
            .or_default()
            .push(Import {
                visible: n.end()..region.end(),
                target,
                excluded,
                block_local: matches!(region.ty(), b"block" | b"indented_block"),
            });
    };
    // Commas between import paths are direct children. A selector
    // list has its own commas and belongs to just one path.
    for clause in n.all_children().split(|node| node.ty() == b",") {
        import_clause(clause, src, &mut bind);
    }
}

fn import_clause(clause: &[Node], src: &[u8], bind: &mut impl FnMut(String, String, Vec<String>)) {
    let mut prefix = String::new();
    for &child in clause {
        if matches!(child.ty(), b"import" | b"." | b"comment" | b"block_comment") {
            continue;
        }
        if child.ty() == b"namespace_wildcard" {
            bind("*".into(), prefix, vec![]);
            return;
        }
        if child.ty() == b"namespace_selectors" {
            let mut excluded = Vec::new();
            let mut wildcard = false;
            for item in expressions(child) {
                if item.ty() == b"namespace_wildcard" {
                    wildcard = true;
                    continue;
                }
                let Some(name) = path(item.field(b"name").unwrap_or(item), src) else {
                    continue;
                };
                // A renamed or hidden selector is excluded from this
                // import's wildcard, including when the alias is _.
                let alias = if let Some(node) = item.field(b"alias") {
                    excluded.push(name.clone());
                    let Some(alias) = path(node, src) else {
                        continue;
                    };
                    alias
                } else {
                    name.clone()
                };
                bind(alias, qualified(&prefix, name), vec![]);
            }
            if wildcard {
                bind("*".into(), prefix, excluded);
            }
            return;
        }
        let Some(part) = path(child, src) else { return };
        prefix = qualified(&prefix, part);
    }
    if let Some((_, name)) = prefix.rsplit_once('.') {
        bind(name.to_owned(), prefix, vec![]);
    }
}

// Keep each parsed type name separate so a formal can be substituted in
// both A and List[A] without rewriting unrelated identifiers or comments.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct TypeName(pub Vec<String>);

fn type_name(n: Node, src: &[u8]) -> TypeName {
    let mut parts = Vec::new();
    let mut todo = vec![n];
    while let Some(part) = todo.pop() {
        match part.ty() {
            b"generic_type" | b"type_arguments" => {
                todo.extend(part.all_children().into_iter().rev());
            }
            b"tuple_type" if !part.has_error() => {
                if let Some(inner) = only_expression(part) {
                    todo.push(inner);
                } else {
                    todo.extend(part.all_children().into_iter().rev());
                }
            }
            b"comment" | b"block_comment" => {}
            _ => {
                let written = path(part, src)
                    .unwrap_or_else(|| String::from_utf8_lossy(part.text(src)).into_owned());
                // Keep qualifiers until lookup. A local Int can shadow
                // the simple name without changing scala.Int.
                parts.push(written);
            }
        }
    }
    TypeName(parts)
}

fn formals(n: Node, src: &[u8]) -> Vec<String> {
    n.field(b"type_parameters")
        .into_iter()
        .flat_map(expressions)
        .filter(|n| n.ty() == b"identifier")
        .filter_map(|n| path(n, src))
        .collect()
}

// Bounds follow their parameter in the parsed list. Keep the position
// even when a later declaration spells that parameter differently.
fn type_bounds(n: Node, src: &[u8]) -> Option<Vec<TypeBound>> {
    let mut bounds = Vec::new();
    let Some(list) = n.field(b"type_parameters") else {
        return Some(bounds);
    };
    if list.has_error() {
        return None;
    }
    let mut count = 0usize;
    for child in expressions(list) {
        let kind = match child.ty() {
            b"identifier" => {
                count += 1;
                continue;
            }
            b"upper_bound" => BoundKind::Upper,
            b"lower_bound" => BoundKind::Lower,
            b"context_bound" => BoundKind::Context,
            _ => return None,
        };
        let mut parts = expressions(child);
        let ty = type_name(parts.next()?, src);
        if parts.next().is_some() {
            return None;
        }
        bounds.push(TypeBound {
            parameter: count.checked_sub(1)?,
            kind,
            ty,
        });
    }
    Some(bounds)
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Parent {
    pub name: String,
    pub args: Vec<TypeName>,
}

fn parents(n: Node, src: &[u8]) -> Vec<Option<Parent>> {
    let Some(clause) = n.field(b"extend") else {
        return Vec::new();
    };
    // A Scala 2 early initializer is the first braced block before
    // "with". Its members and their types are not parents.
    let mut types = expressions(clause)
        .filter(|n| n.ty() != b"arguments")
        .peekable();
    if types.peek().is_some_and(|n| {
        n.ty() == b"structural_type" && n.all_children().first().is_some_and(|c| c.ty() == b"{")
    }) {
        types.next();
    }
    let mut parents: Vec<_> = types
        .map(|child| {
            if child.has_error() {
                return None;
            }
            let ty = outer_type(child)?;
            let args = child
                .field(b"type_arguments")
                .into_iter()
                .flat_map(expressions)
                .map(|arg| type_name(arg, src))
                .collect();
            Some(Parent {
                name: path(ty, src)?,
                args,
            })
        })
        .collect();
    if parents.is_empty() || clause.has_error() {
        // Even a recovered parent list may have a missing final mixin.
        parents.push(None);
    }
    parents
}

// The keyword is an unnamed token. The qualifier and comments are named
// children, so whitespace and comments cannot change accessibility.
fn private_to(children: &[Node], src: &[u8]) -> Option<PrivateScope> {
    let access = children
        .iter()
        .find(|n| n.ty() == b"modifiers")?
        .child(b"access_modifier")?;
    if !access.all_children().iter().any(|n| n.ty() == b"private") {
        return None;
    }
    let Some(qualifier) = access.child(b"access_qualifier") else {
        return Some(PrivateScope::Template);
    };
    Some(
        match qualifier.child(b"identifier").and_then(|id| path(id, src)) {
            Some(name) if name != "this" => PrivateScope::Qualified(name),
            _ => PrivateScope::This,
        },
    )
}

fn method(n: Node, src: &[u8]) -> Option<Method> {
    let (params, result_inputs) = match n.field(b"parameters") {
        Some(list) => (Some(parameters(list, src)?), None),
        None => (None, function_inputs(n, src)),
    };
    let bounds = type_bounds(n, src);
    Some(Method {
        params,
        result_inputs,
        formals: formals(n, src),
        constrained: bounds.as_ref().is_none_or(|b| !b.is_empty()),
        bounds: bounds.unwrap_or_default(),
        abstract_decl: n.ty() == b"function_declaration",
    })
}

// The declared result takes precedence over the body. Without an annotation,
// only a lambda with a known input list establishes a function value.
fn function_inputs(n: Node, src: &[u8]) -> Option<Vec<TypeName>> {
    if let Some(mut ty) = n.field(b"return_type") {
        while ty.ty() == b"tuple_type" {
            ty = only_expression(ty)?;
        }
        if ty.ty() != b"function_type"
            || ty.has_error()
            || ty.all_children().iter().any(|c| c.ty() == b"?=>")
        {
            return None;
        }
        return Some(
            expressions(ty.field(b"parameter_types")?)
                .map(|input| type_name(input, src))
                .collect(),
        );
    }
    let mut body = unwrap_parens(n.field(b"body")?)?;
    if body.ty() == b"block" {
        body = unwrap_parens(only_expression(body)?)?;
    }
    if body.ty() != b"lambda_expression" || body.has_error() {
        return None;
    }
    let params = body.field(b"parameters")?;
    if params.ty() != b"bindings" {
        return None;
    }
    expressions(params)
        .map(|p| Some(type_name(p.field(b"type")?, src)))
        .collect()
}

fn parameters(params: Node, src: &[u8]) -> Option<Vec<Parameter>> {
    params
        .children()
        .into_iter()
        .filter(|p| p.ty() == b"parameter")
        .map(|p| {
            let mut ty = p.field(b"type")?;
            let repeated = ty.ty() == b"repeated_parameter_type";
            if repeated {
                ty = ty.field(b"type")?;
            }
            let name = path(p.field(b"name")?, src)?;
            Some(Parameter {
                name,
                ty: type_name(ty, src),
                default: p.field(b"default_value").is_some(),
                repeated,
            })
        })
        .collect()
}

fn expressions(n: Node) -> impl Iterator<Item = Node> {
    n.children()
        .into_iter()
        .filter(|child| !matches!(child.ty(), b"block_comment" | b"comment"))
}

fn only_expression(n: Node) -> Option<Node> {
    let mut children = expressions(n);
    let first = children.next()?;
    children.next().is_none().then_some(first)
}

fn unwrap_parens(mut n: Node) -> Option<Node> {
    while n.ty() == b"parenthesized_expression" {
        n = only_expression(n)?;
    }
    Some(n)
}

// A sign can belong to the integer token or to a separate prefix node.
// Only fold unary signs around a parsed literal, never a general expression.
fn integer_literal(mut value: Node, src: &[u8]) -> Option<Literal> {
    let mut negative = false;
    while value.ty() == b"prefix_expression" {
        let mut children = value
            .all_children()
            .into_iter()
            .filter(|c| !matches!(c.ty(), b"comment" | b"block_comment"));
        match children.next()?.ty() {
            b"-" => negative = !negative,
            b"+" => {}
            _ => return None,
        }
        value = unwrap_parens(children.next()?)?;
        if children.next().is_some() {
            return None;
        }
    }
    if value.ty() != b"integer_literal" {
        return None;
    }
    let token = std::str::from_utf8(value.text(src)).ok()?;
    if token.ends_with(['l', 'L']) {
        return Some(Literal::Other("Long"));
    }
    let digits = if let Some(unsigned) = token.strip_prefix('-') {
        negative = !negative;
        unsigned
    } else {
        token
    };
    let compact;
    let digits = if digits.contains('_') {
        compact = digits.replace('_', "");
        compact.as_str()
    } else {
        digits
    };
    // A hexadecimal Int denotes a 32-bit pattern. Decimal -2147483648
    // needs its sign applied before checking the signed range.
    let value = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        i64::from(u32::from_str_radix(hex, 16).ok()? as i32)
    } else {
        i64::from(digits.parse::<u32>().ok()?)
    };
    let signed = if negative { -value } else { value };
    Some(Literal::Int(i32::try_from(signed).ok()?))
}

fn argument(mut value: Node, src: &[u8]) -> Option<Argument> {
    let mut name = None;
    if value.ty() == b"assignment_expression" {
        name = Some(path(value.field(b"left")?, src)?);
        value = value.field(b"right")?;
    }
    let value = unwrap_parens(value)?;
    let literal = match value.ty() {
        b"string" => Some(Literal::Other("String")),
        b"boolean_literal" => Some(Literal::Other("Boolean")),
        b"character_literal" => Some(Literal::Other("Char")),
        b"integer_literal" | b"prefix_expression" => integer_literal(value, src),
        b"floating_point_literal" => Some(Literal::Other(
            if matches!(value.text(src).last(), Some(b'F' | b'f')) {
                "Float"
            } else {
                "Double"
            },
        )),
        _ => None,
    };
    let parameter = (value.ty() == b"identifier")
        .then(|| path(value, src))
        .flatten();
    Some(Argument {
        name,
        literal,
        parameter,
    })
}

// A qualified self can only name one enclosing template. Keep malformed
// paths distinct from ordinary infix calls so they cannot fall back by name.
fn this_receiver(n: Node, src: &[u8]) -> Option<Receiver> {
    let n = unwrap_parens(n)?;
    match n.ty() {
        b"identifier" if n.text(src) == b"this" => Some(Receiver::Current),
        b"field_expression" if n.field(b"field")?.text(src) == b"this" => {
            let qualifier = n.field(b"value")?;
            Some(if !n.has_error() && qualifier.ty() == b"identifier" {
                Receiver::Qualified(qualifier.start()..qualifier.end())
            } else {
                Receiver::Unresolved
            })
        }
        _ => None,
    }
}

// In `this save(1).toInt` the selection belongs to the right operand.
// Follow only its receiver or callee, never the selection's arguments.
pub(super) fn infix_arguments(mut right: Node) -> Option<Node> {
    loop {
        right = match right.ty() {
            b"parenthesized_expression" | b"tuple_expression" | b"unit" => return Some(right),
            b"field_expression" => right.field(b"value")?,
            b"call_expression" | b"generic_function" => right.field(b"function")?,
            _ => return None,
        };
    }
}

fn right_associative(operator: Node, src: &[u8]) -> bool {
    let name = operator.text(src);
    name.strip_suffix(b"`").unwrap_or(name).ends_with(b":")
}

fn this_method(owner: usize, caller: Option<usize>, call: Node, src: &[u8]) -> Option<ThisCall> {
    let mut type_args = None;
    let (field, args, form, receiver) = if call.ty() == b"infix_expression" {
        let op = call.field(b"operator")?;
        let left = call.field(b"left")?;
        let right = call.field(b"right")?;
        let (receiver, args) = if right_associative(op, src) {
            (this_receiver(right, src)?, vec![left])
        } else {
            let receiver = this_receiver(left, src)?;
            let args =
                infix_arguments(right).map_or_else(|| vec![right], |n| expressions(n).collect());
            (receiver, args)
        };
        (op, args, Form::Infix, receiver)
    } else {
        let arguments = call.field(b"arguments")?;
        if arguments.ty() != b"arguments" || arguments.has_error() {
            return None;
        }
        let mut head = call.field(b"function")?;
        if head.ty() == b"generic_function" {
            // An unreadable list is still explicit. Never treat it as a
            // call that may infer its types or select a plain method.
            type_args = Some(
                head.child(b"type_arguments")
                    .filter(|list| !list.has_error())
                    .into_iter()
                    .flat_map(expressions)
                    .map(|arg| type_name(arg, src))
                    .collect(),
            );
            head = head.field(b"function")?;
        }
        let (field, form, receiver) = match head.ty() {
            b"field_expression" if !head.has_error() => (
                head.field(b"field")?,
                Form::Selected,
                this_receiver(head.field(b"value")?, src)?,
            ),
            b"identifier" => (head, Form::Bare, Receiver::Current),
            _ => return None,
        };
        (field, expressions(arguments).collect(), form, receiver)
    };
    if !matches!(field.ty(), b"identifier" | b"operator_identifier") {
        return None;
    }
    Some(ThisCall {
        owner,
        receiver,
        caller,
        method: field.start()..field.end(),
        type_args,
        args: args
            .into_iter()
            .map(|a| argument(a, src))
            .collect::<Option<_>>()?,
        form,
    })
}

fn qualified(prefix: &str, name: String) -> String {
    if prefix.is_empty() {
        name
    } else {
        format!("{prefix}.{name}")
    }
}

// A binding is visible only in its own lexical region. Keep the regions
// independently of the current caller: a nested def can close over a value.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
struct Bindings(BTreeMap<String, Vec<(Range<usize>, Form)>>);

impl Bindings {
    fn collect(&mut self, n: Node, scope: Node, local: bool, src: &[u8]) {
        let mut visible = scope.start()..scope.end();
        let pattern = match n.ty() {
            b"function_definition" if local => n.field(b"name"),
            b"parameter" | b"class_parameter" | b"val_declaration" | b"var_declaration" => {
                n.field(b"name")
            }
            b"val_definition" | b"var_definition" | b"case_clause" => n.field(b"pattern"),
            b"lambda_expression" => n.field(b"parameters"),
            b"enumerator" => {
                // A generator does not bind its own right-hand side.
                visible.start = n.end();
                expressions(n).next().filter(|p| p.ty() != b"guard")
            }
            _ => None,
        };
        let Some(pattern) = pattern else { return };
        let mut todo = vec![pattern];
        while let Some(p) = todo.pop() {
            match p.ty() {
                b"identifier" => {
                    if let Some(name) = path(p, src) {
                        let form = if n.ty() == b"function_definition" {
                            Form::Local(n.start())
                        } else {
                            Form::Shadowed
                        };
                        self.0
                            .entry(name)
                            .or_default()
                            .push((visible.clone(), form));
                    }
                }
                b"binding" => todo.extend(p.field(b"name")),
                b"bindings"
                | b"tuple_pattern"
                | b"case_class_pattern"
                | b"typed_pattern"
                | b"capture_pattern"
                | b"infix_pattern"
                | b"alternative_pattern" => todo.extend(expressions(p)),
                _ => {}
            }
        }
    }

    fn binding(&self, name: &str, at: usize) -> Option<(usize, Form)> {
        self.0
            .get(name)?
            .iter()
            .filter(|(range, _)| range.contains(&at))
            .min_by_key(|(range, _)| range.len())
            .map(|(scope, form)| (scope.start, *form))
    }
}

pub(in crate::syntax) fn collect(root: Node, src: &[u8]) -> (Exclusions, Box<Declarations>) {
    collect_view(root, src, true)
}

fn collect_view(root: Node, src: &[u8], routed: bool) -> (Exclusions, Box<Declarations>) {
    let mut facts = Facts::default();
    let mut declarations = Box::<Declarations>::default();
    let mut packages = vec![(root.start()..root.end(), String::new())];
    let mut bindings = Bindings::default();
    let mut parameters = Vec::new();
    let mut parameterless = std::collections::HashSet::new();
    let mut todo = vec![(root, None, 0, None, root)];
    while let Some((n, mut owner, mut package, mut caller, mut region)) = todo.pop() {
        let children = n.children();
        if let Some(name) = scala_callee(n, &children) {
            let infix = n.ty() == b"infix_expression";
            // In x op: (y), the parentheses enclose the receiver, not
            // an argument list for a direct call on x.
            if !infix || !right_associative(name, src) {
                facts.direct.push(ScalaCall {
                    name: name.start()..name.end(),
                    infix,
                });
            }
        }
        let scope = owner
            .and_then(|at| declarations.types.get(&at))
            .map_or(&packages[package].1, |ty| &ty.path);
        if matches!(
            n.ty(),
            b"case_clause" | b"lambda_expression" | b"for_expression"
        ) {
            region = n;
        }
        // A field initializer can contain local defs without an enclosing
        // method. A nested template starts its own member scope.
        let in_template = region.ty() == b"template_body";
        if matches!(n.ty(), b"function_definition" | b"function_declaration") {
            let result = n.field(b"return_type").and_then(outer_type);
            if let (Some(name), Some(ty)) = (n.field(b"name").and_then(|p| path(p, src)), result) {
                if let Some(spelling) = path(ty, src) {
                    facts.factories.entry(name).or_default().push((
                        n.start(),
                        LocalReceiver {
                            visible: region.start()..region.end(),
                            ty: spelling,
                            at: ty.start(),
                        },
                    ));
                }
            }
        }
        if owner.is_some() || caller.is_some() {
            bindings.collect(n, region, !in_template, src);
        }
        match n.ty() {
            b"block" | b"indented_block" | b"template_body" => region = n,
            b"import_declaration" => import(n, region, scope, src, &mut declarations.imports),
            b"binding" | b"parameter" => parameters.push((n, region)),
            // A primary constructor parameter is in scope throughout the
            // class body, including inside methods with the same name as
            // the method they invoke on the parameter.
            b"class_parameter" if routed && region.ty() == b"class_definition" => {
                if let (Some(name), Some(ty), Some(class)) = (
                    n.field(b"name").and_then(|p| path(p, src)),
                    n.field(b"type").filter(|t| t.ty() == b"type_identifier"),
                    owner.and_then(|at| declarations.types.get(&at)),
                ) {
                    if let Some(spelling) = path(ty, src).filter(|s| !class.formals.contains(s)) {
                        facts.locals.entry(name).or_default().push(LocalReceiver {
                            visible: n.end()..region.end(),
                            ty: spelling,
                            at: ty.start(),
                        });
                    }
                }
            }
            b"val_definition" | b"var_definition" if !in_template => {
                let ty = n
                    .field(b"type")
                    .map_or_else(|| n.field(b"value").and_then(constructed), outer_type);
                if let (Some(name), Some(ty)) = (n.field(b"pattern").and_then(|p| path(p, src)), ty)
                {
                    if let Some(spelling) = path(ty, src) {
                        facts.locals.entry(name).or_default().push(LocalReceiver {
                            visible: n.end()..region.end(),
                            ty: spelling,
                            at: ty.start(),
                        });
                    }
                }
            }
            b"field_expression" => {
                if let Some(call) = n.field(b"value").filter(|v| v.ty() == b"call_expression") {
                    let method = call.field(b"function").and_then(|f| f.field(b"field"));
                    if let (Some(method), Some(args)) = (method, call.field(b"arguments")) {
                        facts
                            .qualified_factories
                            .insert(args.start(), method.start());
                    }
                }
            }
            b"instance_expression" => {
                if let Some((ty, name)) = constructed(n).and_then(|ty| Some((ty, path(ty, src)?))) {
                    if name.contains('.') {
                        facts
                            .qualified_constructors
                            .insert(ty.end(), (name.clone(), ty.start()));
                    }
                    facts.constructors.entry(name).or_default().push(ty.start());
                }
            }
            b"class_definition" | b"trait_definition" | b"object_definition" => {
                let name = n.field(b"name").and_then(|name| path(name, src));
                owner = name.map(|name| qualified(scope, name)).map(|path| {
                    declarations.types.insert(
                        n.start(),
                        Declaration {
                            path,
                            start: n.start(),
                            enclosing: owner,
                            local_scope: matches!(region.ty(), b"block" | b"indented_block")
                                .then(|| region.start()..region.end()),
                            in_package: package != 0,
                            singleton: n.ty() == b"object_definition",
                            type_members: BTreeMap::new(),
                            private_to: private_to(&children, src),
                            parents: parents(n, src),
                            formals: formals(n, src),
                        },
                    );
                    n.start()
                });
                region = n;
                caller = None;
            }
            b"type_definition" => {
                if let (Some(decl), Some(name)) = (
                    owner.and_then(|at| declarations.types.get_mut(&at)),
                    n.field(b"name").and_then(|id| path(id, src)),
                ) {
                    let alias = n
                        .field(b"type")
                        .filter(|ty| !ty.has_error() && n.field(b"type_parameters").is_none())
                        .map(|ty| type_name(ty, src));
                    if in_template {
                        decl.type_members
                            .entry(name)
                            .and_modify(|ty| *ty = None)
                            .or_insert(alias);
                    } else if matches!(region.ty(), b"block" | b"indented_block") {
                        facts.aliases.entry(name).or_default().push(LocalAlias {
                            scope: region.start()..region.end(),
                            at: n.start(),
                            target: alias,
                        });
                    }
                }
            }
            b"function_definition" if owner.is_none() => {
                declarations
                    .function_packages
                    .insert(n.start(), packages[package].1.clone());
                region = n;
                caller = Some(n.start());
            }
            b"function_definition" | b"function_declaration" if owner.is_some() => {
                if in_template {
                    if routed && n.child(b"parameters").is_none() {
                        if let (Some(class), Some(name)) = (owner, n.field(b"name")) {
                            parameterless.insert((class, name.text(src)));
                        }
                    }
                    declarations.methods.insert(
                        n.start(),
                        MethodDeclaration {
                            private_to: private_to(&children, src),
                            signature: method(n, src),
                        },
                    );
                }
                region = n;
                caller = Some(n.start());
            }
            b"call_expression" | b"infix_expression" => {
                if let Some(site) = owner.and_then(|at| this_method(at, caller, n, src)) {
                    facts.this_calls.push(site);
                }
            }
            _ => {}
        }
        // Recovery nodes can still contain complete invocation subtrees.
        for child in children {
            if child.ty() == b"package_clause" {
                if let Some(name) = child.field(b"name").and_then(|n| path(n, src)) {
                    let body = child.field(b"body");
                    let range = body.map_or(child.end()..n.end(), |b| b.start()..b.end());
                    packages.push((range, qualified(&packages[package].1, name)));
                    if let Some(body) = body {
                        todo.push((body, None, packages.len() - 1, None, body));
                    } else {
                        package = packages.len() - 1;
                    }
                    continue;
                }
            }
            // In a value position, a bare reference to a parameterless
            // def invokes it. A selector, pattern, argument label, operator
            // or function position has its own binding rules.
            if routed && child.ty() == b"identifier" && !n.has_error() {
                let value = match n.ty() {
                    b"function_definition" | b"lambda_expression" => n
                        .field(b"body")
                        .is_some_and(|body| body.start() == child.start()),
                    b"if_expression"
                    | b"prefix_expression"
                    | b"parenthesized_expression"
                    | b"arguments"
                    | b"return_expression"
                    | b"tuple_expression"
                    | b"block" => true,
                    b"infix_expression" => n
                        .field(b"operator")
                        .is_some_and(|op| op.start() != child.start()),
                    b"val_definition" | b"var_definition" => n
                        .field(b"value")
                        .is_some_and(|v| v.start() == child.start()),
                    _ => false,
                };
                if let (true, Some(class), Some(caller)) = (value, owner, caller) {
                    facts.bare.push((class, caller, child.start()..child.end()));
                }
            }
            // Only a standalone selection can be a parameterless call.
            // Applied methods and assignments have their own syntax.
            if routed
                && child.ty() == b"field_expression"
                && !child.has_error()
                && !matches!(
                    n.ty(),
                    b"call_expression"
                        | b"generic_function"
                        | b"assignment_expression"
                        | b"postfix_expression"
                )
            {
                if let (Some(owner), Some(caller), Some(receiver), Some(method)) = (
                    owner,
                    caller,
                    child.field(b"value").filter(|v| v.ty() == b"identifier"),
                    child.field(b"field").filter(|v| v.ty() == b"identifier"),
                ) {
                    facts.selections.push(Selection {
                        owner,
                        caller,
                        receiver: receiver.start()..receiver.end(),
                        method: method.start()..method.end(),
                    });
                }
            }
            // A new anonymous template introduces a different this.
            let nested = n.ty() == b"instance_expression" && child.ty() == b"template_body";
            todo.push((
                child,
                if nested { None } else { owner },
                package,
                caller,
                region,
            ));
        }
    }
    // Keep only references to the caller's own parameters. In particular,
    // a nested pattern, lambda or local may bind the same name.
    facts.bare.retain(|(owner, _, span)| {
        let token = &src[span.clone()];
        parameterless.contains(&(*owner, token))
            && std::str::from_utf8(token)
                .is_ok_and(|name| bindings.binding(name, span.start).is_none())
    });
    facts.selections.retain(|s| {
        let Ok(name) = std::str::from_utf8(&src[s.receiver.clone()]) else { return false };
        matches!(bindings.binding(name, s.method.start), Some((at, Form::Shadowed)) if at == s.caller)
    });
    for call in &mut facts.this_calls {
        for arg in &mut call.args {
            if let Some(name) = &arg.parameter {
                let binding = bindings.binding(name, call.method.start);
                if !matches!(binding, Some((start, Form::Shadowed)) if Some(start) == call.caller) {
                    arg.parameter = None;
                }
            }
        }
        if call.form == Form::Bare {
            if let Ok(name) = std::str::from_utf8(&src[call.method.clone()]) {
                call.form = bindings
                    .binding(name, call.method.start)
                    .map_or(Form::Bare, |(_, form)| form);
            }
        }
    }
    // The stack can visit a lambda or nested def before the local it
    // shadows. Match typed parameters only after collecting every local.
    if !facts.locals.is_empty() {
        for (parameter, region) in parameters {
            facts.shadowing_parameter(parameter, region, src);
        }
    }
    // Retain only names for which an inner binding can hide a typed local.
    for (name, scopes) in bindings.0 {
        if scopes.len() > 1 && facts.locals.contains_key(&name) {
            facts.shadows.0.insert(name, scopes);
        }
    }
    // Infix operators follow their left operand, which can itself be a
    // call. Both resolvers search by the callee's byte offset.
    facts.direct.sort_unstable_by_key(|site| site.name.start);
    facts
        .this_calls
        .sort_unstable_by_key(|site| site.method.start);
    if packages.len() > 1 {
        facts.packages = packages;
    }
    (Exclusions::ScalaCalls(Box::new(facts)), declarations)
}

type LiteralName = &'static str;

fn literal_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<&'static str, D::Error> {
    let value = <String as serde::Deserialize>::deserialize(d)?;
    ["Long", "String", "Boolean", "Char", "Float", "Double"]
        .into_iter()
        .find(|s| *s == value)
        .ok_or_else(|| serde::de::Error::custom("invalid cached literal name"))
}

#[test]
fn scala_constructor_parameters_and_selections_obey_scope() {
    let src = br#"
class Service(repo: Repo) {
  def save(i: Int) = repo.save(i)
  def shadow(repo: Other) = repo.save(0)
  def local(i: Int) = { val repo = new Local(); repo.save(1) }
  def read(p: Point) = p.norm + p.scaled(2).x
  def masked(p: Point, xs: List[Other]) = xs.map(p => p.norm)
  def readLocal(p: Point) = { val q = p; { val p = new Other(); p.norm } }
}
class Generic[Repo](repo: Repo) { def use(i: Int) = repo.save(3) }
"#;
    let grammar = unsafe { crate::syntax::tree_sitter_scala() };
    let tree = crate::syntax::Parser::new(grammar)
        .parse(src)
        .expect("valid Scala source");
    // The tree outlives both traversals.
    let root = unsafe { crate::syntax::ts_tree_root_node(tree.0) };
    let Exclusions::ScalaCalls(facts) = collect_view(root, src, true).0 else {
        panic!("Scala facts")
    };
    let source = std::str::from_utf8(src).unwrap();
    let receiver = |call: &str| {
        facts
            .local_receiver("repo", source.find(call).unwrap())
            .flatten()
            .map(|(ty, _)| ty)
    };
    assert_eq!(receiver("repo.save(i)"), Some("Repo"));
    assert_eq!(receiver("repo.save(0)"), Some("Other"));
    assert_eq!(receiver("repo.save(1)"), Some("Local"));
    assert_eq!(receiver("repo.save(3)"), None);
    assert_eq!(facts.selections.len(), 1);
    assert_eq!(
        facts.selections[0].method.start,
        source.find("norm").unwrap()
    );
    let encoded = serde_json::to_vec(&facts).unwrap();
    assert_eq!(*facts, serde_json::from_slice::<Facts>(&encoded).unwrap());

    let Exclusions::ScalaCalls(original) = collect_view(root, src, false).0 else {
        panic!("Scala facts")
    };
    assert!(original.selections.is_empty());
    assert!(original
        .local_receiver("repo", source.find("repo.save(i)").unwrap())
        .is_none());
}

#[test]
fn scala_bare_parameterless_def_requires_unshadowed_value_position() {
    let src = br#"abstract class Box {
  def empty: Boolean
  def get: Int
  def value: Int = if (empty) 0 else get
  def local: Int = { val get = 1; get }
  def hidden(get: Int): Int = get
  def other(box: Box): Int = box.get
  def call(): Int = 1
  def explicit: Int = call()
}
"#;
    let grammar = unsafe { crate::syntax::tree_sitter_scala() };
    let tree = crate::syntax::Parser::new(grammar)
        .parse(src)
        .expect("Scala source");
    let root = unsafe { crate::syntax::ts_tree_root_node(tree.0) };
    for routed in [true, false] {
        let Exclusions::ScalaCalls(facts) = collect_view(root, src, routed).0 else {
            panic!("Scala facts")
        };
        let mut names: Vec<_> = facts
            .bare
            .iter()
            .map(|(_, _, span)| &src[span.clone()])
            .collect();
        names.sort();
        if routed {
            assert_eq!(names, [b"empty".as_slice(), b"get".as_slice()]);
        } else {
            assert!(names.is_empty());
        }
    }
}
