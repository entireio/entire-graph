//! Field paths rooted at a typed parameter or self. Resolve all intermediate
//! owners by their declarations in this file, even for unexported unions.
//! The final field's type may name a different module.
use super::*;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Paths {
    fields: HashMap<usize, HashMap<Box<[u8]>, Option<usize>>>,
    shadowed: HashMap<usize, HashSet<Box<[u8]>>>,
    sites: Vec<Site>,
}

struct Site {
    function: Range<usize>,
    root: Range<usize>,
    scope: usize,
    ty: Vec<String>,
    fields: Vec<Range<usize>>,
    usage: Usage,
}

enum Usage {
    Call { method: Range<usize>, start: usize },
    Binding(usize),
}

impl Paths {
    pub(super) fn visit(&mut self, n: Node, src: &[u8], cx: &Context) -> Option<()> {
        if n.ty() == b"field_declaration" {
            let owner = n.parent()?.parent()?;
            if matches!(owner.ty(), b"struct_item" | b"union_item") {
                self.fields
                    .entry(owner.end())
                    .or_default()
                    .entry(n.field(b"name")?.text(src).into())
                    .and_modify(|one| *one = None)
                    .or_insert(Some(n.end()));
            }
            return Some(());
        }
        let function = cx.function.as_ref()?;
        if cx.parameters.len() > 32 {
            return None;
        }
        if matches!(
            n.ty(),
            b"let_declaration" | b"let_condition" | b"for_expression" | b"match_arm"
        ) {
            // A shadow anywhere in the function disables the parameter.
            let mut stack = vec![n.field(b"pattern")?];
            while let Some(p) = stack.pop() {
                if matches!(p.ty(), b"identifier" | b"shorthand_field_identifier") {
                    if cx.parameters.iter().any(|v| v.as_bytes() == p.text(src)) {
                        self.shadowed
                            .entry(function.end)
                            .or_default()
                            .insert(p.text(src).into());
                    }
                } else {
                    stack.extend(p.children());
                }
            }
        }
        let (mut value, usage) = match n.ty() {
            b"call_expression" => {
                let callee = n
                    .field(b"function")
                    .filter(|x| x.ty() == b"field_expression")?;
                let field = callee
                    .field(b"field")
                    .filter(|x| x.ty() == b"field_identifier")?;
                (
                    callee.field(b"value")?,
                    Usage::Call {
                        method: field.start()..field.end(),
                        start: callee.start(),
                    },
                )
            }
            b"let_declaration"
                if n.field(b"type").is_none() && n.field(b"pattern")?.ty() == b"identifier" =>
            {
                let value = n.field(b"value")?;
                let inner = if value.ty() == b"reference_expression" {
                    value.field(b"value")?
                } else {
                    value
                };
                (inner, Usage::Binding(value.start()))
            }
            _ => return None,
        };
        let mut fields = Vec::new();
        while value.ty() == b"field_expression" && fields.len() < 8 {
            let field = value.field(b"field")?;
            if !matches!(field.ty(), b"integer_literal" | b"field_identifier") {
                return None;
            }
            fields.push(field.start()..field.end());
            value = value.field(b"value")?;
        }
        if fields.is_empty() || !matches!(value.ty(), b"self" | b"identifier") {
            return None;
        }
        let root = value.text(src);
        let (scope, ty) = if value.ty() == b"self" {
            // Plain self.field and self.0 are already handled.
            if fields.len() == 1 && matches!(usage, Usage::Call { .. }) {
                return None;
            }
            cx.self_path.clone()?
        } else {
            if !cx.parameters.iter().any(|v| v.as_bytes() == root) {
                return None;
            }
            let mut owner = n.parent()?;
            while owner.ty() != b"function_item" {
                if matches!(
                    owner.ty(),
                    b"closure_expression" | b"const_item" | b"static_item"
                ) {
                    return None;
                }
                owner = owner.parent()?;
            }
            let parent = owner.parent()?;
            if !(parent.ty() == b"source_file"
                || (parent.ty() == b"declaration_list"
                    && parent.parent()?.ty() == b"impl_item"
                    && parent.parent()?.parent()?.ty() == b"source_file"))
            {
                return None;
            }
            let param = owner
                .field(b"parameters")?
                .children()
                .into_iter()
                .find(|p| {
                    p.field(b"pattern")
                        .is_some_and(|pat| pat.ty() == b"identifier" && pat.text(src) == root)
                })?;
            let mut ty = param.field(b"type")?;
            if ty.ty() == b"reference_type" {
                ty = ty.field(b"type")?;
            }
            if ty.ty() != b"type_identifier" {
                return None;
            }
            let name = text(ty, src)?;
            if cx.generics.contains(&name) {
                return None;
            }
            // Parameter types are read outside all block-local imports.
            (0, vec![name])
        };
        self.sites.push(Site {
            function: function.clone(),
            root: value.start()..value.end(),
            scope,
            ty,
            fields,
            usage,
        });
        Some(())
    }

