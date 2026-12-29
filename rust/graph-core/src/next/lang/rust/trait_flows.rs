//! Calls on a wrapper's generic field under one explicit trait bound.
//! Only the bound's own methods can propagate a type to the next call.
use super::*;

#[derive(Debug, Default)]
pub(crate) struct Flows {
    pub methods: HashMap<usize, (usize, Output)>,
    pub calls: Vec<Site>,
}

#[derive(Debug)]
pub(crate) enum Output {
    // Associated function with no receiver and an explicit Self result.
    Constructor,
    Same,
    Bound(TypeRef),
    Other,
}

#[derive(Debug)]
pub(crate) struct Site {
    pub root: std::rc::Rc<TypeRef>,
    pub function_end: usize,
    pub start: usize,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub name: Range<usize>,
    pub arity: usize,
    pub associated: bool,
}

fn bound(ty: Node, src: &[u8], scopes: &Scopes<'_>) -> Option<TypeRef> {
    let bounds = ty.child(b"trait_bounds")?.children();
    let [name] = bounds.as_slice() else {
        return None;
    };
    if name.ty() != b"type_identifier" {
        return None;
    }
    let mut path = scopes.type_at(0, &[text(*name, src)?])?;
    if let TypeRef::Elsewhere { exact, .. } = &mut path {
        *exact = true;
    }
    Some(path)
}

fn arity(list: Node) -> usize {
    list.children()
        .into_iter()
        .filter(|p| !matches!(p.ty(), b"line_comment" | b"block_comment"))
        .count()
}

fn declarations(out: &mut Flows, item: Node, src: &[u8], scopes: &Scopes<'_>) -> Option<()> {
    if item.field(b"type_parameters").is_some() || item.child(b"where_clause").is_some() {
        return None;
    }
    let members = item.field(b"body")?.children();
    let mut assoc = HashMap::new();
    for a in members.iter().filter(|a| a.ty() == b"associated_type") {
        if a.field(b"type_parameters").is_some() || a.child(b"where_clause").is_some() {
            continue;
        }
        assoc
            .entry(a.field(b"name")?.text(src))
            .and_modify(|t| *t = None)
            .or_insert_with(|| bound(*a, src, scopes));
    }
    for m in members {
        let Some(list) = m.field(b"parameters") else {
            continue;
        };
        if m.field(b"type_parameters").is_some() {
            continue;
        }
        match list.child(b"self_parameter") {
            None if m.child(b"where_clause").is_none()
                && m.field(b"return_type")
                    .is_some_and(|t| t.text(src) == b"Self")
                && list.children().iter().all(|p| {
                    matches!(p.ty(), b"line_comment" | b"block_comment" | b"parameter")
                        && !p
                            .field(b"pattern")
                            .is_some_and(|pat| pat.text(src) == b"self")
                }) =>
            {
                out.methods
                    .insert(m.end(), (arity(list), Output::Constructor));
                continue;
            }
            Some(p) if p.text(src) == b"self" => (),
            _ => continue,
        }
        let output = match m.field(b"return_type") {
            Some(t) if t.text(src) == b"Self" => Output::Same,
            Some(t)
                if t.ty() == b"scoped_type_identifier"
                    && t.field(b"path")?.text(src) == b"Self" =>
            {
                assoc
                    .get(t.field(b"name")?.text(src))
                    .and_then(Option::as_ref)
                    .cloned()
                    .map_or(Output::Other, Output::Bound)
            }
            _ => Output::Other,
        };
        out.methods
            .insert(m.end(), (arity(list).saturating_sub(1), output));
    }
    Some(())
}

struct Binding<'a> {
    name: &'a [u8],
    range: Range<usize>,
    steps: Option<Vec<Step>>,
}

