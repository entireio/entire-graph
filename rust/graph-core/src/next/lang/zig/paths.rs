//! Zig name paths read from the syntax tree. A call through a field access
//! (`std.mem.eql(...)`, `A.Inner.init()`) with the path of names it goes
//! through, the `const` declarations that name a path (`const mem =
//! std.mem;`, `const util = @import("util.zig");`, `const Self = @This();`)
//! with the scope that declares them, the values (`var` declarations and
//! container fields) each scope declares, the types a function's parameters
//! and return type name, and the span of every test declaration. Call and
//! signature resolution read these to bind a path only to what it names.
//! For a method call on a value, it also reads the receiver of each call
//! (`self.lexer`, `l.?`), the names parameters, declarations and captures
//! bind with what they hold, the type of each container field, and the
//! return type of each function.
use super::*;
use std::collections::HashMap;
use std::ops::Range;

/// Where a path starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Root {
    /// A name, looked up in the scope of the use.
    Name(String),
    /// `@import("...")`, with the string it imports.
    Import(String),
    /// `@This()`: the innermost container enclosing it.
    This,
    /// An expression the tree cannot read as a path, such as the call in
    /// `Gen(u8).Inner`, or one cut off by a walk limit. Only a type use has
    /// it: what such a path names is unknown.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Path {
    pub(crate) root: Root,
    /// The names after the root, in order.
    pub(crate) members: Vec<String>,
    /// The byte offset of the path's first byte.
    pub(crate) at: usize,
}

/// A `const` declaration whose value is a path.
#[derive(Debug)]
pub(crate) struct Alias {
    pub(crate) name: String,
    /// The bytes of the block, container or file that declares it.
    pub(crate) scope: Range<usize>,
    pub(crate) value: Path,
}

/// A type a function's signature names, as a path.
#[derive(Debug)]
pub(crate) struct TypeUse {
    pub(crate) path: Path,
    /// Whether it is in the return type rather than a parameter type.
    pub(crate) returned: bool,
}

/// Where a `const` declaration is.
#[derive(Debug)]
pub(crate) struct Constant {
    /// The declaration's first byte.
    pub(crate) at: usize,
    /// The block, container or file that declares it.
    pub(crate) scope: Range<usize>,
    /// Whether that scope is a block, where a declaration is visible only
    /// after it, rather than a container or the file, where every
    /// declaration is visible throughout.
    pub(crate) ordered: bool,
}

/// A step after the name a method's receiver starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// `.name`: a field.
    Field(String),
    /// `.?`: the payload of an optional.
    Unwrap,
    /// `.*`: what a pointer points to.
    Deref,
}

/// A value spelled as a name and the steps after it, such as the receiver
/// `self.lexer` of `self.lexer.deinit()`, `l.?` of `l.?.deinit()`, or the
/// callee `Lexer.init` of `Lexer.init()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Receiver {
    pub(crate) name: String,
    /// The byte offset of the name.
    pub(crate) at: usize,
    pub(crate) steps: Vec<Step>,
}

/// A layer a value's type wraps a path in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Layer {
    /// `*T`, with any qualifier: a single-item pointer.
    Pointer,
    /// `?T`.
    Optional,
    /// `!T` or `E!T`.
    Error,
}

/// The type of a value as a path under its layers, outermost first:
/// `?*const other.Lexer` is `[Optional, Pointer]` over `other.Lexer`. A
/// slice, an array, a many-item or C pointer, a generic instance or any
/// other type expression spells none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValueType {
    pub(crate) layers: Vec<Layer>,
    pub(crate) path: Path,
}

/// What a binding holds, as the syntax tree spells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    /// A declared type (`l: *Lexer`, `var l: Lexer = ...`), or the type a
    /// struct literal names (`Lexer{ ... }`).
    Typed(ValueType),
    /// The result of a call (`Lexer.init()`, `make()`, `l.clone()`),
    /// with whether `try` or `catch` takes the payload of its error union.
    Call { callee: Receiver, unwrapped: bool },
    /// Another value (`var l = self.lexer;`).
    Copy(Receiver),
    /// The payload `|x|` (or `|*x|`, a pointer to it) that `if` or `while`
    /// captures from an optional or an error union.
    Capture { of: Receiver, pointer: bool },
    /// Anything else: a value of unknown type, or a type.
    Unknown,
}

/// A name a parameter, a `var` or `const` declaration, or a capture binds.
#[derive(Debug)]
pub(crate) struct Binding {
    /// Where it is visible: the function of a parameter, the body of a
    /// capture, the block, container or file of a declaration.
    pub(crate) scope: Range<usize>,
    /// The first byte of its declaration.
    pub(crate) at: usize,
    /// Whether it is visible only after `at`, as a declaration in a block.
    pub(crate) ordered: bool,
    /// Whether it is a parameter or a capture, which can name a type, as
    /// `comptime T: type` does, without a declaration the path lookup sees.
    pub(crate) local: bool,
    pub(crate) value: Value,
}

