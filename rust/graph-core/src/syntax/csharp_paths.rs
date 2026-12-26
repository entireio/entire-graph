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

    // Every identifier and accessor keyword in `src`, with the keyword
    // `csharp_keyword` reads and the name `csharp_name` reads.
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
            if matches!(
                n.ty(),
                b"identifier" | b"set" | b"init" | b"add" | b"remove"
            ) {
                found.push((
                    src[n.start()..n.end()].to_owned(),
                    csharp_keyword(n),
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
                   class C { P Q { set { value.X(); @value.X(); } } P R { init {} } \
                   event E F { add {} remove {} } \
                   void M() { global::N.T.Run(); @global::N.T.Run(); @this.X(); } }";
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
        for accessor in ["set", "init", "add", "remove"] {
            assert_eq!(pick(accessor), [(Some(accessor), accessor)]);
        }
        // Names outside the table are never keywords; a verbatim name
        // spells the name without its `@`.
        assert_eq!(pick("value"), [(None, "value")]);
        assert_eq!(pick("@value"), [(None, "value")]);
        assert_eq!(pick("@this"), [(None, "this")]);
        assert_eq!(pick("Other"), [(None, "Other")]);
    }
}
