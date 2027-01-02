//! Lexical namespace declarations. A name here is assembled from the
//! grammar's identifier tokens, including when comments separate them.
use super::*;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

fn line(node: Node) -> usize {
    unsafe { ts_node_start_point(node).row as usize + 1 }
}

/// PHP and C++ name nodes contain separators and comments as well as
/// identifiers. Reject a recovered or unrecognized name as a whole.
pub(super) fn path(node: Node, src: &[u8]) -> Option<String> {
    if node.has_error() {
        return None;
    }
    let mut name = String::new();
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        match n.ty() {
            b"qualified_name"
            | b"namespace_name_as_prefix"
            | b"namespace_name"
            | b"nested_namespace_specifier"
            | b"qualified_identifier" => {
                pending.extend(n.children().into_iter().rev());
            }
            // A C++ template-id contributes its base to the qualified
            // path. Its arguments are type references, never path segments.
            b"template_type" | b"template_function" => pending.push(n.field(b"name")?),
            b"namespace_identifier"
            | b"name"
            | b"identifier"
            | b"type_identifier"
            | b"field_identifier" => {
                let part = std::str::from_utf8(n.text(src)).ok()?;
                if part.is_empty() {
                    return None;
                }
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(part);
            }
            b"comment" => {}
            _ => return None,
        }
    }
    (!name.is_empty()).then_some(name)
}

fn entity(decl: Node, name: String, src: &[u8], end: usize, end_line: usize) -> Entity {
    let block = String::from_utf8_lossy(&src[decl.start()..end]);
    let mut e = Entity {
        kind: "namespace".into(),
        signature: decl.signature(src),
        name_line: declaration_name_line(decl, &name, src),
        name,
        start_line: line(decl),
        end_line,
        source_start_byte: decl.start(),
        source_end_byte: end,
        body_hash: hash(&normalize(&block)),
        ..Default::default()
    };
    e.fingerprint = fingerprint(&e, &block);
    e
}

#[derive(Debug, Default)]
pub(crate) struct Sites {
    pub php: Vec<Section>,
    pub laravel: Option<Box<super::laravel::Facts>>,
    pub php_returns: HashMap<usize, PhpReturn>,
    pub using: Vec<Using>,
    pub forwards: HashMap<String, usize>,
    pub cpp_prototypes: HashSet<String>,
    pub includes: Vec<Include>,
    pub named: bool,
    pub class_alias_lines: Vec<usize>,
    // No entry for a class without bases. None for a forward declaration
    // or a clause that cannot establish all non-dependent base names.
    pub bases: HashMap<usize, Option<Vec<String>>>,
    calls: Vec<Call>,
    pub variables: HashMap<String, Vec<Variable>>,
    pub signatures: HashMap<usize, Vec<(bool, String)>>,
    // Signature references can omit a primitive or strip a pointer. Such
    // a list is not evidence for matching an argument list.
    opaque_parameters: HashSet<usize>,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub at: usize,
    pub path: String,
    pub construction: bool,
    pub shadowed: bool,
    pub arity: Option<u16>,
    // Identifier spans only. A partial argument list cannot establish
    // all the namespaces that participate in argument-dependent lookup.
    pub arguments: Box<[Range<usize>]>,
}

impl Call {
    pub(crate) fn name(&self) -> &str {
        self.path.rsplit('.').next().unwrap_or(&self.path)
    }
}

#[derive(Debug)]
pub(crate) struct Variable {
    pub span: Range<usize>,
    // An unknown initializer still hides an outer declaration.
    pub path: Option<String>,
    pub kind: VariableKind,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum VariableKind {
    Parameter,
    Local,
    Construction,
    Call,
}

#[derive(Debug, Default)]
pub(crate) struct Section {
    pub span: Range<usize>,
    pub name: String,
    pub imports: Vec<PhpImport>,
    pub bindings: HashMap<String, Vec<PhpBinding>>,
    blocks: Vec<PhpBlock>,
}

#[derive(Debug)]
pub(crate) struct PhpReturn {
    pub path: String,
    pub guarded_after: Option<usize>,
}

#[derive(Debug)]
struct PhpBlock {
    parent: Option<usize>,
    end: usize,
    // A write in one arm of an if cannot reach a sibling arm.
    join: usize,
    loop_start: Option<usize>,
}

impl Section {
    pub(crate) fn reaching_write<'a>(
        &self,
        writes: &'a [PhpBinding],
        at: usize,
    ) -> Option<&'a PhpBinding> {
        let end = writes.partition_point(|w| w.at <= at);
        'writes: for write in writes[..end].iter().rev() {
            let mut block = write.block;
            while let Some(id) = block {
                let scope = &self.blocks[id];
                if (scope.end..scope.join).contains(&at) {
                    continue 'writes;
                }
                block = scope.parent;
            }
            // After a join this write can invalidate an older owner, but
            // cannot establish a new one on every path to the call.
            return write
                .block
                .is_none_or(|id| at < self.blocks[id].end)
                .then_some(write);
        }
        None
    }
}

