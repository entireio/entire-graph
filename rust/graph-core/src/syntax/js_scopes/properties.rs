//! Class property evidence collected by the lexical walk. A receiver is
//! keyed by its token, so unrelated bare names never consult the property table.
use super::{text, HashMap, Node, Span};

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct Owner {
    body: usize,
    is_static: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum PropertyType {
    Named(String),
    Factory(String),
    Inherited,
}

#[derive(Default)]
pub(super) struct Properties<'a> {
    members: HashMap<usize, Owner>,
    types: HashMap<(Owner, &'a str), Option<PropertyType>>,
    annotations: HashMap<(Owner, &'a str), Option<PropertyType>>,
    unpacked: HashMap<&'a str, HashMap<Span, (usize, Owner)>>,
    candidates: Vec<(usize, &'a str)>,
    uses: Vec<(usize, Owner, &'a str)>,
}

fn constructed(src: &[u8], expr: Node) -> Option<PropertyType> {
    let expr = if expr.ty() == b"await_expression" {
        expr.children().into_iter().find(|n| n.ty() != b"comment")?
    } else {
        expr
    };
    let ty = match expr.ty() {
        b"new_expression" => expr.field(b"constructor")?,
        b"call_expression" if text(src, expr.field(b"function")?) == "inject" => {
            expr.field(b"arguments")?.children().into_iter().next()?
        }
        b"call_expression" => {
            let function = expr.field(b"function")?;
            return (function.ty() == b"identifier")
                .then(|| PropertyType::Factory(text(src, function).into()));
        }
        _ => return None,
    };
    matches!(ty.ty(), b"identifier" | b"member_expression")
        .then(|| PropertyType::Named(text(src, ty).into()))
}

fn declared(src: &[u8], node: Node) -> Option<PropertyType> {
    let Some(annotation) = node.field(b"type") else {
        return constructed(src, node.field(b"value")?);
    };
    // A nullable type still identifies one receiver. Never select an
    // arbitrary member of a union of distinct types.
    let mut pending = annotation.children();
    let mut result = None;
    while let Some(ty) = pending.pop() {
        let name = match ty.ty() {
            b"comment" => continue,
            b"union_type" | b"parenthesized_type" => {
                pending.extend(ty.children());
                continue;
            }
            b"literal_type" | b"predefined_type"
                if matches!(text(src, ty), "null" | "undefined") =>
            {
                continue
            }
            b"generic_type" => ty.field(b"name")?,
            b"type_identifier" | b"nested_type_identifier" => ty,
            _ => return None,
        };
        let name = text(src, name);
        if result.is_some_and(|old| old != name) {
            return None;
        }
        result = Some(name);
    }
    result.map(|name| PropertyType::Named(name.into()))
}

impl<'a> Properties<'a> {
    fn record(&mut self, owner: Owner, name: &'a str, ty: Option<PropertyType>) {
        self.types
            .entry((owner, name))
            .and_modify(|old| {
                if *old != ty {
                    *old = None;
                }
            })
            .or_insert(ty);
    }

    fn field(&mut self, owner: Owner, name: &'a str, src: &'a [u8], node: Node) {
        if node.field(b"type").is_some() {
            // A constructor assignment from a parameter doesn't erase the
            // declared field type, even when its RHS is not a constructor.
            self.annotations.insert((owner, name), declared(src, node));
        } else if node.field(b"value").is_some() {
            self.record(owner, name, declared(src, node));
        }
    }

    pub(super) fn visit(&mut self, src: &'a [u8], n: Node, parent: Node, ctx: &super::Context) {
        match n.ty() {
            b"method_definition"
            | b"field_definition"
            | b"public_field_definition"
            | b"class_static_block"
                if parent.ty() == b"class_body" =>
            {
                let owner = Owner {
                    body: parent.start(),
                    is_static: n.all_children().iter().any(|c| c.ty() == b"static"),
                };
                self.members.insert(n.start(), owner);
                let Some(name) = n.field(b"name").or_else(|| n.field(b"property")) else {
                    return;
                };
                if n.ty() != b"method_definition" {
                    self.field(owner, text(src, name), src, n);
                } else if text(src, name) == "constructor" {
                    if let Some(params) = n.field(b"parameters") {
                        for param in params.children() {
                            if param.all_children().iter().any(|m| {
                                matches!(
                                    m.ty(),
                                    b"accessibility_modifier" | b"readonly" | b"override_modifier"
                                )
                            }) {
                                if let Some(id) = param.field(b"pattern") {
                                    self.field(owner, text(src, id), src, param);
                                }
                            }
                        }
                    }
                }
            }
            b"variable_declarator"
                if n.field(b"value").is_some_and(|v| v.ty() == b"this")
                    && text(src, parent).starts_with("const") =>
            {
                let Some(owner) = ctx
                    .this_owner
                    .and_then(|start| self.members.get(&start))
                    .copied()
                else {
                    return;
                };
                if let Some(pattern) = n.field(b"name").filter(|p| p.ty() == b"object_pattern") {
                    for id in pattern
                        .children()
                        .into_iter()
                        .filter(|c| c.ty() == b"shorthand_property_identifier_pattern")
                    {
                        self.unpacked
                            .entry(text(src, id))
                            .or_default()
                            .insert(ctx.lexical, (n.end(), owner));
                    }
                }
            }
            b"member_expression"
                if !self.unpacked.is_empty()
                    && n.field(b"object").is_some_and(|o| o.ty() == b"identifier") =>
            {
                let id = n.field(b"object").unwrap();
                if self.unpacked.contains_key(text(src, id)) {
                    self.candidates.push((id.start(), text(src, id)));
                }
            }
            b"member_expression" if n.field(b"object").is_some_and(|o| o.ty() == b"this") => {
                let Some(owner) = ctx
                    .this_owner
                    .and_then(|start| self.members.get(&start))
                    .copied()
                else {
                    return;
                };
                let Some(prop) = n.field(b"property") else {
                    return;
                };
                let name = text(src, prop);
                if parent.ty() == b"assignment_expression"
                    && parent
                        .field(b"left")
                        .is_some_and(|l| l.start() == n.start())
                {
                    self.record(
                        owner,
                        name,
                        parent.field(b"right").and_then(|v| constructed(src, v)),
                    );
                } else if parent.ty() == b"member_expression" {
                    self.uses.push((prop.start(), owner, name));
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish(
        mut self,
        hidden: &[(&str, Span, Option<usize>)],
    ) -> HashMap<usize, PropertyType> {
        // Reuse lexical bindings for shorthand `const { repo } = this`.
        let mut spans = HashMap::<_, Vec<_>>::new();
        if !self.candidates.is_empty() {
            for &(name, span, _) in hidden {
                if self.unpacked.contains_key(name) {
                    spans.entry(name).or_default().push(span);
                }
            }
        }
        for (pos, name) in self.candidates {
            if let Some(span) = spans
                .get(name)
                .into_iter()
                .flatten()
                .filter(|s| s.contains(pos))
                .max_by_key(|s| s.0)
            {
                if let Some(&(_, owner)) = self
                    .unpacked
                    .get(name)
                    .and_then(|bindings| bindings.get(span))
                    .filter(|(end, _)| *end <= pos)
                {
                    self.uses.push((pos, owner, name));
                }
            }
        }
        self.types.extend(self.annotations);
        self.uses
            .into_iter()
            .filter_map(|(pos, owner, name)| match self.types.get(&(owner, name)) {
                Some(Some(ty)) => Some((pos, ty.clone())),
                None if !owner.is_static => Some((pos, PropertyType::Inherited)),
                _ => None,
            })
            .collect()
    }
}
