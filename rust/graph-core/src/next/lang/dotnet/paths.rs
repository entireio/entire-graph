//! The name chain a C# call's receiver spells, read from the parse tree.
//!
//! In `Outer.Inner.Ping()` the callee is `Ping` and its receiver is the
//! chain `Outer.Inner`, which may be a type path: a namespace, a type and
//! its nested types, segment by segment. Whether it is one is decided in
//! the relation phase from the declarations. Only a chain of plain
//! identifiers, optionally rooted at the keyword `global::`, can spell a
//! path; a generic segment, the keyword `this` or `base`, a call, an element
//! access or a conditional access is an expression of unknown type.
//!
//! Every C# name the receiver chains and the lexical scopes read goes
//! through `csharp_name`, and the two keyword tests they make, `global::`
//! and an accessor's name, through `csharp_keyword`: a verbatim identifier
//! such as `@global` spells a name, never the keyword.
use super::*;
use lexical::ReceiverChain;
use std::ops::Range;

/// The contextual keywords the receiver chains and the lexical scopes test
/// for: `global` in `global::N`, which the grammar parses as an
/// `identifier` wrapping the keyword's own token, and the accessor names,
/// which are keyword tokens. Their verbatim twins, such as `@global`, are
/// a plain `identifier`.
const CONTEXTUAL: &[&str] = &["add", "global", "init", "remove", "set"];

/// The name a C# identifier node spells: its text, without the `@` of a
/// verbatim identifier, which spells the same name as the plain one.
pub(crate) fn csharp_name(n: Node, src: &str) -> Option<&str> {
    let text = src.get(n.start()..n.end())?;
    Some(if verbatim(n, src) { &text[1..] } else { text })
}

/// Whether two C# names are one name: a verbatim `@` spells the plain name,
/// so `@Foo` and `Foo` are the same. Symbol and type-path segments keep
/// the `@` they were declared with; names read through `csharp_name` have
/// none. Every comparison of a looked-up C# name with a declared name or a
/// symbol name goes through this function or `same_path`.
pub(crate) fn same_name(a: &str, b: &str) -> bool {
    bare(a) == bare(b)
}

/// Whether two dotted C# paths name the same path, segment by segment.
pub(crate) fn same_path(a: &str, b: &str) -> bool {
    a.split('.').count() == b.split('.').count()
        && a.split('.').zip(b.split('.')).all(|(a, b)| same_name(a, b))
}

/// A dotted C# path with the `@` of every segment dropped: equal for two
/// paths exactly when `same_path` holds, for keys and sorting.
pub(crate) fn path_key(path: &str) -> String {
    path.split('.').map(bare).collect::<Vec<_>>().join(".")
}

/// The two names a symbol declared as the C# name `name` can carry, plain
/// and verbatim, so a lookup by name finds it either way.
pub(crate) fn spellings(name: &str) -> [String; 2] {
    let name = bare(name);
    [name.to_owned(), format!("@{name}")]
}

fn bare(name: &str) -> &str {
    name.strip_prefix('@').unwrap_or(name)
}

/// The keyword of `CONTEXTUAL` that `n` is, as opposed to a verbatim
/// identifier of the same letters: an accessor name by its token's kind,
/// and `global` by the kind of the token its `identifier` wraps. `@global`
/// wraps no token, so it is never the keyword.
pub(crate) fn csharp_keyword(n: Node) -> Option<&'static str> {
    let contextual = |kind: &[u8]| CONTEXTUAL.iter().find(|k| k.as_bytes() == kind).copied();
    match n.ty() {
        b"identifier" => match n.all_children()[..] {
            [token] if !unsafe { ts_node_is_named(token) } => contextual(token.ty()),
            _ => None,
        },
        kind if !unsafe { ts_node_is_named(n) } => contextual(kind),
        _ => None,
    }
}

/// Whether `n`, an identifier or another name token, is written verbatim,
/// as `@Foo`.
pub(crate) fn csharp_verbatim(n: Node, src: &str) -> bool {
    verbatim(n, src)
}

// Whether `n`, an identifier or another name token such as a lambda's
// implicit parameter, is verbatim. The `@` is part of the identifier token,
// which the grammar hides, so it is read at the node's first byte; an
// identifier wrapping a keyword token is never verbatim.
fn verbatim(n: Node, src: &str) -> bool {
    matches!(n.ty(), b"identifier" | b"implicit_parameter")
        && n.all_children().is_empty()
        && src.as_bytes().get(n.start()) == Some(&b'@')
}

