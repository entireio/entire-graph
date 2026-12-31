//! Iterative scoped declaration walk. Grammar-specific rules select
//! declarations and supply names before ownership is applied.
use super::*;
use std::borrow::Cow;

pub(super) trait Rules {
    const METHODS: bool = true;
    const NESTED: bool = false;
    const NESTED_CLASSES: bool = false;
    const SIBLING_SCOPES: bool = false;
    fn kind(n: Node, scoped: bool, overload: bool) -> Option<Kind>;
    fn name<'a>(n: Node, _children: &[Node], src: &'a [u8]) -> Cow<'a, [u8]> {
        Cow::Borrowed(n.name(src, LIMIT))
    }
    fn extra(_: Node, _: &[u8], _: u32, _: &mut Declarations) {}
    fn owner(_: Node, _: &[u8]) -> Option<&[u8]> {
        None
    }
    fn sibling(_: Node, _: &[u8]) -> Option<&[u8]> {
        None
    }
    fn overload(_: Node, _: &[Node], _: &[u8]) -> bool {
        false
    }
}

// Inputs that only need diagnostics still observe the traversal limit.
pub(super) struct Diagnostics;
impl Rules for Diagnostics {
    fn kind(_: Node, _: bool, _: bool) -> Option<Kind> {
        None
    }
}

#[path = "../lang/python/nodes.rs"]
mod python;
pub(super) use python::Python;
#[path = "../lang/rust/nodes.rs"]
mod rust;
pub(super) use rust::Rust;
#[path = "../lang/c_family/nodes.rs"]
mod objectivec;
pub(super) use objectivec::ObjectiveC;
#[path = "../lang/scripting/perl_nodes.rs"]
mod perl;
pub(super) use perl::Perl;
#[path = "../lang/ruby/nodes.rs"]
mod ruby;
pub(super) use ruby::Ruby;
#[path = "../lang/shell/nodes.rs"]
mod bash;
pub(super) use bash::Bash;

pub(super) fn walk<R: Rules>(root: Node, src: &[u8]) -> Declarations {
    let mut out = Declarations::default();
    let mut scopes = Vec::<Vec<u8>>::new();
    let mut stack = vec![(root, 0, None::<usize>, false, false, false)];
    while let Some((n, depth, mut scope, mut callable, mut local, overload)) = stack.pop() {
        if depth >= LIMIT {
            out.exceeded = true;
            continue;
        }
        let children = n.children();
        R::extra(n, src, depth, &mut out);
        if let Some(mut kind) = R::kind(n, scope.is_some(), overload) {
            let spelling = R::name(n, &children, src);
            let name = spelling.as_ref();
            if !name.is_empty() {
                let is_fn = matches!(kind, Kind::Function | Kind::Method);
                let flags = if is_fn && local { LOCAL } else { 0 };
                if is_fn && scope.is_some() && !callable && R::METHODS {
                    kind = Kind::Method
                }
                // A Python class body binds nested classes alongside methods.
                // A class inside a method starts its own local scope instead.
                let nested_class = R::NESTED_CLASSES && kind == Kind::Class && !callable;
                let full = if let Some(owner) =
                    scope.filter(|_| is_fn || kind == Kind::Field || nested_class)
                {
                    [scopes[owner].as_slice(), b".", name].concat()
                } else {
                    name.to_vec()
                };
                let id = out.emit(n, kind, None, &full, flags);
                out.rows[id].unqualified = name.len();
                if matches!(
                    kind,
                    Kind::Class
                        | Kind::Struct
                        | Kind::Trait
                        | Kind::Module
                        | Kind::Type
                        | Kind::Interface
                ) {
                    scope = Some(scopes.len());
                    scopes.push(full);
                    callable = false;
                } else if is_fn {
                    local = true;
                    if R::NESTED && scope.is_some() {
                        // Keep the callable name for descendants without borrowing
                        // the resizable output buffer.
                        scope = Some(scopes.len());
                        scopes.push(full);
                        callable = true;
                    }
                }
            }
        }
        if let Some(ty) = R::owner(n, src) {
            scope = Some(scopes.len());
            scopes.push(ty.to_vec());
            callable = false;
        }
        let overload = R::overload(n, &children, src);
        if R::SIBLING_SCOPES {
            let begin = stack.len();
            for child in children {
                stack.push((child, depth + 1, scope, callable, local, overload));
                if let Some(name) = R::sibling(child, src) {
                    scope = Some(scopes.len());
                    scopes.push(name.to_vec());
                }
            }
            stack[begin..].reverse();
            continue;
        }
        stack.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, depth + 1, scope, callable, local, overload)),
        );
    }
    out
}
