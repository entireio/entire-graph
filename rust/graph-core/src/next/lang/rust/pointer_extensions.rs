//! A method of a trait imported for raw pointers. Keep declaration and
//! application evidence independent: the impl can be in another source file.
use super::*;
use std::collections::HashSet;

#[derive(Default, Debug)]
pub(crate) struct Extensions {
    /// (trait method declaration end, mutable pointer, argument count).
    pub methods: HashSet<(usize, bool, usize)>,
    pub imports: Vec<TypeRef>,
    pub calls: Vec<Site>,
}

#[derive(Debug)]
pub(crate) struct Site {
    pub receiver: Range<usize>,
    pub name: Range<usize>,
    pub mutable: bool,
    pub arguments: usize,
    pub function_end: usize,
}

// An inherent pointer operation (or a prelude trait) takes precedence over
// this limited extension lookup. Unknown casts and smart pointers never enter.
fn reserved(name: &str) -> bool {
    matches!(
        name,
        "add"
            | "addr"
            | "align_offset"
            | "as_mut"
            | "as_ref"
            | "as_uninit_mut"
            | "as_uninit_ref"
            | "byte_add"
            | "byte_offset"
            | "byte_offset_from"
            | "byte_offset_from_unsigned"
            | "byte_sub"
            | "cast"
            | "cast_const"
            | "cast_mut"
            | "copy_from"
            | "copy_from_nonoverlapping"
            | "copy_to"
            | "copy_to_nonoverlapping"
            | "drop_in_place"
            | "expose_provenance"
            | "get_unchecked_mut"
            | "guaranteed_eq"
            | "guaranteed_ne"
            | "is_aligned"
            | "is_aligned_to"
            | "is_empty"
            | "is_null"
            | "len"
            | "map_addr"
            | "mask"
            | "offset"
            | "offset_from"
            | "offset_from_unsigned"
            | "read"
            | "read_unaligned"
            | "read_volatile"
            | "replace"
            | "sub"
            | "sub_ptr"
            | "swap"
            | "to_raw_parts"
            | "with_addr"
            | "with_metadata_of"
            | "wrapping_add"
            | "wrapping_byte_add"
            | "wrapping_byte_offset"
            | "wrapping_byte_sub"
            | "wrapping_offset"
            | "wrapping_sub"
            | "write"
            | "write_bytes"
            | "write_unaligned"
            | "write_volatile"
            | "clone"
            | "clone_from"
            | "eq"
            | "ne"
            | "cmp"
            | "partial_cmp"
            | "min"
            | "max"
            | "clamp"
            | "into"
            | "try_into"
            | "to_owned"
            | "as_ptr"
            | "hash"
    )
}

fn pointer_impl(item: Node, src: &[u8]) -> Option<(&[u8], bool)> {
    let ty = item.field(b"type").filter(|t| t.ty() == b"pointer_type")?;
    let tr = item
        .field(b"trait")
        .filter(|t| t.ty() == b"type_identifier")?;
    let params = item.field(b"type_parameters")?.children();
    let [var] = params.as_slice() else {
        return None;
    };
    if var.ty() != b"type_parameter"
        || var.field(b"bounds").is_some()
        || item.child(b"where_clause").is_some()
        || var.field(b"name")?.text(src) != ty.field(b"type")?.text(src)
    {
        return None;
    }
    Some((tr.text(src), ty.child(b"mutable_specifier").is_some()))
}

fn arguments(list: Node) -> usize {
    list.children()
        .into_iter()
        .filter(|x| !matches!(x.ty(), b"line_comment" | b"block_comment"))
        .count()
}

fn site(call: Node, src: &[u8], params: &HashMap<&[u8], bool>, end: usize) -> Option<Site> {
    let fun = call
        .field(b"function")
        .filter(|n| n.ty() == b"field_expression")?;
    let recv = fun.field(b"value").filter(|r| r.ty() == b"identifier")?;
    let mutable = *params.get(recv.text(src))?;
    let method = fun
        .field(b"field")
        .filter(|m| m.ty() == b"field_identifier")?;
    if reserved(std::str::from_utf8(method.text(src)).ok()?) {
        return None;
    }
    Some(Site {
        receiver: recv.start()..recv.end(),
        name: method.start()..method.end(),
        mutable,
        arguments: arguments(call.field(b"arguments")?),
        function_end: end,
    })
}

fn collect_calls(out: &mut Vec<Site>, f: Node, src: &[u8]) {
    let (Some(list), Some(body)) = (f.field(b"parameters"), f.field(b"body")) else {
        return;
    };
    let mut params: HashMap<_, _> = list
        .children()
        .into_iter()
        .filter_map(|p| {
            let name = p.field(b"pattern").filter(|n| n.ty() == b"identifier")?;
            let ty = p.field(b"type").filter(|n| n.ty() == b"pointer_type")?;
            Some((name.text(src), ty.child(b"mutable_specifier").is_some()))
        })
        .collect();
    if params.is_empty() {
        return;
    }
    let start = out.len();
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"function_item"
            | b"closure_expression"
            | b"mod_item"
            | b"const_item"
            | b"static_item"
            | b"token_tree"
            | b"macro_definition"
            | b"attribute_item" => continue,
            b"use_declaration" => {
                out.truncate(start);
                return;
            }
            b"let_declaration" | b"let_condition" | b"for_expression" | b"match_arm" => {
                // A shadow anywhere in a function disables that parameter.
                let mut nodes: Vec<_> = n.field(b"pattern").into_iter().collect();
                while let Some(p) = nodes.pop() {
                    if matches!(p.ty(), b"identifier" | b"shorthand_field_identifier") {
                        params.remove(p.text(src));
                    } else {
                        nodes.extend(p.children());
                    }
                }
            }
            b"call_expression" => out.extend(site(n, src, &params, f.end())),
            _ => (),
        }
        stack.extend(n.children());
    }
    let mut kept = start;
    for i in start..out.len() {
        if params.contains_key(&src[out[i].receiver.clone()]) {
            out.swap(i, kept);
            kept += 1;
        }
    }
    out.truncate(kept);
}