#[derive(Debug)]
pub(crate) struct PhpBinding {
    pub at: usize,
    pub value: Option<PhpValue>,
    block: Option<usize>,
}

#[derive(Debug)]
pub(crate) enum PhpValue {
    Constructor(String),
    Factory(String),
}

#[derive(Debug)]
pub(crate) struct Include {
    pub at: usize,
    pub path: String,
}

#[derive(Debug, Clone)]
pub(crate) enum UsingKind {
    Declaration,
    Directive,
    Alias(String),
}

#[derive(Debug, Clone)]
pub(crate) struct Using {
    pub span: Range<usize>,
    // A namespace-scope directive remains visible when that namespace
    // reopens later in the same translation unit. Blocks end locally.
    pub block_start: Option<usize>,
    pub path: String,
    pub kind: UsingKind,
    pub owner: String,
}

// Declaration frames omit transient syntax. Recover these facts only once
// for the call, type and member passes when the symbols came from cache.
pub(crate) fn sites(file: &File) -> Option<&Sites> {
    file.namespace_sites
        .get_or_init(|| {
            let src = &file.content;
            let tree = if file.language == "PHP" {
                Parser::new(unsafe { tree_sitter_php() }).parse(&mask::php(src))
            } else {
                let projected = dialect::kernels::project(&file.path, src);
                c_family::dialect_tree(projected.as_deref().unwrap_or(src), true)
            }
            .ok_or_else(|| {
                diagnostic(
                    &file.path,
                    "E_PARSE_TIMEOUT",
                    "tree-sitter timed out recovering namespace scopes".into(),
                )
            })?;
            let root = unsafe { ts_tree_root_node(tree.0) };
            Ok(Box::new(if file.language == "PHP" {
                php(root, src, None)
            } else {
                cpp_sites(root, src)
            }))
        })
        .as_ref()
        .ok()
        .map(Box::as_ref)
}

// Only namespace_use_declaration imports a name. Trait composition and
// closure captures have different nodes. An import kind may cover the
// whole declaration or just one member of a mixed group.
#[derive(Debug)]
pub(crate) struct PhpImport {
    pub at: usize,
    pub kind: &'static str,
    pub name: String,
    pub alias: Option<String>,
}

impl PhpImport {
    pub(crate) fn binds(&self, at: usize, kind: &str, name: &str) -> bool {
        let alias = self
            .alias
            .as_deref()
            .unwrap_or_else(|| self.name.rsplit('\\').next().unwrap_or_default());
        self.at <= at && self.kind == kind && alias.eq_ignore_ascii_case(name)
    }
}

#[derive(Clone, Copy, Default)]
struct PhpFlow {
    block: Option<usize>,
    if_end: usize,
}

impl PhpFlow {
    fn child(mut self, section: &mut Section, node: Node, child: Node) -> Self {
        let kind = node.ty();
        let is_loop = matches!(
            kind,
            b"for_statement" | b"foreach_statement" | b"while_statement" | b"do_statement"
        );
        if kind == b"if_statement" {
            self.if_end = node.end();
        }
        let arm = matches!(kind, b"if_statement" | b"else_if_clause");
        let conditional =
            arm || is_loop || matches!(kind, b"else_clause" | b"try_statement" | b"catch_clause");
        if (conditional
            && node
                .field(b"body")
                .is_some_and(|body| body.start() == child.start()))
            || matches!(child.ty(), b"case_statement" | b"default_statement")
        {
            let id = section.blocks.len();
            section.blocks.push(PhpBlock {
                parent: self.block,
                end: child.end(),
                join: if arm { self.if_end } else { child.end() },
                // A foreach evaluates its iterable once, before the first body.
                loop_start: is_loop.then(|| {
                    if kind == b"foreach_statement" {
                        child.start()
                    } else {
                        node.start()
                    }
                }),
            });
            self.block = Some(id);
        }
        self
    }
}