#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// Calls through a field access, keyed by the byte offset of the called
    /// member's name. The path ends with that name. `None` when the object
    /// is not a path of names, as in `foo().init()` or `items[0].init()`.
    pub(crate) calls: HashMap<usize, Option<Path>>,
    pub(crate) aliases: Vec<Alias>,
    /// The scope (block, container or file) of every `const` declaration,
    /// by name, with the declaration's first byte.
    pub(crate) constants: HashMap<String, Vec<Constant>>,
    /// The block, container or file holding each `usingnamespace`, with the
    /// path its operand spells (`None` for any other expression).
    pub(crate) usings: Vec<(Range<usize>, Option<Path>)>,
    /// The values each block, container or file declares directly, by
    /// name: `var` declarations and container fields. The `const`
    /// declarations are in `constants`.
    pub(crate) values: HashMap<String, Vec<Range<usize>>>,
    /// The bytes of the name of every function declaration, in source order.
    pub(crate) functions: Vec<Range<usize>>,
    /// Every test declaration, also those inside a container.
    pub(crate) tests: Vec<Range<usize>>,
    /// The bytes of every container (`struct`, `enum`, `union`, `opaque`),
    /// also an anonymous one.
    pub(crate) containers: Vec<Range<usize>>,
    /// The types each function declaration's signature names, by the bytes
    /// of the declaration, in source order.
    pub(crate) signatures: Vec<(Range<usize>, Vec<TypeUse>)>,
    /// The receiver of each call through a field access that is a value
    /// spelled as a name and steps, by the byte offset of the called
    /// member's name, in source order, with that name: `self.lexer` of
    /// `self.lexer.deinit()`.
    pub(crate) receivers: Vec<(usize, String, Receiver)>,
    /// The names each parameter, `var` and `const` declaration, and capture
    /// binds, by the first byte of their scope.
    pub(crate) bindings: HashMap<String, Vec<Binding>>,
    /// The type of each container field, by name, with the bytes of the
    /// container that declares it; `None` when it spells none.
    pub(crate) fields: HashMap<String, Vec<(Range<usize>, Option<ValueType>)>>,
    /// The return type of each function declaration, by the bytes of the
    /// declaration, in source order.
    pub(crate) returns: Vec<(Range<usize>, Option<ValueType>)>,
    /// Whether the walk limit cut off part of the file, so that declarations
    /// may be missing.
    pub(crate) cut: bool,
}

impl Facts {
    /// The `const` declaration of `name` that starts in `span`, the bytes
    /// of its symbol.
    pub(crate) fn constant(&self, name: &str, span: Range<usize>) -> Option<&Constant> {
        self.constants
            .get(name)?
            .iter()
            .find(|c| span.contains(&c.at))
    }

    /// The binding of `name` visible at byte `at`: the one in the innermost
    /// scope enclosing `at`. `None` when none is, or when that scope binds
    /// the name more than once. Scopes nest, so the innermost one that
    /// encloses `at` starts last: the bindings are looked at from the last
    /// scope starting at or before `at` backwards, up to the first that
    /// encloses it.
    pub(crate) fn binding(&self, name: &str, at: usize) -> Option<&Binding> {
        let all = self.bindings.get(name)?;
        let before = all.partition_point(|b| b.scope.start <= at);
        let mut inner: Option<(&Binding, usize)> = None;
        for b in all[..before].iter().rev() {
            if let Some((found, _)) = inner {
                if b.scope.start < found.scope.start {
                    break;
                }
            }
            if !b.scope.contains(&at) || b.ordered && b.at > at {
                continue;
            }
            inner = match inner {
                None => Some((b, 1)),
                Some((found, n)) => match b.scope.len().cmp(&found.scope.len()) {
                    std::cmp::Ordering::Less => Some((b, 1)),
                    std::cmp::Ordering::Equal => Some((found, n + 1)),
                    std::cmp::Ordering::Greater => Some((found, n)),
                },
            };
        }
        inner.filter(|(_, n)| *n == 1).map(|(b, _)| b)
    }

    /// The bytes of the container a type declared in `span` declares: the
    /// first container that starts in `span` and ends within it.
    pub(crate) fn body(&self, span: Range<usize>) -> Option<&Range<usize>> {
        let first = self.containers.partition_point(|c| c.start < span.start);
        self.containers.get(first).filter(|c| c.end <= span.end)
    }

    /// The return type of the function declared in `span`, the bytes of its
    /// symbol: the first declaration that starts and ends in them.
    pub(crate) fn returned(&self, span: Range<usize>) -> Option<&ValueType> {
        let first = self
            .returns
            .partition_point(|(decl, _)| decl.start < span.start);
        let (decl, ty) = self.returns.get(first)?;
        (decl.end <= span.end).then_some(ty.as_ref()).flatten()
    }

    /// The index in `signatures` of the function declared at each of
    /// `symbols`, the bytes of each symbol by its id, in order of their first
    /// byte: the first function that starts in those bytes and ends within
    /// them. Both are in source order, so one pass over them finds every
    /// one; `steps` counts the functions it looks at.
    pub(crate) fn signature_table<'k>(
        &self,
        symbols: &[(&'k str, Range<usize>)],
        steps: &mut usize,
    ) -> HashMap<&'k str, usize> {
        let mut table = HashMap::new();
        let mut first = 0;
        for (id, span) in symbols {
            while self
                .signatures
                .get(first)
                .is_some_and(|(decl, _)| decl.start < span.start)
            {
                *steps += 1;
                first += 1;
            }
            for (i, (decl, _)) in self.signatures.iter().enumerate().skip(first) {
                *steps += 1;
                if decl.start >= span.end {
                    break;
                }
                if decl.end <= span.end {
                    table.insert(*id, i);
                    break;
                }
            }
        }
        table
    }
}

fn text(n: Node, src: &[u8]) -> String {
    String::from_utf8_lossy(n.text(src)).into_owned()
}

/// The path a name, field access or `@import`/`@This` expression spells.
fn path(n: Node, src: &[u8]) -> Option<Path> {
    spell(n, src).ok()
}

/// Like `path`, with `Err(true)` for a chain of more than `LIMIT` steps,
/// which spells no path, and `Err(false)` for any other expression.
fn spell(n: Node, src: &[u8]) -> Result<Path, bool> {
    let (members, n) = chain(n, src, None)?;
    Ok(Path {
        root: root(n, src)?,
        members,
        at: n.start(),
    })
}

