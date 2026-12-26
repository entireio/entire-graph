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
//! through `csharp_name`, and every keyword test through `csharp_keyword`:
//! a verbatim identifier such as `@global` or `@this` spells a name, never
//! the keyword.
use super::*;
use lexical::ReceiverChain;

/// The contextual keywords: names that are keywords only in some places.
/// The grammar parses some, such as `global` in `global::N` or `var`, as an
/// `identifier` wrapping the keyword's own token, and others, such as
/// `value`, `dynamic` or `nameof`, as a plain `identifier`. Their verbatim
/// twins, `@global` or `@value`, are always a plain `identifier`.
const CONTEXTUAL: &[&str] = &[
    "add",
    "alias",
    "ascending",
    "async",
    "await",
    "by",
    "descending",
    "dynamic",
    "equals",
    "file",
    "from",
    "get",
    "global",
    "group",
    "init",
    "into",
    "join",
    "let",
    "managed",
    "nameof",
    "notnull",
    "on",
    "orderby",
    "partial",
    "record",
    "remove",
    "required",
    "scoped",
    "select",
    "set",
    "unmanaged",
    "value",
    "var",
    "when",
    "where",
    "yield",
];

/// The name a C# identifier node spells: its text, without the `@` of a
/// verbatim identifier, which spells the same name as the plain one.
pub(crate) fn csharp_name(n: Node, src: &str) -> Option<&str> {
    let text = src.get(n.start()..n.end())?;
    Some(if verbatim(n, src) { &text[1..] } else { text })
}

