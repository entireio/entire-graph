//! Julia lowers a scalar read x[i] to Base.getindex(x, i). Keep the
//! dispatch local to one module with a declared getter for a named
//! concrete receiver or the built-in Tuple family. Index assignment
//! lowers to setindex! and is never a read here.
use super::*;
use std::collections::HashSet;

pub(super) fn head(decl: Node) -> Option<Node> {
    let node = match decl.ty() {
        b"assignment" => *decl.children().first()?,
        b"function_definition" => decl.child(b"signature")?.child(b"call_expression")?,
        _ => return None,
    };
    (node.ty() == b"call_expression").then_some(node)
}

pub(super) fn typed(node: Node, src: &[u8]) -> Option<(&[u8], &[u8])> {
    if node.ty() != b"typed_expression" {
        return None;
    }
    let parts = node.children();
    let [name, ty] = parts.as_slice() else {
        return None;
    };
    (name.ty() == b"identifier" && ty.ty() == b"identifier").then(|| (name.text(src), ty.text(src)))
}

// @nospecialize changes compilation policy, not the dispatch signature.
fn parameter(mut node: Node, src: &[u8]) -> Option<(&[u8], &[u8])> {
    if node.ty() == b"named_argument" {
        node = *node.children().first()?;
    }
    if node.ty() == b"macrocall_expression" {
        let children = node.children();
        let [attr, args] = children.as_slice() else {
            return None;
        };
        if attr.text(src) != b"@nospecialize" {
            return None;
        }
        let args = args.children();
        let [param] = args.as_slice() else {
            return None;
        };
        node = *param;
    }
    if let Some(t) = typed(node, src) {
        return Some(t);
    }
    if node.ty() != b"typed_expression" {
        return None;
    }
    let parts = node.children();
    let [name, ty] = parts.as_slice() else {
        return None;
    };
    if name.ty() != b"identifier" || ty.ty() != b"parametrized_type_expression" {
        return None;
    }
    let base = ty.child(b"identifier")?.text(src);
    (base == b"Tuple" || base == b"AbstractArray").then_some((name.text(src), base))
}

