//! Whether a callable carries a marker that makes it a test whatever its
//! name: an annotation on a Java or Kotlin method, an attribute on a C#
//! method or a Rust function, a decorator on a Python function. Read from
//! the declaration's own syntax nodes; a marker is matched by the last
//! segment of its name, so a qualified spelling counts alike.

use super::*;

pub(super) fn marked(node: Node, src: &[u8], lang: Language) -> bool {
    match lang {
        Language::Rust => rust(node, src),
        Language::Python => python(node, src),
        Language::Java => java(node, src),
        Language::Kotlin => kotlin(node, src),
        Language::CSharp => csharp(node, src),
        _ => false,
    }
}

// The last segment of a dotted or `::`-qualified name.
fn last(name: &[u8]) -> &[u8] {
    let name = trim(name);
    let at = name
        .iter()
        .rposition(|&b| b == b'.' || b == b':')
        .map_or(0, |i| i + 1);
    trim(&name[at..])
}

// The attribute items written before a Rust item, comments between them
// skipped; the test-scope pass reads the same attribute path.
fn rust(node: Node, src: &[u8]) -> bool {
    let mut previous = node.sibling(false);
    while let Some(p) = previous {
        match p.ty() {
            b"attribute_item" => {
                if p.child(b"attribute")
                    .is_some_and(|a| crate::edges::rust_tests::is_test_attribute(a.text(src)))
                {
                    return true;
                }
            }
            b"line_comment" | b"block_comment" => {}
            _ => break,
        }
        previous = p.sibling(false);
    }
    false
}

// `@istest` or `@test`, bare, called or qualified, on the definition's
// decorated_definition parent.
fn python(node: Node, src: &[u8]) -> bool {
    let Some(parent) = node.parent().filter(|p| p.ty() == b"decorated_definition") else {
        return false;
    };
    parent
        .children()
        .into_iter()
        .filter(|c| c.ty() == b"decorator")
        .filter_map(|d| d.children().into_iter().next())
        .any(|e| {
            let e = if e.ty() == b"call" {
                e.field(b"function").unwrap_or(e)
            } else {
                e
            };
            matches!(e.ty(), b"identifier" | b"attribute")
                && matches!(last(e.text(src)), b"istest" | b"test")
        })
}

const JVM: [&[u8]; 5] = [
    b"Test",
    b"ParameterizedTest",
    b"RepeatedTest",
    b"TestFactory",
    b"TestTemplate",
];

fn java(node: Node, src: &[u8]) -> bool {
    node.child(b"modifiers").is_some_and(|m| {
        m.children().into_iter().any(|a| {
            matches!(a.ty(), b"marker_annotation" | b"annotation")
                && a.field(b"name")
                    .is_some_and(|n| JVM.contains(&last(n.text(src))))
        })
    })
}

// A Kotlin annotation names a user type, directly or as a constructor
// invocation with arguments; a use-site target (`@get:`) precedes it.
fn kotlin(node: Node, src: &[u8]) -> bool {
    node.child(b"modifiers").is_some_and(|m| {
        m.children()
            .into_iter()
            .filter(|a| a.ty() == b"annotation")
            .any(|a| {
                a.children().into_iter().any(|c| {
                    let user = match c.ty() {
                        b"user_type" => Some(c),
                        b"constructor_invocation" => c.child(b"user_type"),
                        _ => None,
                    };
                    user.is_some_and(|u| JVM.contains(&last(u.text(src))))
                })
            })
    })
}

const CSHARP: [&[u8]; 7] = [
    b"Test",
    b"TestMethod",
    b"DataTestMethod",
    b"Fact",
    b"Theory",
    b"TestCase",
    b"TestCaseSource",
];

fn csharp(node: Node, src: &[u8]) -> bool {
    node.children()
        .into_iter()
        .filter(|c| c.ty() == b"attribute_list")
        .flat_map(|l| l.children())
        .filter(|a| a.ty() == b"attribute")
        .filter_map(|a| a.field(b"name"))
        .any(|n| {
            let name = last(n.text(src));
            let name = name.strip_suffix(b"Attribute").unwrap_or(name);
            CSHARP.contains(&name)
        })
}