/// For an invocation `<chain>.<name>(...)` whose chain has at least two
/// segments: the start byte of the chain's last segment, where the call
/// scanner sees the receiver, and the chain.
pub(super) fn receiver_chain(n: Node, src: &str) -> Option<(usize, ReceiverChain)> {
    if n.ty() != b"invocation_expression" {
        return None;
    }
    let callee = n.field(b"function")?;
    if callee.ty() != b"member_access_expression" {
        return None;
    }
    let identifier = |n: Option<Node>| {
        let n = n.filter(|n| n.ty() == b"identifier")?;
        Some((n.start(), csharp_name(n, src)?.to_owned()))
    };
    let mut node = callee.field(b"expression")?;
    let verbatim = verbatim_in(node, src);
    // The segments, last first, and where the last one starts.
    let mut segments = Vec::new();
    let global = loop {
        match node.ty() {
            b"member_access_expression" => {
                segments.push(identifier(node.field(b"name"))?);
                node = node.field(b"expression")?;
            }
            b"identifier" => {
                segments.push(identifier(Some(node))?);
                break false;
            }
            b"alias_qualified_name" => {
                // Only the keyword `global::` names the global namespace; an
                // extern alias names an assembly the inventory does not
                // model, and a using alias `@global` is no keyword.
                let alias = node.field(b"alias")?;
                if csharp_keyword(alias) != Some("global") {
                    return None;
                }
                segments.push(identifier(node.field(b"name"))?);
                break true;
            }
            _ => return None,
        }
    };
    // `global::A` alone is one segment, as is a bare identifier.
    if segments.len() < 2 {
        return None;
    }
    let last = segments[0].0;
    let segments: Vec<String> = segments.into_iter().rev().map(|(_, s)| s).collect();
    let spelling = segments.join(".");
    let spelling = if global {
        format!("global::{spelling}")
    } else {
        spelling
    };
    Some((
        last,
        ReceiverChain {
            spelling,
            global,
            segments,
            verbatim,
        },
    ))
}

// Whether an identifier under `n` is written verbatim.
fn verbatim_in(n: Node, src: &str) -> bool {
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        if verbatim(n, src) {
            return true;
        }
        pending.extend(n.children());
    }
    false
}

/// One C# namespace declaration, or the compilation unit, with the `using`
/// directives it holds, read from the syntax tree.
#[derive(Default)]
pub(crate) struct UsingLevel {
    /// Where its directives apply: a block namespace's declaration, a
    /// file-scoped namespace's rest of the file, or the whole file.
    pub(crate) span: Range<usize>,
    /// The full namespace, its segments without a verbatim `@`; "" for the
    /// compilation unit.
    pub(crate) namespace: String,
    pub(crate) directives: Vec<Using>,
    /// Whether its namespace name spells a segment verbatim.
    pub(crate) verbatim_namespace: bool,
    /// Whether the level holds a syntax error, which may hide a directive.
    pub(crate) unreadable: bool,
}

/// A `using` directive.
#[derive(Clone)]
pub(crate) struct Using {
    pub(crate) kind: UsingKind,
    /// The namespace or type it names, segments without a verbatim `@`;
    /// None for a target that is no plain path (a generic type, an extern
    /// alias, a predefined type).
    pub(crate) target: Option<String>,
    /// Whether the target is rooted at the keyword `global::`.
    pub(crate) absolute: bool,
    /// Whether it carries the `global` modifier.
    pub(crate) global: bool,
    /// Whether one of its names is written verbatim.
    pub(crate) verbatim: bool,
}

#[derive(Clone)]
pub(crate) enum UsingKind {
    /// `using N;`
    Open,
    /// `using static T;`
    Static,
    /// `using A = T;`, by the alias name without a verbatim `@`.
    Alias(String),
}

/// The namespace declarations of a C# file and its compilation unit, each
/// with its `using` directives, outermost first.
pub(crate) fn using_levels(root: Node, src: &str) -> Vec<UsingLevel> {
    let mut levels = vec![UsingLevel {
        span: root.start()..src.len() + 1,
        namespace: String::new(),
        directives: vec![],
        verbatim_namespace: false,
        unreadable: false,
    }];
    read_level(root, src, 0, &mut levels);
    levels
}