// An unqualified getindex inside a user module may shadow Base.getindex.
// Base's own top-level intrinsic wrapper reads the declared tuple with
// getfield. Only accept that shape or an explicitly qualified extension.
fn tuple_getter(decl: Node, obj: Node, src: &[u8], recv: &[u8], idx: &[u8]) -> bool {
    if obj.ty() != b"macrocall_expression" || decl.ty() != b"assignment" {
        return false;
    }
    let Some(rhs) = decl.children().last().copied() else {
        return false;
    };
    if rhs.ty() != b"call_expression"
        || !rhs
            .child(b"identifier")
            .is_some_and(|n| n.text(src) == b"getfield")
    {
        return false;
    }
    let Some(args) = rhs.child(b"argument_list") else {
        return false;
    };
    matches!(&args.children()[..], [a,b] | [a,b,_] if a.text(src)==recv && b.text(src)==idx)
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    let root = view.root.children();
    let scopes = std::iter::once(view.root)
        .chain(root.into_iter().filter(|n| n.ty() == b"module_definition"));
    for scope in scopes {
        let forms = scope.children();
        let structs: HashSet<_> = forms
            .iter()
            .filter(|n| n.ty() == b"struct_definition")
            .filter_map(|n| n.child(b"type_head")?.child(b"identifier"))
            .map(|n| n.text(src))
            .collect();
        let methods: Vec<_> = forms
            .into_iter()
            .filter_map(|n| {
                let call = head(n)?;
                Some((
                    n,
                    call.children().first()?.text(src),
                    call.child(b"argument_list")?.children(),
                ))
            })
            .collect();
        let mut getters = HashMap::new();
        let mut tuple = None;
        let mut ambiguous = structs.contains(b"Tuple".as_slice());
        for (decl, name, args) in &methods {
            if !matches!(*name, b"getindex" | b"Base.getindex") {
                continue;
            }
            let [obj, index] = args.as_slice() else {
                ambiguous |= args
                    .first()
                    .is_some_and(|first| first.text(src).windows(5).any(|w| w == b"Tuple"));
                continue;
            };
            if obj.text(src).windows(5).any(|w| w == b"Tuple")
                && (obj.text(src).contains(&b'{') || parameter(*obj, src).is_none())
            {
                ambiguous = true;
            }
            if let Some((recv, b"Tuple")) = parameter(*obj, src) {
                // Int wins over Integer, and neither arrays nor Colon can
                // intercept a scalar read. Abstain on any narrower Tuple
                // receiver or an unrecognized index signature.
                match parameter(*index, src) {
                    Some((idx, b"Int"))
                        if (*name == b"Base.getindex"
                            || (scope.ty() != b"module_definition"
                                && tuple_getter(*decl, *obj, src, recv, idx)))
                            && !obj.text(src).contains(&b'{') =>
                    {
                        ambiguous |= tuple.replace(decl.start()).is_some();
                    }
                    Some((_, b"Integer" | b"AbstractArray" | b"Colon")) => {}
                    _ => ambiguous = true,
                }
                continue;
            }
            if *name != b"Base.getindex" {
                continue;
            }
            let Some((_, ty)) = typed(*obj, src) else {
                continue;
            };
            if !structs.contains(ty) {
                continue;
            }
            // A second overload, including an untyped index, needs multiple dispatch.
            let at = typed(*index, src)
                .filter(|(_, t)| matches!(*t, b"Int" | b"Integer"))
                .map(|_| decl.start());
            getters
                .entry(ty)
                .and_modify(|slot| *slot = None)
                .or_insert(at);
        }
        if !ambiguous && tuple.is_some() {
            getters.insert(b"Tuple".as_slice(), tuple);
        }
        if getters.values().all(Option::is_none) {
            continue;
        }
        for (owner, name, args) in methods {
            if matches!(name, b"Base.getindex" | b"getindex") || !owner.text(src).contains(&b'[') {
                continue;
            }
            let params: HashMap<_, _> = args
                .iter()
                .filter_map(|a| {
                    let (name, ty) = parameter(*a, src)?;
                    if !matches!(ty, b"Tuple" | b"Int") {
                        return typed(*a, src);
                    }
                    Some((name, ty))
                })
                .collect();
            for (target, line) in reads(owner, src, &params, &getters) {
                parsed.component_calls.push((owner.start(), target, line));
            }
        }
    }
}

fn reads(
    owner: Node,
    src: &[u8],
    params: &HashMap<&[u8], &[u8]>,
    getters: &HashMap<&[u8], Option<usize>>,
) -> Vec<(usize, usize)> {
    let mut found = std::collections::BTreeMap::new();
    let mut stack: Vec<_> = owner
        .children()
        .into_iter()
        .skip(1)
        .map(|node| (node, None))
        .collect();
    while let Some((node, range)) = stack.pop() {
        let mut children = node.children();
        let mut range = range;
        match node.ty() {
            b"signature"
            | b"quote_statement"
            | b"quote_expression"
            | b"macrocall_expression"
            | b"string_literal"
            | b"command_literal" => continue,
            b"let_statement"
            | b"comprehension_expression"
            | b"arrow_function_expression"
            | b"function_definition"
            | b"do_clause"
            | b"try_statement"
            | b"compound_assignment_expression"
            | b"local_statement"
            | b"global_statement" => return vec![],
            b"assignment" => {
                let Some(lhs) = children.first() else {
                    continue;
                };
                if !matches!(lhs.ty(), b"identifier" | b"open_tuple")
                    || lhs
                        .children()
                        .into_iter()
                        .chain([*lhs])
                        .any(|n| params.contains_key(n.text(src)))
                {
                    return vec![];
                }
                children.remove(0);
            }
            b"for_statement" => {
                let mut bindings = children.iter().filter(|n| n.ty() == b"for_binding");
                let Some(binding) = bindings.next().filter(|_| bindings.next().is_none()) else {
                    return vec![];
                };
                let Some(id) = binding.child(b"identifier") else {
                    return vec![];
                };
                if params.contains_key(id.text(src)) {
                    return vec![];
                }
                range = binding
                    .child(b"range_expression")
                    .filter(|n| {
                        n.text(src).starts_with(b"1:")
                            && n.child(b"range_expression").is_none()
                            && n.child(b"float_literal").is_none()
                    })
                    .map(|_| id.text(src));
            }
            b"index_expression" => {
                let [obj, vector] = children.as_slice() else {
                    continue;
                };
                if obj.ty() != b"identifier" || vector.ty() != b"vector_expression" {
                    continue;
                }
                let Some(target) = params
                    .get(obj.text(src))
                    .and_then(|t| getters.get(*t))
                    .copied()
                    .flatten()
                else {
                    continue;
                };
                let indices = vector.children();
                let [index] = indices.as_slice() else {
                    continue;
                };
                let arg = index.text(src);
                if index.ty() == b"integer_literal"
                    && arg.len() <= 9
                    && arg.iter().all(u8::is_ascii_digit)
                    || index.ty() == b"identifier"
                        && (range == Some(arg) || params.get(arg) == Some(&b"Int".as_slice()))
                {
                    found
                        .entry(target)
                        .and_modify(|line: &mut usize| *line = (*line).min(node.start_line()))
                        .or_insert(node.start_line());
                }
                continue;
            }
            _ => {}
        }
        stack.extend(children.into_iter().map(|n| (n, range)));
    }
    found.into_iter().collect()
}

