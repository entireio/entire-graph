//! One projection from a reference receiver: a declared field or a
//! method with a declared reference result, optionally bound to a local.
use super::{HashMap, Kind, Node, Receiver, References, Scope};

pub(super) fn kind(ty: Node, src: &[u8]) -> Option<Kind> {
    if ty.ty() != b"reference_type" {
        return None;
    }
    let mutable = ty.child(b"mutable_specifier").is_some();
    let inner = ty.field(b"type")?;
    match inner.ty() {
        b"array_type" if inner.field(b"length").is_none() => {
            Some(if mutable { Kind::MutSlice } else { Kind::Slice })
        }
        b"primitive_type" if !mutable && inner.text(src) == b"str" => Some(Kind::Str),
        _ => None,
    }
}

pub(super) fn fields(n: Node, src: &[u8]) -> HashMap<&str, Option<Kind>> {
    let mut fields = HashMap::new();
    if let Some(body) = n.field(b"body") {
        for f in body
            .children()
            .into_iter()
            .filter(|f| f.ty() == b"field_declaration")
        {
            if let Some(name) = f
                .field(b"name")
                .and_then(|n| std::str::from_utf8(n.text(src)).ok())
            {
                fields
                    .entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| f.field(b"type").and_then(|ty| kind(ty, src)));
            }
        }
    }
    fields
}

// A known binding with no usable initializer prevents falling through
// to a parameter with the same spelling.
pub(super) fn local(
    recv: Node,
    src: &[u8],
    scopes: &[Scope],
    mut i: usize,
) -> Option<(Option<Node>, usize)> {
    let name = std::str::from_utf8(recv.text(src)).ok()?;
    loop {
        let level = &scopes[i];
        if let Some(at) = level.locals.get(name).filter(|&&at| at <= recv.start()) {
            return Some((level.initializers.get(at).copied(), i));
        }
        if level.names.contains_key(name) {
            return None;
        }
        i = level.parent?;
    }
}

pub(super) fn initializer(decl: Node, recv: Node, src: &[u8]) -> Option<Node> {
    let pat = decl.field(b"pattern")?;
    let value = decl.field(b"value")?;
    if pat.ty() == b"identifier" {
        return Some(value);
    }
    if pat.ty() != b"tuple_pattern" || value.ty() != b"tuple_expression" {
        return None;
    }
    let names = pat.children();
    let items = value.children();
    if names.len() != items.len()
        || names.iter().any(|n| n.ty() != b"identifier")
        || items
            .iter()
            .any(|n| matches!(n.ty(), b"line_comment" | b"block_comment"))
    {
        return None;
    }
    let position = names.iter().position(|p| p.text(src) == recv.text(src))?;
    items.get(position).copied()
}

#[derive(Clone, Copy)]
enum Source<'a> {
    This(&'a str),
    Parameter(Kind),
}

#[derive(Clone, Copy)]
pub(super) struct Projection<'a> {
    source: Source<'a>,
    name: &'a str,
    arguments: Option<usize>,
}

impl<'a> Projection<'a> {
    pub(super) fn new(
        expr: Node,
        parent: Node,
        src: &'a [u8],
        scopes: &[Scope],
        scope: usize,
    ) -> Option<Self> {
        let (field, arguments) = if expr.ty() == b"call_expression" {
            let count = expr
                .field(b"arguments")?
                .children()
                .iter()
                .filter(|v| !matches!(v.ty(), b"line_comment" | b"block_comment"))
                .count();
            (expr.field(b"function")?, Some(count))
        } else {
            (expr, None)
        };
        if field.ty() != b"field_expression" {
            return None;
        }
        let recv = field.field(b"value")?;
        let params = parent.field(b"parameters")?;
        let source = match recv.ty() {
            b"self" if params.child(b"self_parameter")?.text(src) == b"self" => {
                let imp = parent.parent()?.parent()?;
                if imp.ty() != b"impl_item"
                    || imp.field(b"trait").is_some()
                    || imp.parent()?.ty() != b"source_file"
                {
                    return None;
                }
                Source::This(
                    std::str::from_utf8(imp.field(b"type")?.field(b"type")?.text(src)).ok()?,
                )
            }
            b"identifier" if local(recv, src, scopes, scope).is_none() => {
                let p = params.children().into_iter().find(|p| {
                    p.field(b"pattern").is_some_and(|pat| {
                        pat.ty() == b"identifier" && pat.text(src) == recv.text(src)
                    })
                })?;
                Source::Parameter(kind(p.field(b"type")?, src)?)
            }
            _ => return None,
        };
        Some(Self {
            source,
            name: std::str::from_utf8(field.field(b"field")?.text(src)).ok()?,
            arguments,
        })
    }

    pub(super) fn kind(self, refs: &References<'a>, path: &'a str) -> Option<Kind> {
        let kind = match self.source {
            Source::This(ty) => refs.kind(path, ty)?,
            Source::Parameter(kind) => kind,
        };
        if let Some(count) = self.arguments {
            let method = refs.lookup(path, Receiver::Parameter(kind), self.name)?;
            return method.returns.filter(|_| method.arity == count);
        }
        let owner = refs.owners.get(&(super::root(path), kind))?.as_ref()?;
        // Fields may be private. Require access from the owner or its
        // child module with a direct parent import.
        if refs.kind(path, owner.name)? != kind {
            return None;
        }
        *owner.fields.get(self.name)?
    }
}
