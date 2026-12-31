//! Negative same-file dispatch evidence. Type families with empty
//! intersection can disprove a name match without choosing another method.
use super::*;
use crate::syntax::call_sites::Exclusions;

fn incompatible(actual: &[u8], formal: &[u8]) -> bool {
    matches!(
        (actual, formal),
        (
            b"Vector" | b"AbstractVector" | b"Array" | b"AbstractArray",
            b"Set" | b"AbstractSet"
        ) | (b"Int" | b"Integer", b"Colon")
    )
}

// Require a single occurrence of the call name in the body. Even a
// second call of unknown type can legitimately reach the same method.
fn occurrences(src: &[u8], id: &[u8]) -> usize {
    src.split(|b| !b.is_ascii_alphanumeric() && !matches!(*b, b'_' | b'!'))
        .filter(|x| *x == id)
        .take(2)
        .count()
}

type Candidates<'a> = HashMap<&'a [u8], Vec<(usize, usize, usize, &'a [u8])>>;

fn collect_method(
    owner: Node,
    src: &[u8],
    targets: &Candidates<'_>,
    out: &mut Vec<(usize, usize)>,
) {
    let Some(head) = index::head(owner) else {
        return;
    };
    let Some(params) = head.child(b"argument_list") else {
        return;
    };
    let mut known: HashMap<_, _> = params
        .children()
        .into_iter()
        .filter_map(|p| index::typed(p, src))
        .map(|(name, ty)| (name, (ty, None)))
        .collect();
    let mut stack: Vec<_> = owner.children().into_iter().skip(1).rev().collect();
    while let Some(node) = stack.pop() {
        match node.ty() {
            b"function_definition"
            | b"macrocall_expression"
            | b"quote_statement"
            | b"quote_expression"
            | b"arrow_function_expression"
            | b"let_statement"
            | b"do_clause"
            | b"try_statement"
            | b"comprehension_expression" => continue,
            b"assignment" => {
                // A direct vector construction dominates later statements
                // of this same block. An earlier use prevents a proof.
                let parts = node.children();
                if let (Some(lhs), Some(rhs)) = (parts.first(), parts.last()) {
                    if lhs.ty() != b"identifier" {
                        continue;
                    }
                    if rhs.ty() == b"call_expression"
                        && rhs.text(src).starts_with(b"Vector{")
                        && rhs
                            .child(b"argument_list")
                            .is_some_and(|args| args.children().is_empty())
                    {
                        if let Some(parent) = node
                            .parent()
                            .filter(|p| matches!(p.ty(), b"if_statement" | b"function_definition"))
                        {
                            if occurrences(owner.text(src), b"Vector") != 1
                                || parent
                                    .children()
                                    .iter()
                                    .any(|c| matches!(c.ty(), b"elseif_clause" | b"else_clause"))
                            {
                                continue;
                            }
                            known.insert(
                                lhs.text(src),
                                (b"Vector".as_slice(), Some((node.end(), parent.end()))),
                            );
                        }
                    }
                }
            }
            b"call_expression" => {
                if let Some(name) = node.children().first().filter(|n| n.ty() == b"identifier") {
                    let id = name.text(src);
                    if let (Some(candidates), Some(args)) =
                        (targets.get(id), node.child(b"argument_list"))
                    {
                        let args = args.children();
                        for &(to, len, pos, ty) in candidates {
                            if len != args.len()
                                || to == owner.start()
                                || args.iter().any(|a| {
                                    matches!(a.ty(), b"splat_expression" | b"named_argument")
                                })
                            {
                                continue;
                            }
                            let arg = args[pos];
                            if arg.ty() != b"identifier" {
                                continue;
                            }
                            let key = arg.text(src);
                            let Some(&(actual, scope)) = known.get(key) else {
                                continue;
                            };
                            if incompatible(actual, ty)
                                && scope.is_none_or(|(start, end)| {
                                    start <= node.start() && node.end() <= end
                                })
                                && occurrences(&src[owner.start()..arg.start()], key) == 1
                                && occurrences(owner.text(src), id) == 1
                            {
                                out.push((owner.start(), to));
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        stack.extend(node.children().into_iter().rev());
    }
}

pub(super) fn collect(view: &View, parsed: &mut Parsed) {
    let src = view.src;
    if ![b"Set".as_slice(), b"Colon"]
        .iter()
        .any(|n| src.windows(n.len()).any(|s| s == *n))
    {
        return;
    }
    let forms = view.root.children();
    // An explicit alias or import can change what a type name denotes.
    // Restrict this evidence to ordinary compilation-unit declarations.
    for &form in &forms {
        let check = match form.ty() {
            b"import_statement" | b"using_statement" => form,
            b"const_statement" => match form
                .child(b"assignment")
                .and_then(|n| n.children().first().copied())
            {
                Some(lhs) => lhs,
                None => form,
            },
            b"assignment" if index::head(form).is_none() => match form.children().first() {
                Some(n) if n.ty() == b"identifier" => *n,
                _ => continue,
            },
            b"struct_definition" | b"abstract_definition" | b"primitive_definition" => {
                let Some(head) = form.child(b"type_head") else {
                    continue;
                };
                if head.text(src).starts_with(b"Set{")
                    && occurrences(head.text(src), b"AbstractSet") == 1
                {
                    continue;
                }
                head
            }
            _ => continue,
        };
        if [
            b"Vector".as_slice(),
            b"Array",
            b"AbstractVector",
            b"AbstractArray",
            b"Set",
            b"AbstractSet",
            b"Int",
            b"Integer",
            b"Colon",
        ]
        .iter()
        .any(|id| occurrences(check.text(src), id) > 0)
        {
            return;
        }
    }
    let mut targets = Candidates::new();
    for &decl in &forms {
        let Some(head) = index::head(decl) else {
            continue;
        };
        let Some(name) = head.child(b"identifier") else {
            continue;
        };
        let Some(args) = head.child(b"argument_list") else {
            continue;
        };
        let args = args.children();
        for (pos, arg) in args.iter().enumerate() {
            if let Some((_, ty @ (b"Set" | b"AbstractSet" | b"Colon"))) = index::typed(*arg, src) {
                targets.entry(name.text(src)).or_default().push((
                    decl.start(),
                    args.len(),
                    pos,
                    ty,
                ));
            }
        }
    }
    if targets.is_empty() {
        return;
    }
    let mut skip = Vec::new();
    for owner in forms {
        collect_method(owner, src, &targets, &mut skip);
    }
    if skip.is_empty() {
        return;
    }
    skip.sort_unstable();
    skip.dedup();
    match &mut parsed.call_exclusions {
        Exclusions::Native(r) if r.is_empty() => {
            parsed.call_exclusions = Exclusions::JuliaDisjoint(skip.into_boxed_slice())
        }
        Exclusions::Measured(f) => f.julia_disjoint = skip,
        _ => {}
    }
}

#[test]
fn julia_disjoint_dispatch_requires_a_single_proven_use() {
    let src = r#"countset(x::Set) = 0
colon_at(t, i::Colon) = t
vector_call(x::AbstractVector) = countset(x)
integer_call(t, i::Integer) = colon_at(t, i)
dynamic(x) = countset(x)
mixed(x::Vector,y) = (countset(x), countset(y))
changed(x::Array) = (x = Set(); countset(x))
possible(x::Set) = countset(x)
function build()
    tmp = Vector{Int}()
    countset(tmp)
end
function captured(Vector)
    tmp = Vector{Int}()
    countset(tmp)
end
"#;
    let parse = |s: &str| crate::syntax::parse("calls.jl", "Julia", s.as_bytes());
    let parsed = parse(src);
    assert!(parsed.failures.is_empty(), "{:?}", parsed.failures);
    let Exclusions::JuliaDisjoint(pairs) = parsed.call_exclusions else {
        panic!("missing exclusions")
    };
    let line = |i| src.as_bytes()[..i].iter().filter(|&&b| b == b'\n').count() + 1;
    assert_eq!(
        pairs
            .iter()
            .map(|&(from, to)| (line(from), line(to)))
            .collect::<Vec<_>>(),
        [(3, 1), (4, 2), (9, 1)]
    );
    assert!(!matches!(
        parse(&format!("const Set = Vector\n{src}")).call_exclusions,
        Exclusions::JuliaDisjoint(_)
    ));
}