// A declaration can hide a name without supplying a usable receiver
// type (a primitive, callback parameter or block-scope prototype).
type Hidden = HashMap<String, Vec<Range<usize>>>;

impl Sites {
    pub(crate) fn return_path(&self, at: usize) -> Option<&str> {
        let mut paths = self.signatures.get(&at)?.iter().filter(|(param, _)| !param);
        let (_, path) = paths.next()?;
        paths.next().is_none().then_some(path)
    }

    pub(crate) fn calls_in(&self, span: Range<usize>) -> &[Call] {
        let lo = self.calls.partition_point(|c| c.at < span.start);
        let hi = self.calls.partition_point(|c| c.at < span.end);
        &self.calls[lo..hi]
    }

    pub(crate) fn parameter_paths(&self, at: usize) -> Option<impl Iterator<Item = &str>> {
        if self.opaque_parameters.contains(&at) {
            return None;
        }
        Some(
            self.signatures
                .get(&at)?
                .iter()
                .filter_map(|(param, path)| param.then_some(path.as_str())),
        )
    }

    pub(crate) fn variable(&self, name: &str, at: usize) -> Option<&Variable> {
        self.variables
            .get(name)?
            .iter()
            .rev()
            .find(|v| v.span.contains(&at))
    }

    fn arguments(
        &self,
        n: Node,
        name: &str,
        src: &[u8],
        hidden: &Hidden,
    ) -> Option<Box<[Range<usize>]>> {
        let at = n.start();
        let blocked = |id: &str, since: usize| {
            hidden.get(id).is_some_and(|ranges| {
                ranges
                    .iter()
                    .rev()
                    .any(|r| r.start >= since && r.contains(&at))
            })
        };
        if n.ty() != b"call_expression"
            || n.field(b"function")?.ty() != b"identifier"
            || n.has_error()
            || blocked(name, 0)
            || self.variable(name, at).is_some()
        {
            return None;
        }
        let mut args = n.field(b"arguments")?;
        // CUDA projects k<<<grid, block>>>(arg) to k((grid, block))(arg).
        // Only the outer argument list participates in kernel lookup.
        if src[args.start()..].starts_with(b"<<<") {
            args = n.parent()?.field(b"arguments")?;
        }
        args.children()
            .into_iter()
            .filter(|arg| arg.ty() != b"comment")
            .map(|arg| {
                if arg.ty() != b"identifier" {
                    return None;
                }
                let id = std::str::from_utf8(arg.text(src)).ok()?;
                let binding = self.variable(id, at)?;
                (matches!(binding.kind, VariableKind::Parameter | VariableKind::Local)
                    && binding.path.is_some()
                    && !blocked(id, binding.span.start))
                .then(|| arg.start()..arg.end())
            })
            .collect()
    }