fn steps(
    mut expr: Node,
    parameter: Option<&[u8]>,
    fields: &[&[u8]],
    bindings: &[Binding<'_>],
    src: &[u8],
) -> Option<Vec<Step>> {
    let mut chain = Vec::new();
    while expr.ty() == b"call_expression" && chain.len() < 8 {
        let fun = expr.field(b"function")?;
        if fun.ty() == b"scoped_identifier" {
            let path = fun.field(b"path")?;
            if path.ty() != b"identifier" || Some(path.text(src)) != parameter {
                return None;
            }
            let name = fun.field(b"name")?;
            chain.push(Step {
                name: name.start()..name.end(),
                arity: arity(expr.field(b"arguments")?),
                associated: true,
            });
            chain.reverse();
            return Some(chain);
        }
        if fun.ty() != b"field_expression" {
            return None;
        }
        let name = fun.field(b"field")?;
        chain.push(Step {
            associated: false,
            name: name.start()..name.end(),
            arity: arity(expr.field(b"arguments")?),
        });
        expr = fun.field(b"value")?;
    }
    if expr.ty() == b"field_expression"
        && expr.field(b"value")?.ty() == b"self"
        && fields.contains(&expr.field(b"field")?.text(src))
    {
        chain.reverse();
        return Some(chain);
    }
    if expr.ty() != b"identifier" {
        return None;
    }
    let mut result = bindings
        .iter()
        .rev()
        .find(|b| b.name == expr.text(src) && b.range.contains(&expr.start()))?
        .steps
        .clone()?;
    if result.len() + chain.len() > 8 {
        return None;
    }
    result.extend(chain.into_iter().rev());
    Some(result)
}

fn calls(
    out: &mut Flows,
    f: Node,
    parameter: &[u8],
    fields: &[&[u8]],
    root: &std::rc::Rc<TypeRef>,
    src: &[u8],
) -> Option<()> {
    let body = f.field(b"body")?;
    // An inner item is in scope even before its textual declaration.
    // When it could rename the type parameter, keep only field roots.
    let mut check = vec![body];
    let mut parameter = Some(parameter);
    while let Some(n) = check.pop() {
        if n.ty() == b"use_declaration"
            || matches!(
                n.ty(),
                b"type_item"
                    | b"struct_item"
                    | b"enum_item"
                    | b"mod_item"
                    | b"trait_item"
                    | b"union_item"
            ) && n
                .field(b"name")
                .is_some_and(|name| Some(name.text(src)) == parameter)
        {
            parameter = None;
            break;
        }
        check.extend(n.children());
    }
    let mut stack = vec![body];
    let mut bindings = Vec::new();
    while let Some(n) = stack.pop() {
        match n.ty() {
            b"closure_expression"
            | b"function_item"
            | b"const_item"
            | b"static_item"
            | b"mod_item"
            | b"token_tree"
            | b"attribute_item"
            | b"macro_definition"
            | b"for_expression"
            | b"match_arm" => continue,
            b"if_expression" | b"while_expression"
                if n.field(b"condition")
                    .is_some_and(|c| matches!(c.ty(), b"let_condition" | b"let_chain")) =>
            {
                continue
            }
            b"let_declaration" => {
                let pat = n.field(b"pattern")?;
                let scope = n.parent()?.end();
                if bindings.len() >= 128 {
                    return None;
                }
                if pat.ty() == b"identifier" {
                    // Reassignment cannot change an inferred Rust type.
                    let value = n.field(b"value").filter(|_| n.field(b"type").is_none());
                    bindings.push(Binding {
                        name: pat.text(src),
                        range: n.end()..scope,
                        steps: value.and_then(|v| steps(v, parameter, fields, &bindings, src)),
                    });
                } else {
                    let mut pats = vec![pat];
                    while let Some(p) = pats.pop() {
                        if matches!(p.ty(), b"identifier" | b"shorthand_field_identifier") {
                            bindings.push(Binding {
                                name: p.text(src),
                                range: n.end()..scope,
                                steps: None,
                            });
                        } else {
                            pats.extend(p.children())
                        }
                    }
                }
            }
            b"call_expression" => {
                if let Some(path) = steps(n, parameter, fields, &bindings, src)
                    .filter(|p| p.last().is_some_and(|s| !s.associated))
                {
                    out.calls.push(Site {
                        root: root.clone(),
                        start: n.start(),
                        function_end: f.end(),
                        steps: path,
                    });
                }
            }
            _ => (),
        }
        stack.extend(n.children().into_iter().rev());
    }
    Some(())
}

// Accept only the direct, non-specialized mapping Wrapper<T> in both the
// declaration and impl. Matching names on an unrelated struct give no type.
fn wrapper(
    out: &mut Flows,
    item: Node,
    src: &[u8],
    scopes: &Scopes<'_>,
    types: &HashMap<usize, Node>,
) -> Option<()> {
    if item.field(b"trait").is_some() || item.child(b"where_clause").is_some() {
        return None;
    }
    let params = item.field(b"type_parameters")?.children();
    let [param] = params.as_slice() else {
        return None;
    };
    let root = std::rc::Rc::new(bound(*param, src, scopes)?);
    let ty = item.field(b"type").filter(|t| t.ty() == b"generic_type")?;
    let args = ty.field(b"type_arguments")?.children();
    let [arg] = args.as_slice() else { return None };
    if arg.text(src) != param.field(b"name")?.text(src) {
        return None;
    }
    let name = ty.field(b"type").filter(|n| n.ty() == b"type_identifier")?;
    let TypeRef::Here { end, .. } = scopes.type_at(0, &[text(name, src)?])? else {
        return None;
    };
    let decl = types.get(&end)?;
    let params = decl.field(b"type_parameters")?.children();
    let [declared] = params.as_slice() else {
        return None;
    };
    let key = declared.field(b"name")?.text(src);
    let mut fields = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for field in decl
        .field(b"body")?
        .children()
        .into_iter()
        .filter(|f| f.ty() == b"field_declaration")
    {
        let name = field.field(b"name")?.text(src);
        if !seen.insert(name) {
            return None;
        }
        if field.field(b"type")?.text(src) == key {
            fields.push(name)
        }
    }
    if fields.is_empty() {
        return None;
    }
    for f in item
        .field(b"body")?
        .children()
        .into_iter()
        .filter(|n| n.ty() == b"function_item")
    {
        if f.child(b"where_clause").is_none()
            && f.field(b"parameters")
                .and_then(|list| list.child(b"self_parameter"))
                .is_some()
        {
            calls(out, f, arg.text(src), &fields, &root, src);
        }
    }
    Some(())
}

pub(super) fn collect(tree: Node, src: &[u8], scopes: &Scopes<'_>) -> Flows {
    let mut out = Flows::default();
    let items = tree.children();
    let types = items
        .iter()
        .filter(|n| n.ty() == b"struct_item")
        .map(|n| (n.end(), *n))
        .collect();
    for item in items {
        match item.ty() {
            b"trait_item" => {
                declarations(&mut out, item, src, scopes);
            }
            b"impl_item" => {
                wrapper(&mut out, item, src, scopes, &types);
            }
            _ => (),
        }
    }
    out.calls
        .sort_unstable_by_key(|site| site.steps.last().map(|s| s.name.start));
    out
}

#[test]
fn generic_field_methods_follow_only_confirmed_associated_bounds() {
    let files = [
        (
            "src/lib.rs",
            r#"mod ops;
use crate::ops::{Vector,Compare,Mask};
struct Wrapper<T> { inner: T }
struct Other;
impl Other { fn any(self) -> bool { false } }
impl<V:Vector> Wrapper<V> {
    fn test(&self, x: V) -> bool {
        let a = self.inner.compare(x);
        let b = self.inner.compare(x);
        let merged = a.merge(b);
        let mask = merged.mask();
        mask.any()
    }
    fn loaded(&self, x: V) -> bool {
        let value = V::load(0);
        let mut mask = value.compare(x).mask();
        mask.any()
    }
    fn unexpected(&self) -> bool { V::other().any() }
    fn wrong_arity(&self, x: V) -> bool { V::load().compare(x).mask().any() }
    fn hidden(&self, x: V) -> bool { type V = Other; V::load(0).compare(x).mask().any() }
    fn chained(&self, x: V) -> bool { self.inner.compare(x).mask().any() }
    fn shadow(&self, x: V) -> bool {
        let mask = self.inner.compare(x).mask();
        let mask = Other;
        mask.any()
    }
}
"#,
        ),
        (
            "src/ops.rs",
            r#"pub trait Vector: Copy {
    type Eq: Compare;
    fn load(n: usize) -> Self;
    fn other() -> usize;
    fn compare(self, rhs:Self) -> Self::Eq;
}
pub trait Compare {
    type Mask: Mask;
    fn merge(self, rhs:Self) -> Self;
    fn mask(self) -> Self::Mask;
}
pub trait Mask {
    fn any(self) -> bool;
}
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
    let mut pairs = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && r.to_id.contains("src/ops.rs:method:") {
                pairs.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (from, to) in [
        ("Wrapper.loaded", "Vector.compare"),
        ("Wrapper.loaded", "Compare.mask"),
        ("Wrapper.loaded", "Mask.any"),
        ("Wrapper.test", "Vector.compare"),
        ("Wrapper.test", "Compare.merge"),
        ("Wrapper.test", "Compare.mask"),
        ("Wrapper.test", "Mask.any"),
        ("Wrapper.chained", "Mask.any"),
        ("Wrapper.shadow", "Compare.mask"),
    ] {
        assert!(
            pairs
                .iter()
                .any(|(a, b)| a.ends_with(from) && b.ends_with(to)),
            "{from} to {to}: {pairs:?}"
        );
    }
    assert!(
        !pairs.iter().any(|(a, b)| [
            "Wrapper.shadow",
            "Wrapper.unexpected",
            "Wrapper.hidden",
            "Wrapper.wrong_arity"
        ]
        .iter()
        .any(|name| a.ends_with(name))
            && b.ends_with("Mask.any")),
        "{pairs:?}"
    );
}