#[test]
fn index_uses_the_local_concrete_getter_only_for_reads() {
    let src = b"module Boxes
struct Box
 n::Int
end
Base.getindex(b::Box, i::Int) = b.n
first(b::Box) = b[1]
other(b) = b[1]
write(b::Box) = (b[1] = 0)
wrong(b::Box) = b[:tag]
read(b::Box, i::Int) = b[i]
changed(b::Box) = (b = other(); b[1])
function each(b::Box, n::Int)
 for k = 1:n
  use(b[k])
 end
end
function shadow(b::Box)
 for b in boxes
  use(b[1])
 end
end
quoted(b::Box) = :(b[1])
nested(b::Box) = map(b -> b[1], boxes)
end";
    let parsed = crate::syntax::parse("boxes.jl", "Julia", src);
    let sites: Vec<_> = parsed.component_calls.iter().map(|s| s.2).collect();
    assert_eq!(sites, [6, 10, 14]);
    let ambiguous = String::from_utf8_lossy(src)
        .replace("first(b", "Base.getindex(b::Box, k::Integer) = 0\nfirst(b");
    assert!(
        crate::syntax::parse("boxes.jl", "Julia", ambiguous.as_bytes())
            .component_calls
            .is_empty()
    );
}

#[test]
fn julia_tuple_scalar_read_prefers_the_int_method() {
    let src = r#"getindex(@nospecialize(t::Tuple), i::Int) = getfield(t,i)
getindex(@nospecialize(t::Tuple), i::Integer) = getfield(t,Int(i))
getindex(t::Tuple, r::AbstractArray{Int,1}) = nothing
first(t::Tuple{Any,}) = t[1]
at(@nospecialize(t::Tuple), i::Int=1) = t[i]
other(t::Tuple, i::Integer) = t[i]
write(t::Tuple) = (t[1] = 2)
unknown(t) = t[1]
slice(t::Tuple) = t[1:2]
module Other
getindex(t::Tuple, i::Int) = 0
hidden(t::Tuple) = t[1]
end"#;
    let parse =
        |s: &str| crate::syntax::parse("collection.jl", "Julia", s.as_bytes()).component_calls;
    let calls = parse(src);
    assert_eq!(
        calls.iter().map(|x| (x.1, x.2)).collect::<Vec<_>>(),
        [(0, 4), (0, 5)]
    );
    assert!(parse(&format!("{src}\ngetindex(t::Tuple{{Any}}, i::Int) = 0")).is_empty());
    assert!(parse(&src.replace("getfield(t,i)", "unrelated(t, i)")).is_empty());
}