/// The member names of a field access chain, in order, and the expression
/// at its root, through parentheses (`(A).Inner` is `A.Inner`) and, in a
/// type (`errors` given), the prefix type operators, whose error sets go to
/// `errors`. `Err(true)` for a chain of more than `LIMIT` steps, `Err(false)`
/// for a member that is not a name.
fn chain(
    n: Node,
    src: &[u8],
    mut errors: Option<&mut Vec<Node>>,
) -> Result<(Vec<String>, Node), bool> {
    // Walk from the outermost member down to the root, without recursion.
    let mut members = vec![];
    let mut n = n;
    let mut steps = 0;
    loop {
        let next = match n.ty() {
            b"field_expression" => {
                let member = n.field(b"member").ok_or(false)?;
                if member.ty() != b"identifier" {
                    return Err(false);
                }
                members.push(text(member, src));
                n.field(b"object").ok_or(false)?
            }
            b"parenthesized_expression" => *n
                .children()
                .iter()
                .find(|c| !matches!(c.ty(), b"(" | b")"))
                .ok_or(false)?,
            _ => match (errors.as_deref_mut(), wrapped(n)) {
                (Some(errors), Some((operand, error))) => {
                    errors.extend(error);
                    operand
                }
                _ => break,
            },
        };
        if steps >= LIMIT {
            return Err(true);
        }
        steps += 1;
        n = next;
    }
    members.reverse();
    Ok((members, n))
}

/// Each name spelled anywhere under `n`, once: the names of a type
/// expression the tree cannot read as paths, which name something unknown.
fn names(n: Node, src: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if n.ty() == b"identifier" {
            let name = text(n, src);
            if seen.insert(name.clone()) {
                out.push(name);
            }
        }
        stack.extend(n.children().into_iter().rev());
    }
    out
}

/// Where a path whose root expression is `n` starts.
fn root(n: Node, src: &[u8]) -> Result<Root, bool> {
    Ok(match n.ty() {
        b"identifier" => Root::Name(text(n, src)),
        b"builtin_function" => {
            let kids = n.children();
            let name = kids
                .iter()
                .find(|c| c.ty() == b"builtin_identifier")
                .ok_or(false)?;
            let args: Vec<_> = kids
                .iter()
                .find(|c| c.ty() == b"arguments")
                .map(|a| a.children())
                .unwrap_or_default();
            match (name.text(src), args.as_slice()) {
                (b"@This", []) => Root::This,
                (b"@import", [arg]) if arg.ty() == b"string" => Root::Import(
                    arg.children()
                        .into_iter()
                        .find(|c| c.ty() == b"string_content")
                        .map(|c| text(c, src))
                        .unwrap_or_default(),
                ),
                _ => return Err(false),
            }
        }
        _ => return Err(false),
    })
}

/// The type a prefix type operator applies to, with the error set of an
/// error union, which is a type of its own. The syntax tree puts every such
/// operator (`?`, `!`, `E!`, any pointer, slice or array, and their
/// `const`, `volatile`, `allowzero`, `align` and `addrspace` qualifiers)
/// above the operand that directly follows it, so `?A.Inner` reads as the
/// member `Inner` of `?A`; the operand is its last child. `None` for any
/// other node.
fn wrapped(n: Node) -> Option<(Node, Option<Node>)> {
    match n.ty() {
        b"nullable_type" | b"pointer_type" | b"slice_type" | b"array_type" | b"anyframe_type" => {
            Some((*n.all_children().last()?, None))
        }
        b"error_union_type" => Some((n.field(b"ok")?, n.field(b"error"))),
        _ => None,
    }
}

/// The outermost paths in a type expression, such as `std.mem.Allocator`
/// and `Inner` in `?*const std.ArrayList(Inner)`. Parentheses and the prefix
/// type operators at the root of a chain apply to the whole path:
/// `?*const A.Inner` and `(A).Inner` name `A.Inner`. A chain whose root is
/// any other expression, such as `Slice` in `std.ArrayList(Inner).Slice`,
/// has an unknown root; the root's own paths still count. Whatever a walk
/// limit cuts off is a use of each name in it with an unknown root. The
/// names an error set lists are not types.
fn type_paths(n: Node, src: &[u8], returned: bool, out: &mut Vec<TypeUse>) {
    let unknown = |members: Vec<String>, at: usize| TypeUse {
        path: Path {
            root: Root::Unknown,
            members,
            at,
        },
        returned,
    };
    let mut stack = vec![(n, 0u32)];
    while let Some((n, depth)) = stack.pop() {
        if depth >= LIMIT {
            out.push(unknown(names(n, src), n.start()));
            continue;
        }
        match n.ty() {
            b"identifier" | b"builtin_function" => match spell(n, src) {
                Ok(path) => {
                    out.push(TypeUse { path, returned });
                    continue;
                }
                Err(true) => {
                    out.push(unknown(names(n, src), n.start()));
                    continue;
                }
                Err(false) => {}
            },
            b"field_expression" => {
                let mut errors = vec![];
                match chain(n, src, Some(&mut errors)) {
                    Ok((members, base)) => {
                        stack.extend(errors.into_iter().map(|e| (e, depth + 1)));
                        match root(base, src) {
                            Ok(root) => out.push(TypeUse {
                                path: Path {
                                    root,
                                    members,
                                    at: base.start(),
                                },
                                returned,
                            }),
                            // Not a path: only the root expression's own
                            // paths count.
                            Err(_) => {
                                out.push(unknown(members, base.start()));
                                stack.push((base, depth + 1));
                            }
                        }
                    }
                    Err(true) => out.push(unknown(names(n, src), n.start())),
                    Err(false) => out.push(unknown(names(n, src), n.start())),
                }
                continue;
            }
            // `error{A, B}` lists error names, not types.
            b"error_set_declaration" => continue,
            _ => {}
        }
        stack.extend(n.children().into_iter().rev().map(|c| (c, depth + 1)));
    }
}