pub(super) fn collect(tree: Node, src: &[u8], scopes: &Scopes<'_>) -> Extensions {
    let mut out = Extensions::default();
    let items = tree.children();
    let mut implementations = HashMap::new();
    for item in &items {
        if item.ty() == b"impl_item" {
            if let Some(key) = pointer_impl(*item, src) {
                implementations
                    .entry(key)
                    .and_modify(|one| *one = false)
                    .or_insert(true);
            }
        }
    }
    for item in items {
        match item.ty() {
            b"trait_item" if item.field(b"type_parameters").is_none() => {
                let (Some(name), Some(body)) = (item.field(b"name"), item.field(b"body")) else {
                    continue;
                };
                for mutable in [false, true] {
                    if implementations.get(&(name.text(src), mutable)) != Some(&true) {
                        continue;
                    }
                    for method in body.children() {
                        let Some(list) = method.field(b"parameters") else {
                            continue;
                        };
                        if list
                            .child(b"self_parameter")
                            .is_some_and(|p| p.text(src) == b"self")
                        {
                            out.methods.insert((
                                method.end(),
                                mutable,
                                arguments(list).saturating_sub(1),
                            ));
                        }
                    }
                }
            }
            b"function_item" => collect_calls(&mut out.calls, item, src),
            b"impl_item" => {
                for f in item
                    .field(b"body")
                    .into_iter()
                    .flat_map(Node::children)
                    .filter(|n| n.ty() == b"function_item")
                {
                    collect_calls(&mut out.calls, f, src);
                }
            }
            _ => (),
        }
    }
    if !out.calls.is_empty() {
        out.calls.sort_unstable_by_key(|c| c.name.start);
        if let Some(scope) = scopes.scopes.first().filter(|s| s.globs.is_empty()) {
            let mut names: Vec<_> = scope.uses.keys().collect();
            names.sort_unstable();
            for name in names {
                if let Some(TypeRef::Elsewhere {
                    name,
                    module: (Root::Own, path),
                    ..
                }) = scopes.type_at(0, std::slice::from_ref(name))
                {
                    out.imports.push(TypeRef::Elsewhere {
                        name,
                        module: (Root::Own, path),
                        exact: true,
                    });
                }
            }
        }
    }
    out
}

#[test]
fn raw_pointer_imports_require_one_applicable_blanket_impl() {
    let files = [
        (
            "src/lib.rs",
            "mod a;\nmod b;\nmod caller;\nmod ambiguous;\n",
        ),
        (
            "src/a.rs",
            r#"
pub trait Measure { fn width(self) -> usize; fn addr(self) -> usize; }
impl<T> Measure for *const T {
    fn width(self) -> usize { 1 }
    fn addr(self) -> usize { 2 }
}
pub trait Special { fn narrow(self) -> usize; }
impl Special for *mut u8 { fn narrow(self)->usize { 7 } }
"#,
        ),
        (
            "src/b.rs",
            r#"
pub trait Also { fn width(self)->usize; }
impl<T> Also for *const T { fn width(self)->usize { 3 } }
"#,
        ),
        (
            "src/caller.rs",
            r#"
use crate::a::{Measure,Special};
fn yes(ptr: *const u8) -> usize { ptr.width() }
fn inherent(ptr: *const u8) -> usize { ptr.addr() }
fn shadow(ptr: *const u8) -> usize { let ptr = value(); ptr.width() }
fn closure(ptr: *const u8) { run(|ptr| ptr.width()); }
fn wrong(ptr: *mut u8) -> usize { ptr.width() }
fn specialized(ptr: *mut u8) -> usize { ptr.narrow() }
fn arity(ptr: *const u8) -> usize { ptr.width(1) }
"#,
        ),
        (
            "src/ambiguous.rs",
            r#"
use crate::a::Measure;
use crate::b::Also;
fn clash(ptr: *const u8) -> usize { ptr.width() }
"#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, src)| crate::model::File {
                id: format!("file:{path}"),
                path: path.into(),
                language: "Rust".into(),
                content: src.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS"
                && r.target_kind == "symbol"
                && (r.to_id.contains(":Measure.")
                    || r.to_id.contains(":Special.")
                    || r.to_id.contains(":Also."))
            {
                calls.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert!(
        matches!(calls.as_slice(),[(from,to)] if from.ends_with(":yes") && to.ends_with(":Measure.width")),
        "{calls:?}"
    );
}
