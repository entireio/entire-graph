//! The name chain a C# call's receiver spells, read from the parse tree.
//!
//! In `Outer.Inner.Ping()` the callee is `Ping` and its receiver is the
//! chain `Outer.Inner`, which may be a type path: a namespace, a type and
//! its nested types, segment by segment. Whether it is one is decided in
//! the relation phase from the declarations. Only a chain of plain
//! identifiers, optionally rooted at `global::`, can spell a path; a
//! generic segment, `this`, `base`, a call, an element access or a
//! conditional access is an expression of unknown type.
use super::*;

/// For an invocation `<chain>.<name>(...)` whose chain has at least two
/// segments: the start byte of the chain's last segment, where the call
/// scanner sees the receiver, and the chain without whitespace or comments.
pub(super) fn receiver_chain(n: Node, src: &str) -> Option<(usize, String)> {
    if n.ty() != b"invocation_expression" {
        return None;
    }
    let callee = n.field(b"function")?;
    if callee.ty() != b"member_access_expression" {
        return None;
    }
    // A verbatim identifier `@x` spells the same name as `x`.
    let text = |n: Node| {
        src.get(n.start()..n.end())
            .map(|t| t.strip_prefix('@').unwrap_or(t))
    };
    let mut node = callee.field(b"expression")?;
    let mut segments = Vec::new();
    let mut last = None;
    let root = loop {
        match node.ty() {
            b"member_access_expression" => {
                let name = node.field(b"name").filter(|n| n.ty() == b"identifier")?;
                last.get_or_insert(name.start());
                segments.push(text(name)?);
                node = node.field(b"expression")?;
            }
            b"identifier" => break text(node)?.to_owned(),
            b"alias_qualified_name" => {
                // Only `global::` names the global namespace; an extern
                // alias names an assembly the inventory does not model.
                let alias = node.field(b"alias").and_then(text)?;
                let name = node.field(b"name").filter(|n| n.ty() == b"identifier")?;
                if alias != "global" {
                    return None;
                }
                last.get_or_insert(name.start());
                break format!("global::{}", text(name)?);
            }
            _ => return None,
        }
    };
    // `global::A` alone is one segment, as is a bare identifier.
    let last = last.filter(|_| !segments.is_empty())?;
    let mut chain = root;
    for segment in segments.into_iter().rev() {
        chain.push('.');
        chain.push_str(segment);
    }
    Some((last, chain))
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
                let chain = s.receiver_chain(at)?;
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
}