    fn cpp_reference(&mut self, n: Node, src: &[u8], hidden: &mut Hidden) {
        let param = matches!(
            n.ty(),
            b"parameter_declaration" | b"optional_parameter_declaration"
        );
        let call = matches!(n.ty(), b"call_expression" | b"new_expression");
        let Some(ty) = (if n.ty() == b"call_expression" {
            n.field(b"function")
        } else {
            n.field(b"type")
        }) else {
            return;
        };
        if n.ty() == b"declaration" {
            // Fields and externs have separate visibility rules. Locals
            // expire at the end of the block that declares them.
            let Some(mut block) = n.parent() else { return };
            if matches!(block.ty(), b"condition_clause" | b"init_statement") {
                let Some(statement) = block.parent() else {
                    return;
                };
                block = statement;
            }
            if block.ty() != b"compound_statement" {
                if matches!(
                    block.ty(),
                    b"for_statement" | b"if_statement" | b"while_statement" | b"switch_statement"
                ) {
                    for decl in c_family::declarators(n) {
                        hide(hidden, decl, src, block.end());
                    }
                }
                return;
            }
            let external = n.children().iter().any(|child| {
                child.ty() == b"storage_class_specifier" && child.text(src) == b"extern"
            });
            let declared = cpp_path(ty, src);
            let deduced = matches!(ty.ty(), b"placeholder_type_specifier" | b"auto");
            for decl in c_family::declarators(n) {
                if external || declared.is_none() || !object_declarator(decl) {
                    hide(hidden, decl, src, block.end());
                }
                let Some(var) = cpp_binding(decl, src).filter(|_| !external) else {
                    continue;
                };
                let value = decl.field(b"value").filter(|v| deduced && !v.has_error());
                let (kind, path) = match value {
                    Some(v) if v.ty() == b"call_expression" => (
                        VariableKind::Call,
                        v.field(b"function").and_then(|f| cpp_path(f, src)),
                    ),
                    Some(v)
                        if matches!(v.ty(), b"new_expression" | b"compound_literal_expression") =>
                    {
                        (
                            VariableKind::Construction,
                            v.field(b"type").and_then(|t| cpp_path(t, src)),
                        )
                    }
                    _ => (VariableKind::Local, declared.clone()),
                };
                // An inferred outer local can itself be shadowed. Keep its
                // initializer and scope, even when it is the first binding.
                if path.is_none()
                    && !self.variables.get(&var).is_some_and(|outer| {
                        outer.iter().rev().any(|v| v.span.contains(&decl.start()))
                    })
                {
                    continue;
                }
                let path = path.filter(|name| {
                    !matches!(kind, VariableKind::Call)
                        || name.contains('.')
                        || self.variable(name, decl.start()).is_none()
                            && !hidden.get(name).is_some_and(|ranges| {
                                ranges.iter().any(|r| r.contains(&decl.start()))
                            })
                });
                self.variables.entry(var).or_default().push(Variable {
                    span: decl.start()..block.end(),
                    path,
                    kind,
                });
            }
            return;
        }
        let name = cpp_path(ty, src);
        if call {
            let Some(name) = name else { return };
            // Flow facts and reference ranges identify the callee token,
            // including when the expression starts with a qualifier.
            let mut token = ty;
            while token.ty() == b"qualified_identifier" {
                let Some(next) = token.field(b"name") else {
                    return;
                };
                token = next;
            }
            let arguments = self.arguments(n, &name, src, hidden).unwrap_or_default();
            self.calls.push(Call {
                at: token.start(),
                shadowed: !name.contains('.')
                    && (self.variable(&name, token.start()).is_some()
                        || hidden.get(&name).is_some_and(|ranges| {
                            ranges.iter().any(|span| span.contains(&token.start()))
                        })),
                path: name,
                construction: n.ty() == b"new_expression",
                arity: c_family_namespace_sites::call_arity(n, src),
                arguments,
            });
            return;
        }
        let mut owner = n;
        if param {
            while !matches!(
                owner.ty(),
                b"function_definition"
                    | b"field_declaration"
                    | b"declaration"
                    | b"lambda_expression"
            ) {
                let Some(parent) = owner.parent() else { return };
                owner = parent;
            }

            let decls = c_family::declarators(n);
            if name.is_none() || decls.iter().any(|&d| !object_declarator(d)) {
                self.opaque_parameters.insert(owner.start());
                for decl in decls {
                    hide(hidden, decl, src, owner.end());
                }
            }
        }
        let Some(name) = name else { return };
        if param || n.ty() == b"function_definition" || n.ty() == b"field_declaration" {
            let decls = if matches!(owner.ty(), b"field_declaration" | b"declaration") {
                c_family::declarators(owner)
            } else {
                Vec::new()
            };
            if let Some(template) = owner.parent().filter(|t| t.ty() == b"template_declaration") {
                owner = template;
            }
            // A single statement can declare multiple methods. All share
            // the return type, each owns only its own parameters.
            if decls.len() > 1 {
                for decl in decls {
                    if !param || (decl.start()..decl.end()).contains(&n.start()) {
                        self.signatures
                            .entry(decl.start())
                            .or_default()
                            .push((param, name.clone()));
                    }
                }
            } else {
                self.signatures
                    .entry(owner.start())
                    .or_default()
                    .push((param, name.clone()));
            }
        }
        if !param {
            return;
        }
        for decl in c_family::declarators(n) {
            let Some(var) = cpp_binding(decl, src) else {
                continue;
            };
            self.variables.entry(var).or_default().push(Variable {
                span: decl.start()..owner.end(),
                path: Some(name.clone()),
                kind: VariableKind::Parameter,
            });
        }
    }
}

#[path = "../lang/php/namespace_sites.rs"]
mod php_namespace_sites;
pub(super) use self::php_namespace_sites::php;

#[path = "../lang/c_family/namespace_sites.rs"]
mod c_family_namespace_sites;
pub(super) use self::c_family_namespace_sites::{cpp, cpp_path, cpp_sites};
use self::c_family_namespace_sites::{cpp_binding, hide, object_declarator};
