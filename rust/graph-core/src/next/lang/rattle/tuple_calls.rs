//! The bare path in `Wrapper(x).method()` constructs a value. Resolve a
//! directly applicable inherent method before treating it as a trait call.
//! Keep offsets in the cached facts so linking can use the final symbol IDs.
use super::{line, HashMap, Node};
use std::collections::HashSet;

fn implementation(n: Node, src: &[u8]) -> Option<&[u8]> {
    if n.field(b"trait").is_some() || n.child(b"where_clause").is_some() {
        return None;
    }
    let ty = n.field(b"type")?;
    let head = match ty.ty() {
        b"type_identifier" if n.field(b"type_parameters").is_none() => ty,
        b"generic_type" => {
            // An unconstrained impl<T> Wrapper<T> covers every instantiation.
            // Don't infer bounds or specialize an impl from argument text.
            let params = n.field(b"type_parameters")?;
            let args = ty.field(b"type_arguments")?;
            if params.text(src) != args.text(src)
                || params
                    .children()
                    .iter()
                    .any(|p| p.ty() != b"type_parameter" || p.field(b"bounds").is_some())
            {
                return None;
            }
            ty.field(b"type").filter(|t| t.ty() == b"type_identifier")?
        }
        _ => return None,
    };
    Some(head.text(src))
}

// Restrict the lookup to top-level functions in the declaring module. An
// import, pattern or nested declaration can hide the tuple constructor.
pub(super) fn collect(root: Node, src: &[u8], out: &mut Vec<(usize, usize, usize)>) {
    let items = root.children();
    let mut constructors = HashMap::new();
    for item in &items {
        if item.ty() == b"struct_item"
            && item
                .field(b"body")
                .is_some_and(|b| b.ty() == b"ordered_field_declaration_list")
        {
            if let Some(name) = item.field(b"name") {
                constructors
                    .entry(name.text(src))
                    .and_modify(|unique| *unique = false)
                    .or_insert(true);
            }
        }
    }
    if constructors.is_empty() {
        return;
    }
    let mut methods = HashMap::new();
    for item in items.iter().copied().filter(|n| n.ty() == b"impl_item") {
        let Some(owner) =
            implementation(item, src).filter(|ty| constructors.get(ty) == Some(&true))
        else {
            continue;
        };
        let Some(body) = item.field(b"body") else {
            continue;
        };
        for method in body
            .children()
            .into_iter()
            .filter(|n| n.ty() == b"function_item")
        {
            let (Some(name), Some(params)) = (method.field(b"name"), method.field(b"parameters"))
            else {
                continue;
            };
            if method.child(b"where_clause").is_some() || method.field(b"type_parameters").is_some()
            {
                continue;
            }
            let params = params.children();
            if !params
                .first()
                .is_some_and(|p| p.ty() == b"self_parameter" && p.text(src) == b"self")
            {
                continue;
            }
            methods
                .entry((owner, name.text(src), params.len() - 1))
                .and_modify(|slot| *slot = None)
                .or_insert(Some(method.start()));
        }
    }
    if methods.is_empty() {
        return;
    }
    for caller in items.into_iter().filter(|n| n.ty() == b"function_item") {
        let mut hidden = HashSet::new();
        let mut found = Vec::new();
        let mut stack = vec![caller];
        while let Some(n) = stack.pop() {
            match n.ty() {
                b"contract_clause" | b"prove_expression" | b"ghost_block" | b"ghost_field"
                | b"ghost_member" | b"token_tree" | b"antt_text" => continue,
                b"function_item" if n.start() != caller.start() => {
                    if let Some(name) = n.field(b"name") {
                        hidden.insert(name.text(src));
                    }
                    continue;
                }
                b"mod_item" | b"impl_item" | b"closure_expression" => continue,
                b"use_declaration" | b"macro_invocation" => {
                    found.clear();
                    break;
                }
                b"type_identifier"
                    if n.parent().is_some_and(|p| {
                        matches!(p.ty(), b"struct_item" | b"enum_item" | b"union_item")
                    }) =>
                {
                    hidden.insert(n.text(src));
                }
                b"identifier" => {
                    let name = n.text(src);
                    if constructors.contains_key(&name)
                        && !n
                            .parent()
                            .and_then(|p| p.field(b"function"))
                            .is_some_and(|f| f.start() == n.start())
                    {
                        hidden.insert(name);
                    }
                }
                b"call_expression" => {
                    if let Some((ty, method, count, at)) = selection(n, src) {
                        if let Some(Some(target)) = methods.get(&(ty, method, count)) {
                            found.push((ty, *target, at));
                        }
                    }
                }
                _ => {}
            }
            stack.extend(n.children().into_iter().rev());
        }
        for (ty, target, at) in found {
            if !hidden.contains(&ty) {
                out.push((caller.start(), target, at));
            }
        }
    }
}

fn selection(n: Node, src: &[u8]) -> Option<(&[u8], &[u8], usize, usize)> {
    let field = n
        .field(b"function")
        .filter(|f| f.ty() == b"field_expression")?;
    let receiver = field
        .field(b"value")
        .filter(|v| v.ty() == b"call_expression")?;
    let ty = receiver
        .field(b"function")
        .filter(|f| f.ty() == b"identifier")?;
    let method = field
        .field(b"field")
        .filter(|m| m.ty() == b"field_identifier")?;
    let count = n
        .field(b"arguments")?
        .children()
        .into_iter()
        .filter(|a| !matches!(a.ty(), b"line_comment" | b"block_comment"))
        .count();
    Some((ty.text(src), method.text(src), count, line(method)))
}

#[test]
fn rattle_tuple_receivers_require_a_unique_inherent_method() {
    let src = br#"struct Wrap<T>(T);
impl<T> Wrap<T> { fn inner(self) -> T { let Wrap(x) = self; x } }
struct Other(u8);
impl Other { fn inner(self) -> u8 { 0 } }
fn nested() -> u8 { Wrap(Wrap(3u8)).inner().inner() }
fn other() -> u8 { Other(1u8).inner() }
fn hidden(Wrap: fn(u8) -> Other) -> u8 { Wrap(1u8).inner() }
fn local() -> u8 { fn Wrap(n:u8) -> Other { Other(n) } Wrap(2).inner() }
fn imported() -> u8 { use elsewhere::Wrap; Wrap(4).inner() }
struct Only<T>(T);
impl Only<u8> { fn inner(self) -> u8 { 0 } }
fn specialized() -> u8 { Only(1u8).inner() }
struct Read(u8);
impl Read { fn inner(&self) -> u8 { 1 } }
fn borrowed() -> u8 { Read(1).inner() }
struct Named(u8);
impl Acts for Named { fn inner(self) -> u8 { 1 } }
fn by_trait() -> u8 { Named(1).inner() }
fn unknown() -> u8 { factory(1).inner() }
"#;
    let tree = super::Parser::new(unsafe { super::tree_sitter_rattle() })
        .parse(src)
        .expect("Rattle grammar");
    let root = unsafe { super::ts_tree_root_node(tree.0) };
    assert!(!root.has_error());
    let mut facts = Vec::new();
    collect(root, src, &mut facts);
    let text = std::str::from_utf8(src).unwrap();
    assert_eq!(
        facts,
        vec![
            (
                text.find("fn nested").unwrap(),
                text.find("fn inner(self) -> T").unwrap(),
                5
            ),
            (
                text.find("fn other()").unwrap(),
                text.find("fn inner(self) -> u8").unwrap(),
                6
            )
        ]
    );
}