/// The value `n` spells as a name and steps: fields, `.?`, `.*`, through
/// parentheses. `None` for any other expression, such as a call or an index,
/// and for more than `LIMIT` steps.
fn receiver(n: Node, src: &[u8]) -> Option<Receiver> {
    let mut steps = vec![];
    let mut n = n;
    loop {
        if steps.len() > LIMIT as usize {
            return None;
        }
        // The operand of `.?` and `.*` is their first child.
        let operand = |n: Node| n.children().into_iter().next();
        n = match n.ty() {
            b"identifier" => break,
            b"field_expression" => {
                let member = n.field(b"member").filter(|m| m.ty() == b"identifier")?;
                steps.push(Step::Field(text(member, src)));
                n.field(b"object")?
            }
            b"null_coercion_expression" => {
                steps.push(Step::Unwrap);
                operand(n)?
            }
            b"dereference_expression" => {
                steps.push(Step::Deref);
                operand(n)?
            }
            b"parenthesized_expression" => operand(n)?,
            _ => return None,
        };
    }
    steps.reverse();
    Some(Receiver {
        name: text(n, src),
        at: n.start(),
        steps,
    })
}

/// The type the type expression `n` gives a value: a path under single-item
/// pointers, optionals and error unions. The syntax tree puts the prefix
/// operators at the root of a path above its first name (see `wrapped`), so
/// they are read wherever the walk down the path meets them.
fn value_type(n: Node, src: &[u8]) -> Option<ValueType> {
    let mut layers = vec![];
    let mut members = vec![];
    let mut n = n;
    loop {
        if layers.len() + members.len() > LIMIT as usize {
            return None;
        }
        n = match n.ty() {
            b"identifier" | b"builtin_function" => break,
            b"field_expression" => {
                let member = n.field(b"member").filter(|m| m.ty() == b"identifier")?;
                members.push(text(member, src));
                n.field(b"object")?
            }
            b"parenthesized_expression" => n.children().into_iter().next()?,
            b"nullable_type" => {
                layers.push(Layer::Optional);
                *n.all_children().last()?
            }
            // `[*]T`, `[*c]T` and `**T` start with another token.
            b"pointer_type" if n.all_children().first().map(|c| c.ty()) == Some(b"*") => {
                layers.push(Layer::Pointer);
                *n.all_children().last()?
            }
            b"error_union_type" => {
                layers.push(Layer::Error);
                n.field(b"ok")?
            }
            _ => return None,
        };
    }
    members.reverse();
    Some(ValueType {
        layers,
        path: Path {
            root: root(n, src).ok()?,
            members,
            at: n.start(),
        },
    })
}

/// What the initialiser `n` of a declaration gives its name.
fn value_of(n: Node, src: &[u8]) -> Value {
    let mut n = n;
    let mut unwrapped = false;
    for _ in 0..LIMIT {
        match n.ty() {
            b"parenthesized_expression" | b"try_expression" | b"catch_expression" => {
                // `try x` and `x catch y` take the payload of `x`.
                unwrapped |= n.ty() != b"parenthesized_expression";
                let operand = if n.ty() == b"try_expression" {
                    n.children().into_iter().last()
                } else {
                    n.children().into_iter().next()
                };
                let Some(operand) = operand else {
                    return Value::Unknown;
                };
                n = operand;
            }
            b"call_expression" => {
                return match n.field(b"function").and_then(|f| receiver(f, src)) {
                    Some(callee) => Value::Call { callee, unwrapped },
                    None => Value::Unknown,
                };
            }
            _ if unwrapped => return Value::Unknown,
            b"struct_initializer" => {
                return match n
                    .children()
                    .into_iter()
                    .next()
                    .and_then(|t| value_type(t, src))
                {
                    Some(ty) if ty.layers.is_empty() => Value::Typed(ty),
                    _ => Value::Unknown,
                };
            }
            _ => return receiver(n, src).map_or(Value::Unknown, Value::Copy),
        }
    }
    Value::Unknown
}

/// The names the payload `|a, *b|` binds, each with whether it captures a
/// pointer.
fn captures(payload: Node, src: &[u8]) -> Vec<(String, bool)> {
    let mut out = vec![];
    let mut pointer = false;
    for c in payload.all_children() {
        match c.ty() {
            b"*" => pointer = true,
            b"identifier" => {
                out.push((text(c, src), pointer));
                pointer = false;
            }
            _ => {}
        }
    }
    out
}

// Path, binding, receiver and type sites share the declaration parser's
// clean input. Transfer the facts to the workspace without copying them.
pub(crate) fn project(file: &mut crate::model::File, tree: &Tree, _sites: bool) {
    let facts = from_tree(&file.content, tree);
    file.project(crate::next::Projection::Zig(std::sync::Mutex::new(Some(
        Box::new(facts),
    ))));
}

pub(crate) fn for_file(file: &crate::model::File) -> Option<Facts> {
    if let Some(crate::next::Projection::Zig(slot)) = file.projection() {
        if let Some(facts) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return Some(*facts);
        }
    }
    read(&file.content)
}

/// `None` when the file cannot be parsed.
pub(crate) fn read(src: &[u8]) -> Option<Facts> {
    let mut parser = Parser::new(unsafe { tree_sitter_zig() });
    let tree = parser.parse(src)?;
    Some(from_tree(src, &tree))
}