/// The C# keyword `n` is, as opposed to a verbatim identifier of the same
/// letters: a keyword token, such as `this`, `base` or an accessor's `set`,
/// by its node kind; an `identifier` wrapping a contextual keyword's token,
/// such as `global` or `var`, by that token's kind; `var` as an implicit
/// type; and a plain `identifier` spelling a contextual keyword, such as
/// `value`, `dynamic` or `nameof`, only when it is not verbatim. `@this`,
/// `@global` and `@value` are identifiers, never keywords. A plain
/// identifier `value` or `dynamic` is the keyword only where its context
/// makes it one (`value` in a setter is also a name), so a caller decides
/// from the node's position, not from this answer alone.
pub(crate) fn csharp_keyword(n: Node, src: &str) -> Option<&'static str> {
    let contextual = |kind: &[u8]| CONTEXTUAL.iter().find(|k| k.as_bytes() == kind).copied();
    match n.ty() {
        b"identifier" => match n.all_children()[..] {
            [token] if !unsafe { ts_node_is_named(token) } => contextual(token.ty()),
            [] if !verbatim(n, src) => contextual(csharp_name(n, src)?.as_bytes()),
            _ => None,
        },
        b"implicit_type" => Some("var"),
        b"this" => Some("this"),
        b"base" => Some("base"),
        kind if !unsafe { ts_node_is_named(n) } => contextual(kind),
        _ => None,
    }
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
                if csharp_keyword(alias, src) != Some("global") {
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
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::super::lexical::scopes;
    use super::*;

    fn chains(src: &str) -> Vec<(String, String)> {
        let file = File {
            path: "a.cs".into(),
            language: "C#".into(),
            ..Default::default()
        };
        let s = scopes(&file, src, None).unwrap();
        let mut found: Vec<_> = (0..src.len())
            .filter_map(|at| {
                let chain = &s.receiver_chain(at)?.spelling;
                let end = src[at..]
                    .find(['.', ' ', '/'])
                    .map_or(src.len(), |e| at + e);
                Some((src[at..end].to_owned(), chain.to_owned()))
            })
            .collect();
        found.sort();
        found
    }

    #[test]
    fn receiver_chains_of_identifiers_only() {
        let src = "class C { void M() { Foo.Inner.Ping(); A.B.C.D.Go(); global::N.T.Run(); \
                   Foo /* c */ . Inner.Ping(); Top.Go(); global::T.Go(); x?.Inner.Ping(); \
                   this.Inner.Ping(); G<int>.Inner.Ping(); Foo.G<int>.Ping(); a[0].Inner.Ping(); \
                   F().Inner.Ping(); alias::N.T.Run(); Foo.Inner.Ping; } }";
        assert_eq!(
            chains(src),
            [
                ("D".to_owned(), "A.B.C.D".to_owned()),
                ("Inner".to_owned(), "Foo.Inner".to_owned()),
                ("Inner".to_owned(), "Foo.Inner".to_owned()),
                ("T".to_owned(), "global::N.T".to_owned()),
            ]
        );
    }

    #[test]
    fn verbatim_twins_of_keywords_are_names_in_chains() {
        // `@global::` qualifies by a using alias named global, not by the
        // global namespace; `@this`, `@base` and `@value` are variables;
        // `var` and `@var` both spell the name var in an expression.
        let src = "using @global = Other; class C { void M() { global::N.T.Run(); \
                   @global::N.T.Run(); @this.Inner.Ping(); this.Inner.Ping(); \
                   @base.Inner.Ping(); base.Inner.Ping(); @value.Inner.Ping(); \
                   var.Inner.Ping(); @var.Inner.Ping(); @Foo.@Inner.Ping(); } }";
        // By the last segment: `Inner` four times, then `T`.
        let found: Vec<_> = chains(src).into_iter().map(|(_, chain)| chain).collect();
        assert_eq!(
            found,
            [
                "Foo.Inner",
                "base.Inner",
                "this.Inner",
                "value.Inner",
                "var.Inner",
                "var.Inner",
                "global::N.T",
            ]
        );
    }

    // Every identifier, keyword token and implicit type in `src`, with the
    // keyword `csharp_keyword` reads and the name `csharp_name` reads.
    fn words(src: &str) -> Vec<(String, Option<&'static str>, String)> {
        let file = File {
            path: "a.cs".into(),
            language: "C#".into(),
            ..Default::default()
        };
        let tree = receiver_tree(&file, src, None).unwrap();
        let mut pending = vec![unsafe { ts_tree_root_node(tree.0) }];
        let mut found = Vec::new();
        while let Some(n) = pending.pop() {
            let interesting =
                matches!(n.ty(), b"identifier" | b"this" | b"base" | b"implicit_type")
                    || n.ty() == b"set";
            if interesting {
                found.push((
                    src[n.start()..n.end()].to_owned(),
                    csharp_keyword(n, src),
                    csharp_name(n, src).unwrap_or_default().to_owned(),
                ));
            }
            if n.ty() != b"identifier" {
                pending.extend(n.all_children().into_iter().rev());
            }
        }
        found
    }

    #[test]
    fn a_keyword_and_its_verbatim_twin_differ() {
        let src = "using @global = Other;\n\
                   class C : B { P Q { set { value.X(); @value.X(); } } \
                   void M(dynamic d, @dynamic e) { global::N.T.Run(); @global::N.T.Run(); \
                   this.X(); @this.X(); base.X(); @base.X(); var x = 1; @var y = 1; \
                   nameof(x); @nameof(x); } }";
        let found = words(src);
        let pick = |word: &str| {
            found
                .iter()
                .filter(|(w, _, _)| w == word)
                .map(|(_, k, n)| (*k, n.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(pick("global"), [(Some("global"), "global")]);
        assert_eq!(pick("@global"), [(None, "global"), (None, "global")]);
        assert_eq!(pick("this"), [(Some("this"), "this")]);
        assert_eq!(pick("@this"), [(None, "this")]);
        assert_eq!(pick("base"), [(Some("base"), "base")]);
        assert_eq!(pick("@base"), [(None, "base")]);
        assert_eq!(pick("value"), [(Some("value"), "value")]);
        assert_eq!(pick("@value"), [(None, "value")]);
        assert_eq!(pick("var"), [(Some("var"), "var")]);
        assert_eq!(pick("@var"), [(None, "var")]);
        assert_eq!(pick("dynamic"), [(Some("dynamic"), "dynamic")]);
        assert_eq!(pick("@dynamic"), [(None, "dynamic")]);
        assert_eq!(pick("nameof"), [(Some("nameof"), "nameof")]);
        assert_eq!(pick("@nameof"), [(None, "nameof")]);
        assert_eq!(pick("set"), [(Some("set"), "set")]);
        assert_eq!(pick("Other"), [(None, "Other")]);
    }
}
