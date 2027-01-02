//! Resolve a Swift overload only when the complete sequence of argument
//! labels selects one method. Unknown signatures leave the old choice intact.
use crate::edges::{resolver, scip};
use crate::model::{File, Symbol};

fn ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// This subset has no nested calls, strings containing separators, trailing
// closures or generic arguments. In particular a dictionary key is not a label.
fn arguments(text: &str) -> Option<Vec<&str>> {
    let (args, rest) = text.strip_prefix('(')?.split_once(')')?;
    if rest.trim_start().starts_with('{')
        || args.contains(['(', '{', '#', '\\', '/', '<', '>', '`'])
    {
        return None;
    }
    if args.trim().is_empty() {
        return Some(Vec::new());
    }
    args.split(',')
        .map(|arg| {
            let arg = arg.trim();
            if arg.is_empty() || arg.matches('"').count() % 2 != 0 {
                return None;
            }
            if arg.starts_with('[') {
                return arg.ends_with(']').then_some("_");
            }
            if arg.contains(['[', ']']) {
                return None;
            }
            if arg.starts_with('"') {
                return arg.ends_with('"').then_some("_");
            }
            match arg.split_once(':') {
                Some((label, value)) if ident(label.trim()) && !value.trim().is_empty() => {
                    Some(label.trim())
                }
                Some(_) => None,
                None => Some("_"),
            }
        })
        .collect()
}

fn accepts(target: &Symbol, labels: &[&str]) -> Option<bool> {
    let (head, tail) = target.signature.split_once('(')?;
    let mut words = head.split_whitespace().rev();
    if words.next()? != target.name || words.next()? != "func" || words.any(|s| s == "class") {
        return None;
    }
    let (params, suffix) = tail.split_once(')')?;
    if params.contains(['(', '<', '[', '\\', '"', '{'])
        || params.contains("...")
        || suffix.contains("where ")
    {
        return None;
    }
    let mut count = 0;
    let mut matched = true;
    let mut saw_default = false;
    for param in params.split(',').filter(|p| !p.trim().is_empty()) {
        let (names, ty) = param.split_once(':')?;
        let mut names = names.split_whitespace();
        let label = names.next()?;
        if !ident(label) || names.next().is_some_and(|s| !ident(s)) || names.next().is_some() {
            return None;
        }
        let (ty, default) = match ty.split_once('=') {
            Some((ty, value)) if ident(value.trim()) => (ty, true),
            Some(_) => return None,
            None => (ty, false),
        };
        if saw_default && !default {
            return None;
        }
        saw_default |= default;
        if !ident(ty.trim().trim_end_matches('?')) {
            return None;
        }
        if labels.get(count) == Some(&label) {
            count += 1;
        } else if !default {
            matched = false;
        }
    }
    Some(matched && count == labels.len())
}

// Receiver sites can be coalesced by spelling. A different invocation in
// this block must never inherit the labels from the first.
pub(in crate::edges) fn select<'a>(
    name: &str,
    block: &str,
    open: usize,
    static_call: bool,
    candidates: impl Iterator<Item = &'a Symbol>,
) -> Option<&'a Symbol> {
    if !block.get(..open)?.trim_end().ends_with(name) || block.match_indices(name).nth(1).is_some()
    {
        return None;
    }
    let labels = arguments(block.get(open..)?)?;
    let mut winner = None;
    let mut count = 0;
    for target in candidates {
        if target.kind != "method" || target.language != "Swift" || target.bodyless || target.local
        {
            return None;
        }
        count += 1;
        if accepts(target, &labels)? && winner.replace(target).is_some() {
            return None;
        }
    }
    let target = winner?;
    let is_static = target.signature.split_whitespace().any(|s| s == "static");
    (count > 1 && static_call == is_static).then_some(target)
}

pub(super) fn fixed_calls<'a>(
    _: &File,
    from: &Symbol,
    name: &str,
    block: &str,
    candidates: &[&'a Symbol],
) -> Option<Vec<(&'a Symbol, usize)>> {
    if from.kind != "method"
        || from.local
        || from.container_id.is_empty()
        || from.name == name
        || candidates
            .iter()
            .any(|t| t.container_id != from.container_id)
        || crate::edges::flows::params(from).contains(name)
    {
        return None;
    }
    let mut tokens = scip::Tokens::default();
    resolver::scan_names_with_sites(block, false, "Swift", false, None, Some(&mut tokens));
    let [at] = tokens.offsets(name) else {
        return None;
    };
    if block.get(..*at)?.trim_end().ends_with('.') {
        return None;
    }
    let args = block.get(*at + name.len()..)?.trim_start();
    let is_static = from.signature.split_whitespace().any(|s| s == "static");
    let target = select(
        name,
        block,
        block.len() - args.len(),
        is_static,
        candidates.iter().copied(),
    )?;
    Some(vec![(target, *at)])
}

#[test]
fn swift_overloads_require_a_unique_complete_label_match() {
    let method = |signature: &str| Symbol {
        name: "open".into(),
        language: "Swift".into(),
        kind: "method".into(),
        signature: signature.to_owned(),
        ..Default::default()
    };
    let instance = method("func open(create: Bool = false)");
    let static_method = method("static func open(_ path: String, create: Bool)");
    let check = |source: &str, static_call: bool, other: &Symbol| {
        select(
            "open",
            source,
            source.find('(').unwrap(),
            static_call,
            [&instance, other].into_iter(),
        )
        .map(|t| t.signature.clone())
    };
    for call in ["open()", "open(create: true)"] {
        assert_eq!(
            check(call, false, &static_method).as_ref(),
            Some(&instance.signature)
        );
    }
    assert_eq!(
        check("Cache.open(path, create: true)", true, &static_method).as_ref(),
        Some(&static_method.signature)
    );
    for call in [
        "open(bad: true)",
        "open(create: build())",
        "open() { x }",
        "open() + open()",
    ] {
        assert!(check(call, false, &static_method).is_none());
    }
    assert!(check("Cache.open()", true, &static_method).is_none());
    assert!(check("open()", false, &method("func open(checked: Bool = true)")).is_none());
    assert!(check(
        "open(create: x)",
        false,
        &method("func open(create: String)")
    )
    .is_none());
    assert!(check("open()", false, &method("func open(_ args: Int...)")).is_none());
    assert!(check("open()", false, &method("func open<T>(_ value: T)")).is_none());
    assert!(check(
        "open()",
        false,
        &method("func open(_ x: Int = 0, _ y: Int)")
    )
    .is_none());
}