    fn field(&self, out: &Facts, owner: &TypeRef, field: &[u8]) -> Option<TypeRef> {
        let TypeRef::Here { end, .. } = owner else {
            return None;
        };
        if field.first()?.is_ascii_digit() {
            let index = std::str::from_utf8(field).ok()?.parse::<usize>().ok()?;
            let i = out
                .tuple_fields
                .binary_search_by_key(&(*end, index), |&(k, _)| k)
                .ok()?;
            return Some(out.tuple_fields[i].1.clone());
        }
        let pos = self.fields.get(end)?.get(field)?.as_ref()?;
        let i = out.fields.binary_search_by_key(pos, |&(k, _)| k).ok()?;
        Some(out.fields[i].1.clone())
    }

    pub(super) fn resolve(&self, out: &mut Facts, scopes: &Scopes<'_>, src: &[u8]) {
        for site in &self.sites {
            if self
                .shadowed
                .get(&site.function.end)
                .is_some_and(|names| names.contains(&src[site.root.clone()]))
            {
                continue;
            }
            let Some(root) = scopes.type_at(site.scope, &site.ty) else {
                continue;
            };
            let Some(mut ty) = site
                .fields
                .iter()
                .rev()
                .try_fold(root, |ty, name| self.field(out, &ty, &src[name.clone()]))
            else {
                continue;
            };
            if let TypeRef::Elsewhere { exact, .. } = &mut ty {
                *exact = true;
            }
            let ty = Owner::Type(ty);
            match &site.usage {
                Usage::Binding(start) => out.bound.push((
                    *start,
                    Bound {
                        ty,
                        built: Built::Literal,
                    },
                )),
                Usage::Call { method, start } => {
                    let Ok(name) = std::str::from_utf8(&src[method.clone()]) else {
                        continue;
                    };
                    out.chains.push(Chain {
                        method: method.clone(),
                        factory: None,
                        string_argument: false,
                        name: name.to_owned(),
                        call: *start..method.end,
                        ty,
                        built: Built::Literal,
                        function: Some(site.function.clone()),
                    });
                }
            }
        }
    }
}

#[test]
fn nested_receiver_paths_require_an_unshadowed_local_declaration() {
    let source = r#"
        struct Target;
        struct Inner { item: Target }
        struct Index { inner: Inner }
        fn direct(s: &Index) { s.inner.item.read(); }
        fn rebound(s: &Index) { let s = other(); s.inner.item.rebound(); }
        fn scoped(s: &Index) { visit(|s| s.inner.item.scoped()); }
        fn generic<Index>(s: &Index) { s.inner.item.generic(); }
        fn missing(s: &Index) { s.absent.item.missing(); }
        struct Conflict { inner: Inner, inner: u8 }
        fn ambiguous(s: &Conflict) { s.inner.item.ambiguous(); }
    "#;
    let file = File {
        id: "file:src/lib.rs".into(),
        path: "src/lib.rs".into(),
        language: "Rust".into(),
        content: source.as_bytes().to_vec(),
        ..Default::default()
    };
    let result = facts(&file, source, None, Some(Vec::new()), &|_| false).expect("parse");
    assert!(
        matches!(result.chains.as_slice(), [Chain{ty:Owner::Type(TypeRef::Here{name,..}),name:method,..}] if name=="Target" && method=="read"),
        "{:?}",
        result.chains
    );
}