// The directives and namespace declarations among `body`'s children, into
// the level at `index` and new levels after it.
fn read_level(body: Node, src: &str, mut index: usize, levels: &mut Vec<UsingLevel>) {
    for child in body.children() {
        match child.ty() {
            b"using_directive" => {
                let directive = read_using(child, src);
                let level = &mut levels[index];
                level.unreadable |= directive.is_none();
                level.directives.extend(directive);
            }
            b"namespace_declaration" | b"file_scoped_namespace_declaration" => {
                let parent = &levels[index];
                let Some(name) = child.field(b"name") else {
                    levels[index].unreadable = true;
                    continue;
                };
                let mut segments = Vec::new();
                let Some(false) = path_segments(name, src, &mut segments) else {
                    levels[index].unreadable = true;
                    continue;
                };
                let namespace = match parent.namespace.as_str() {
                    "" => segments.join("."),
                    outer => format!("{outer}.{}", segments.join(".")),
                };
                let file_scoped = child.ty() == b"file_scoped_namespace_declaration";
                // A file-scoped namespace holds the rest of the file.
                let end = if file_scoped {
                    parent.span.end
                } else {
                    child.end()
                };
                let verbatim_namespace = parent.verbatim_namespace || verbatim_in(name, src);
                levels.push(UsingLevel {
                    span: child.start()..end,
                    namespace,
                    directives: vec![],
                    verbatim_namespace,
                    unreadable: false,
                });
                let inner = levels.len() - 1;
                if file_scoped {
                    index = inner;
                } else if let Some(body) = child.field(b"body") {
                    read_level(body, src, inner, levels);
                }
            }
            // An extern alias names an assembly the inventory does not
            // model, and a syntax error may hide a directive.
            b"ERROR" | b"extern_alias_directive" => levels[index].unreadable = true,
            // A directive under `#if` holds only in some builds.
            b"preproc_if" | b"preproc_elif" | b"preproc_else" if holds_directive(child) => {
                levels[index].unreadable = true;
            }
            _ => {}
        }
    }
}

// Whether a `using` directive or a namespace declaration is under `n`.
fn holds_directive(n: Node) -> bool {
    let mut pending = vec![n];
    while let Some(n) = pending.pop() {
        if matches!(
            n.ty(),
            b"using_directive" | b"namespace_declaration" | b"file_scoped_namespace_declaration"
        ) {
            return true;
        }
        pending.extend(n.children());
    }
    false
}

// A `using` directive; None for one with a syntax error.
fn read_using(n: Node, src: &str) -> Option<Using> {
    if unsafe { ts_node_has_error(n) } {
        return None;
    }
    let tokens = n.all_children();
    let global = tokens.iter().any(|t| t.ty() == b"global");
    let alias = n.field(b"name");
    let kind = if tokens.iter().any(|t| t.ty() == b"static") {
        UsingKind::Static
    } else if let Some(alias) = alias {
        UsingKind::Alias(csharp_name(alias, src)?.to_owned())
    } else {
        UsingKind::Open
    };
    // The target is the named child that is not the alias name.
    let target = n
        .children()
        .into_iter()
        .find(|c| alias.is_none_or(|a| a.start() != c.start()) && c.ty() != b"comment")?;
    let mut segments = Vec::new();
    let absolute = path_segments(target, src, &mut segments);
    Some(Using {
        kind,
        target: absolute.map(|_| segments.join(".")),
        absolute: absolute.unwrap_or(false),
        global,
        verbatim: verbatim_in(n, src),
    })
}

// The segments of a dotted C# name into `out`, and whether it is rooted at
// the keyword `global::`; None for a node that is no plain path.
fn path_segments(n: Node, src: &str, out: &mut Vec<String>) -> Option<bool> {
    match n.ty() {
        b"identifier" => {
            out.push(csharp_name(n, src)?.to_owned());
            Some(false)
        }
        b"qualified_name" => {
            let absolute = path_segments(n.field(b"qualifier")?, src, out)?;
            let name = n.field(b"name").filter(|n| n.ty() == b"identifier")?;
            out.push(csharp_name(name, src)?.to_owned());
            Some(absolute)
        }
        b"alias_qualified_name" if n.field(b"alias").and_then(csharp_keyword) == Some("global") => {
            let name = n.field(b"name").filter(|n| n.ty() == b"identifier")?;
            out.push(csharp_name(name, src)?.to_owned());
            Some(true)
        }
        _ => None,
    }
}