fn from_tree(src: &[u8], tree: &Tree) -> Facts {
    let root = unsafe { ts_tree_root_node(tree.0) };
    let mut facts = Facts::default();
    // The spans of the blocks, the scopes whose declarations are ordered.
    let mut blocks = std::collections::HashSet::new();
    let mut stack = vec![(root, 0..src.len(), 0u32)];
    while let Some((n, scope, depth)) = stack.pop() {
        if depth >= LIMIT {
            facts.cut = true;
            continue;
        }
        match n.ty() {
            b"call_expression" => {
                if let Some(callee) = n
                    .field(b"function")
                    .filter(|f| f.ty() == b"field_expression")
                {
                    if let Some(member) = callee.field(b"member") {
                        facts.calls.insert(member.start(), path(callee, src));
                        if let Some(r) = callee.field(b"object").and_then(|o| receiver(o, src)) {
                            facts.receivers.push((member.start(), text(member, src), r));
                        }
                    }
                }
            }
            b"container_field" => {
                if let Some(name) = n.children().into_iter().find(|c| c.ty() == b"identifier") {
                    facts
                        .values
                        .entry(text(name, src))
                        .or_default()
                        .push(scope.clone());
                    facts.fields.entry(text(name, src)).or_default().push((
                        scope.clone(),
                        n.field(b"type").and_then(|t| value_type(t, src)),
                    ));
                }
            }
            b"variable_declaration" => {
                let kids = n.all_children();
                let constant = kids.iter().any(|c| c.ty() == b"const");
                let variable = kids.iter().any(|c| c.ty() == b"var");
                let name = kids.iter().find(|c| c.ty() == b"identifier");
                // The value follows `=`.
                let value = kids
                    .iter()
                    .skip_while(|c| c.ty() != b"=")
                    .nth(1)
                    .and_then(|v| path(*v, src));
                if let (true, Some(name)) = (variable || constant, name) {
                    let value = match n.field(b"type") {
                        Some(ty) => value_type(ty, src).map_or(Value::Unknown, Value::Typed),
                        None => kids
                            .iter()
                            .skip_while(|c| c.ty() != b"=")
                            .nth(1)
                            .map_or(Value::Unknown, |v| value_of(*v, src)),
                    };
                    facts
                        .bindings
                        .entry(text(*name, src))
                        .or_default()
                        .push(Binding {
                            scope: scope.clone(),
                            at: n.start(),
                            ordered: blocks.contains(&(scope.start, scope.end)),
                            local: false,
                            value,
                        });
                }
                if let (true, Some(name)) = (variable, name) {
                    facts
                        .values
                        .entry(text(*name, src))
                        .or_default()
                        .push(scope.clone());
                }
                if let (true, Some(name)) = (constant, name) {
                    facts
                        .constants
                        .entry(text(*name, src))
                        .or_default()
                        .push(Constant {
                            at: n.start(),
                            scope: scope.clone(),
                            ordered: blocks.contains(&(scope.start, scope.end)),
                        });
                    if let Some(value) = value {
                        facts.aliases.push(Alias {
                            name: text(*name, src),
                            scope: scope.clone(),
                            value,
                        });
                    }
                }
            }
            b"test_declaration" => facts.tests.push(n.start()..n.end()),
            b"using_namespace_declaration" => {
                // The operand follows the keyword.
                let operand = n
                    .all_children()
                    .into_iter()
                    .skip_while(|c| c.ty() != b"usingnamespace")
                    .nth(1)
                    .and_then(|o| path(o, src));
                facts.usings.push((scope.clone(), operand));
            }
            b"function_declaration" => {
                if let Some(name) = n.field(b"name") {
                    facts.functions.push(name.start()..name.end());
                }
                let mut uses = vec![];
                if let Some(params) = n.children().into_iter().find(|c| c.ty() == b"parameters") {
                    for p in params.children() {
                        if let Some(ty) = p.field(b"type") {
                            type_paths(ty, src, false, &mut uses);
                        }
                        // A parameter is visible throughout its function.
                        if let Some(name) = p.field(b"name").filter(|n| n.ty() == b"identifier") {
                            let value = p
                                .field(b"type")
                                .and_then(|t| value_type(t, src))
                                .map_or(Value::Unknown, Value::Typed);
                            facts
                                .bindings
                                .entry(text(name, src))
                                .or_default()
                                .push(Binding {
                                    scope: n.start()..n.end(),
                                    at: n.start(),
                                    ordered: false,
                                    local: true,
                                    value,
                                });
                        }
                    }
                }
                if let Some(ty) = n.field(b"type") {
                    type_paths(ty, src, true, &mut uses);
                }
                facts.returns.push((
                    n.start()..n.end(),
                    n.field(b"type").and_then(|t| value_type(t, src)),
                ));
                facts.signatures.push((n.start()..n.end(), uses));
            }
            _ => {}
        }
        // The names a payload binds. `if` and `while` capture the payload
        // of their condition in their body; any other payload, such as one
        // of `for`, `switch`, `catch` or an `else`, binds a value of
        // unknown type in the expression that holds it.
        let mut first = matches!(
            n.ty(),
            b"if_statement" | b"if_expression" | b"while_statement" | b"while_expression"
        );
        for payload in n.children().into_iter().filter(|c| c.ty() == b"payload") {
            let names = captures(payload, src);
            let of = n.field(b"condition").and_then(|c| receiver(c, src));
            let body = n
                .field(b"body")
                .map_or(n.start()..n.end(), |b| b.start()..b.end());
            for (name, pointer) in &names {
                let (scope, value) = match (&of, first && names.len() == 1) {
                    (Some(of), true) => (
                        body.clone(),
                        Value::Capture {
                            of: of.clone(),
                            pointer: *pointer,
                        },
                    ),
                    _ => (n.start()..n.end(), Value::Unknown),
                };
                facts
                    .bindings
                    .entry(name.clone())
                    .or_default()
                    .push(Binding {
                        scope,
                        at: payload.start(),
                        ordered: false,
                        local: true,
                        value,
                    });
            }
            first = false;
        }
        // A block or container is the scope of the declarations it holds.
        let inner = if matches!(
            n.ty(),
            b"block"
                | b"struct_declaration"
                | b"enum_declaration"
                | b"union_declaration"
                | b"opaque_declaration"
        ) {
            if n.ty() == b"block" {
                blocks.insert((n.start(), n.end()));
            } else {
                facts.containers.push(n.start()..n.end());
            }
            n.start()..n.end()
        } else {
            scope
        };
        for c in n.children().into_iter().rev() {
            stack.push((c, inner.clone(), depth + 1));
        }
    }
    facts
        .signatures
        .sort_unstable_by_key(|(span, _)| span.start);
    facts.functions.sort_unstable_by_key(|name| name.start);
    facts.returns.sort_unstable_by_key(|(span, _)| span.start);
    facts.receivers.sort_unstable_by_key(|(at, _, _)| *at);
    facts.containers.sort_unstable_by_key(|c| c.start);
    for all in facts.bindings.values_mut() {
        all.sort_by_key(|b| b.scope.start);
    }
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(s: &str) -> Root {
        Root::Name(s.into())
    }

    #[test]
    fn calls_aliases_signatures_and_tests() {
        let src = r#"const std = @import("std");
const mem = std.mem;
const Self = @This();
var counter = std.mem;
pub fn run(a: std.mem.Allocator, b: ?*Inner) A.Inner {
    const local = A.Inner;
    _ = std.mem.eql(u8, "é", "b");
    _ = @import("std").debug.print("", .{});
    _ = foo().Inner.init();
    _ = items[0].Inner.init();
    try self.list.append(x);
    return local.init();
}
const A = struct {
    test "t" { const T = struct {}; _ = T; }
    pub usingnamespace @import("more.zig");
};
"#;
        let facts = read(src.as_bytes()).unwrap();
        let call = |member: &str| {
            let at = src.find(&format!(".{member}(")).unwrap() + 1;
            facts.calls.get(&at).unwrap().clone()
        };
        let members = |p: Option<Path>| p.map(|p| (p.root, p.members));
        assert_eq!(
            members(call("eql")),
            Some((name("std"), vec!["mem".into(), "eql".into()]))
        );
        assert_eq!(
            members(call("print")),
            Some((
                Root::Import("std".into()),
                vec!["debug".into(), "print".into()]
            ))
        );
        assert_eq!(call("init"), None);
        assert_eq!(
            members(call("append")),
            Some((name("self"), vec!["list".into(), "append".into()]))
        );
        // `var` declares a value, not an alias.
        let aliases: Vec<_> = facts
            .aliases
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.value.root.clone(),
                    a.value.members.clone(),
                )
            })
            .collect();
        assert_eq!(
            aliases,
            [
                ("std", Root::Import("std".into()), vec![]),
                ("mem", name("std"), vec!["mem".into()]),
                ("Self", Root::This, vec![]),
                ("local", name("A"), vec!["Inner".into()]),
            ]
        );
        // `local` is visible only in the body that declares it.
        let body = src.find("const local").unwrap();
        let local = facts.aliases.iter().find(|a| a.name == "local").unwrap();
        assert!(local.scope.contains(&(body + 40)));
        assert!(!local.scope.contains(&3));
        let [(span, uses)] = facts.signatures.as_slice() else {
            panic!("{:?}", facts.signatures)
        };
        assert_eq!(span.start, src.find("pub fn run").unwrap());
        let uses: Vec<_> = uses
            .iter()
            .map(|u| (u.path.root.clone(), u.path.members.clone(), u.returned))
            .collect();
        assert_eq!(
            uses,
            [
                (name("std"), vec!["mem".into(), "Allocator".into()], false),
                (name("Inner"), vec![], false),
                (name("A"), vec!["Inner".into()], true),
            ]
        );
        let test = src.find("test \"t\"").unwrap();
        let close = src.find("; }\n").unwrap() + 3;
        assert_eq!(facts.tests, [test..close]);
        // A's body holds the `usingnamespace`.
        let body = src.find("struct {\n    test").unwrap();
        let usings: Vec<_> = facts
            .usings
            .iter()
            .map(|(scope, operand)| (scope.clone(), operand.as_ref().map(|p| p.root.clone())))
            .collect();
        assert_eq!(
            usings,
            [(body..src.len() - 2, Some(Root::Import("more.zig".into())))]
        );
    }

    // The syntax tree reads `?A.Inner` as the member `Inner` of `?A`. The
    // prefix type operators and parentheses at the root of a path apply to
    // the whole path, and the error set of an error union is a type of its
    // own. A chain whose root is not a path has an unknown root.
    #[test]
    fn prefix_type_operators_apply_to_the_whole_path() {
        let path = |root: &str| (name(root), vec!["Inner".to_owned()]);
        for (ty, want) in [
            ("?A.Inner", vec![path("A")]),
            ("!A.Inner", vec![path("A")]),
            ("E!A.Inner", vec![path("A"), (name("E"), vec![])]),
            ("*A.Inner", vec![path("A")]),
            ("*const A.Inner", vec![path("A")]),
            ("*align(4) volatile allowzero A.Inner", vec![path("A")]),
            ("*addrspace(.generic) A.Inner", vec![path("A")]),
            ("[*]A.Inner", vec![path("A")]),
            ("[*:0]const A.Inner", vec![path("A")]),
            ("[*c]A.Inner", vec![path("A")]),
            ("[]A.Inner", vec![path("A")]),
            ("[:0]align(8) const A.Inner", vec![path("A")]),
            ("[4]A.Inner", vec![path("A")]),
            ("?*A.Inner", vec![path("A")]),
            ("?[]const A.Inner", vec![path("A")]),
            ("anyerror!?*A.Inner", vec![path("A")]),
            ("error{X}!A.Inner", vec![path("A")]),
            ("anyframe->A.Inner", vec![path("A")]),
            ("?(A.Inner)", vec![path("A")]),
            ("(A).Inner", vec![path("A")]),
            ("?(A).Inner", vec![path("A")]),
            ("((A)).Inner", vec![path("A")]),
            ("(?A).Inner", vec![path("A")]),
            (
                "Gen(u8).Inner",
                vec![(Root::Unknown, vec!["Inner".into()]), (name("Gen"), vec![])],
            ),
            (
                "?A.Inner.Deep",
                vec![(name("A"), vec!["Inner".into(), "Deep".into()])],
            ),
            (
                "?@import(\"a.zig\").Inner",
                vec![(Root::Import("a.zig".into()), vec!["Inner".into()])],
            ),
            (
                "std.ArrayList(Inner).Slice",
                vec![
                    (Root::Unknown, vec!["Slice".into()]),
                    (name("std"), vec!["ArrayList".into()]),
                    (name("Inner"), vec![]),
                ],
            ),
            (
                "?*const std.ArrayList(Inner).Slice",
                vec![
                    (Root::Unknown, vec!["Slice".into()]),
                    (name("std"), vec!["ArrayList".into()]),
                    (name("Inner"), vec![]),
                ],
            ),
        ] {
            for src in [
                format!("fn f() {ty} {{}}\n"),
                format!("fn f(x: {ty}) void {{ _ = x; }}\n"),
            ] {
                let facts = read(src.as_bytes()).unwrap();
                let [(_, uses)] = facts.signatures.as_slice() else {
                    panic!("{src}")
                };
                let uses: Vec<_> = uses
                    .iter()
                    .map(|u| (u.path.root.clone(), u.path.members.clone()))
                    .collect();
                assert_eq!(uses, want, "{src}");
            }
        }
    }

    // A local constant is visible only after its declaration in its block;
    // a declaration in a container or at file level is visible throughout.
    #[test]
    fn declarations_in_a_block_are_ordered() {
        let src = "const A = struct { const B = struct {}; };\nfn f() void { const C = struct {}; _ = C; }\n";
        let facts = read(src.as_bytes()).unwrap();
        let ordered = |n: &str| {
            facts.constants[n]
                .iter()
                .map(|c| c.ordered)
                .collect::<Vec<_>>()
        };
        assert_eq!(ordered("A"), [false]);
        assert_eq!(ordered("B"), [false]);
        assert_eq!(ordered("C"), [true]);
        // The names of the declared functions.
        let names: Vec<_> = facts.functions.iter().map(|r| &src[r.clone()]).collect();
        assert_eq!(names, ["f"]);
    }

    // The values a scope declares directly.
    #[test]
    fn values_each_scope_declares() {
        let src = r#"const N = struct {
    var cache = Cache{};
    x: u8,
    const k: u8 = 1;
};
pub var registry: Reg = .{};
pub fn build(b: *B) void {
    const m = b.addModule("one", .{});
    _ = m;
}
"#;
        let facts = read(src.as_bytes()).unwrap();
        let scope = |n: &str| facts.values[n].clone();
        let body = src.find("struct {").unwrap();
        let close = src.find("\n};\n").unwrap() + 2;
        assert_eq!(scope("cache"), [body..close]);
        assert_eq!(scope("x"), [body..close]);
        assert_eq!(scope("registry"), [0..src.len()]);
        // A constant is in `constants`, `_ = m` declares nothing.
        assert!(!facts.values.contains_key("k"));
        assert!(!facts.values.contains_key("_"));
        assert!(!facts.cut);
        let plain = read(b"const x = struct {};\n").unwrap();
        assert!(!plain.cut);
        // Past the walk limit, declarations may be missing.
        let deep = format!(
            "{}{}",
            "const S = struct {\n".repeat(3_000),
            "};\n".repeat(3_000)
        );
        assert!(read(deep.as_bytes()).unwrap().cut);
    }

    // The receivers, bindings, field types and return types a method call
    // on a value is resolved through.
    #[test]
    fn bindings_receivers_fields_and_returns() {
        let src = r#"const P = struct {
    lexer: L.Lexer,
    next: ?*const Lexer,
    items: []Lexer,
    pub fn close(self: *P, comptime T: type, x: anytype) !Self {
        self.lexer.deinit();
        self.next.?.*.deinit();
        var a: *other.Lexer = undefined;
        var b = try Lexer.init();
        const c = Lexer{ .pos = 1 };
        var d = (self.lexer);
        const e = make() catch unreachable;
        if (self.next) |n| n.deinit();
        while (self.next) |*w| w.deinit();
        for (self.items) |it| it.deinit();
        _ = .{ a, b, c, d, e, T, x };
    }
};
"#;
        let facts = read(src.as_bytes()).unwrap();
        let at = |s: &str| src.find(s).unwrap();
        let field = |n: &str| Step::Field(n.into());
        let receiver = |call: &str| {
            let member = at(call) + call.find(".deinit").unwrap() + 1;
            let (_, name, r) = facts
                .receivers
                .iter()
                .find(|(at, _, _)| *at == member)
                .unwrap();
            assert_eq!(name, "deinit");
            r.clone()
        };
        assert_eq!(
            receiver("self.lexer.deinit"),
            Receiver {
                name: "self".into(),
                at: at("self.lexer.deinit"),
                steps: vec![field("lexer")]
            }
        );
        assert_eq!(
            receiver("self.next.?.*.deinit").steps,
            [field("next"), Step::Unwrap, Step::Deref]
        );
        let path = |root: &str, members: &[&str], at: usize| Path {
            root: Root::Name(root.into()),
            members: members.iter().map(|m| m.to_string()).collect(),
            at,
        };
        let typed = |layers: Vec<Layer>, root: &str, members: &[&str], at: usize| ValueType {
            layers,
            path: path(root, members, at),
        };
        let fields = |n: &str| {
            facts.fields[n]
                .iter()
                .map(|(_, t)| t.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            fields("lexer"),
            [Some(typed(vec![], "L", &["Lexer"], at("L.Lexer")))]
        );
        assert_eq!(
            fields("next"),
            [Some(typed(
                vec![Layer::Optional, Layer::Pointer],
                "Lexer",
                &[],
                at("Lexer,\n    items")
            ))]
        );
        // A slice spells no value type.
        assert_eq!(fields("items"), [None]);
        let inside = at("self.lexer.deinit");
        let value = |n: &str| {
            facts
                .binding(n, inside + 1)
                .map(|b| (b.local, b.value.clone()))
        };
        assert_eq!(
            value("self"),
            Some((
                true,
                Value::Typed(typed(vec![Layer::Pointer], "P", &[], at("P, comptime")))
            ))
        );
        assert_eq!(value("T"), Some((true, Value::Unknown)));
        assert_eq!(value("x"), Some((true, Value::Unknown)));
        // A block's declarations are visible only after them.
        assert!(facts.binding("a", inside).is_none());
        let end = at("_ = .{");
        let value = |n: &str| facts.binding(n, end).map(|b| (b.local, b.value.clone()));
        assert_eq!(
            value("a"),
            Some((
                false,
                Value::Typed(typed(
                    vec![Layer::Pointer],
                    "other",
                    &["Lexer"],
                    at("other.Lexer")
                ))
            ))
        );
        let callee = |name: &str, steps: Vec<Step>, at: usize| Receiver {
            name: name.into(),
            at,
            steps,
        };
        assert_eq!(
            value("b"),
            Some((
                false,
                Value::Call {
                    callee: callee("Lexer", vec![field("init")], at("Lexer.init")),
                    unwrapped: true
                }
            ))
        );
        assert_eq!(
            value("c"),
            Some((
                false,
                Value::Typed(typed(vec![], "Lexer", &[], at("Lexer{")))
            ))
        );
        assert_eq!(
            value("d"),
            Some((
                false,
                Value::Copy(callee("self", vec![field("lexer")], at("self.lexer);")))
            ))
        );
        assert_eq!(
            value("e"),
            Some((
                false,
                Value::Call {
                    callee: callee("make", vec![], at("make()")),
                    unwrapped: true
                }
            ))
        );
        // `if` and `while` capture their condition's payload in their body;
        // `for` binds a value of unknown type.
        let capture = |n: &str, call: &str| {
            facts
                .binding(n, at(call))
                .map(|b| (b.local, b.value.clone()))
        };
        let next = |at: usize| callee("self", vec![field("next")], at);
        assert_eq!(
            capture("n", "n.deinit"),
            Some((
                true,
                Value::Capture {
                    of: next(at("self.next) |n|")),
                    pointer: false
                }
            ))
        );
        assert_eq!(
            capture("w", "w.deinit"),
            Some((
                true,
                Value::Capture {
                    of: next(at("self.next) |*w|")),
                    pointer: true
                }
            ))
        );
        assert_eq!(capture("it", "it.deinit"), Some((true, Value::Unknown)));
        assert!(facts.binding("n", at("w.deinit")).is_none());
        // The return type, by the declaration's bytes.
        let decl = at("pub fn close");
        assert_eq!(
            facts.returned(decl..src.len()),
            Some(&typed(vec![Layer::Error], "Self", &[], at("Self {")))
        );
    }

    #[test]
    fn a_chain_past_the_walk_limit_spells_no_path() {
        // One chain to a source, so each parse stays well inside its time
        // budget.
        let limit = LIMIT as usize;
        for (members, spelled) in [(limit, true), (limit + 1, false), (100_000, false)] {
            let chain = format!("a{}", ".b".repeat(members));
            let read = |src: String| read(src.as_bytes()).unwrap();
            let facts = read(format!("const c = {chain};\n"));
            let alias = facts.aliases.iter().find(|a| a.name == "c");
            assert_eq!(alias.is_some(), spelled, "{members}");
            if let Some(alias) = alias {
                assert_eq!(alias.value.members.len(), members);
            }
            let facts = read(format!("fn f() void {{ _ = {chain}(); }}\n"));
            let call = facts.calls.values().next().unwrap();
            assert_eq!(call.is_some(), spelled, "{members}");
            // In a type, every name of a chain past the limit has an
            // unknown root.
            let facts = read(format!("fn f(x: {chain}) void {{ _ = x; }}\n"));
            let [(_, uses)] = facts.signatures.as_slice() else {
                panic!("{members}")
            };
            let [u] = uses.as_slice() else {
                panic!("{members}")
            };
            if spelled {
                assert_eq!((&u.path.root, u.path.members.len()), (&name("a"), members));
            } else {
                assert_eq!(
                    (&u.path.root, &u.path.members),
                    (&Root::Unknown, &vec!["a".to_owned(), "b".to_owned()])
                );
            }
        }
    }

    // The signature table looks at each function a bounded number of times,
    // however many the file holds: twice the functions cost at most twice
    // the steps. Each declaration, also one nested in another's body, finds
    // its own signature, and a container finds the first function in it.
    #[test]
    fn the_signature_table_is_one_pass_over_the_file() {
        let steps = |n: usize| {
            let src: String = (0..n)
                .map(|i| {
                    format!("fn f{i}(a: T, b: T) T {{ const S = struct {{ fn g{i}() void {{}} }}; _ = S; return a; }}\n")
                })
                .collect();
            let facts = read(src.as_bytes()).unwrap();
            assert_eq!(facts.signatures.len(), 2 * n);
            let ids: Vec<String> = (0..n)
                .flat_map(|i| [format!("f{i}"), format!("S{i}"), format!("g{i}")])
                .collect();
            let mut symbols = vec![];
            for (i, pair) in facts.signatures.chunks(2).enumerate() {
                let (outer, inner) = (&pair[0].0, &pair[1].0);
                let s = src[outer.clone()].find("struct").unwrap() + outer.start;
                symbols.push((ids[3 * i].as_str(), outer.clone()));
                symbols.push((ids[3 * i + 1].as_str(), s..inner.end + 2));
                symbols.push((ids[3 * i + 2].as_str(), inner.clone()));
            }
            let mut steps = 0;
            let table = facts.signature_table(&symbols, &mut steps);
            for i in 0..n {
                assert_eq!(table[ids[3 * i].as_str()], 2 * i);
                assert_eq!(table[ids[3 * i + 1].as_str()], 2 * i + 1);
                assert_eq!(table[ids[3 * i + 2].as_str()], 2 * i + 1);
            }
            steps
        };
        let (small, large) = (steps(2_000), steps(4_000));
        assert!(large <= 2 * small + 2, "{small} {large}");
    }
}
