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
    Array(String),
    Factory(String),
    Intersection { base: String, members: Vec<String> },
}

#[derive(Default)]
struct Member {
    // A prototype accessor intercepts assignment, but cannot intercept
    // definition of an instance field by a base class initializer.
    accessor: bool,
    initialized_field: bool,
    evidence: Option<Option<PropertyType>>,
}

/// Keep evidence in the declaring file. Use the existing resolved parent
/// chain rather than matching base names in source text.
#[derive(Default)]
pub(crate) struct PropertyFacts {
    sites: HashMap<usize, Owner>,
    types: HashMap<Owner, HashMap<String, Member>>,
    bodies: HashMap<usize, usize>,
    ids: HashMap<usize, String>,
    by_id: HashMap<String, usize>,
}

impl PropertyFacts {
    pub(super) fn bind(&mut self, file: &super::File) {
        if self.sites.is_empty() {
            return;
        }
        for class in file.symbols.iter().filter(|s| s.kind == "class") {
            if let Some(&body) = self.bodies.get(&class.source_start_byte) {
                self.ids.insert(body, class.id.clone());
                self.by_id.insert(class.id.clone(), body);
            }
        }
        self.bodies.clear();
    }
    pub(super) fn is_empty(&self) -> bool {
        self.sites.is_empty()
    }

    pub(crate) fn at(
        &self,
        pos: usize,
        name: &str,
        parents: &HashMap<&str, &str>,
    ) -> Option<Option<&PropertyType>> {
        let mut owner = *self.sites.get(&pos)?;
        let mut intercepted = false;
        for _ in 0..32 {
            if let Some(member) = self.types.get(&owner).and_then(|fields| fields.get(name)) {
                intercepted |= member.accessor;
                if let Some(ty) = &member.evidence {
                    return Some(if intercepted && !member.initialized_field {
                        None
                    } else {
                        ty.as_ref()
                    });
                }
            }
            let Some(body) = self
                .ids
                .get(&owner.body)
                .and_then(|id| parents.get(id.as_str()))
                .and_then(|id| self.by_id.get(*id))
            else {
                break;
            };
            owner.body = *body;
        }
        Some(None)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Binding {
    Local,
    This { end: usize, member: usize },
    Declaration(usize),
}

enum Access<'a> {
    Read(usize),
    Write(&'a str, Option<PropertyType>),
}

#[derive(Default)]
pub(super) struct Properties<'a> {
    bodies: HashMap<usize, usize>,
    members: HashMap<usize, Owner>,
    types: HashMap<(Owner, &'a str), Option<PropertyType>>,
    initializers: Vec<(Owner, &'a str, usize)>,
    facts: PropertyFacts,
    own_names: Vec<(Owner, &'a str)>,
    annotations: HashMap<(Owner, &'a str), Option<PropertyType>>,
    unpacked: HashMap<&'a str, HashMap<Span, (usize, Owner)>>,
    qualified: Vec<(usize, &'a str, Access<'a>)>,
    candidates: Vec<(usize, &'a str)>,
    uses: Vec<(usize, Owner)>,
}

fn constructed(src: &[u8], expr: Node) -> Option<PropertyType> {
    let mut expr = expr;
    for _ in 0..super::super::LIMIT {
        let children = || expr.children().into_iter().filter(|n| n.ty() != b"comment");
        expr = match expr.ty() {
            b"await_expression"
            | b"as_expression"
            | b"satisfies_expression"
            | b"parenthesized_expression"
            | b"non_null_expression" => children().next()?,
            b"type_assertion" => children().last()?,
            _ => break,
        };
    }
    let ty = match expr.ty() {
        b"new_expression" => expr.field(b"constructor")?,
        b"call_expression" if text(src, expr.field(b"function")?) == "inject" => expr
            .field(b"arguments")?
            .children()
            .into_iter()
            .find(|child| child.ty() != b"comment")?,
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
    // Keep an element type distinct from the receiver of the array's
    // own methods. Only accept a single plain T[] annotation. Unions,
    // optional fields, tuples and computed element types need refinement.
    if let Some(array) = annotation.child(b"array_type") {
        if node.all_children().iter().any(|c| c.ty() == b"?") {
            return None;
        }
        let element = array.child(b"type_identifier")?;
        return Some(PropertyType::Array(text(src, element).into()));
    }
    // A nullable type still identifies one receiver. Never select an
    // arbitrary member of a union of distinct types.
    let mut pending = vec![(annotation, false)];
    let mut members = Vec::new();
    let mut result = None;
    while let Some((ty, intersection)) = pending.pop() {
        let name = match ty.ty() {
            b"comment" => continue,
            b"type_annotation" | b"union_type" | b"intersection_type" | b"parenthesized_type" => {
                let in_intersection = match ty.ty() {
                    b"intersection_type" => true,
                    b"union_type" => false,
                    _ => intersection,
                };
                pending.extend(
                    ty.children()
                        .into_iter()
                        .map(|child| (child, in_intersection)),
                );
                continue;
            }
            // Only named additions are safe. Computed keys and index
            // signatures can replace any method on the base type.
            b"object_type" if intersection => {
                for member in ty.children().into_iter().filter(|m| m.ty() != b"comment") {
                    let key = member.field(b"name")?;
                    if key.ty() != b"property_identifier" {
                        return None;
                    }
                    members.push(text(src, key).to_owned());
                }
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
    let base = result?.to_owned();
    Some(if members.is_empty() {
        PropertyType::Named(base)
    } else {
        PropertyType::Intersection { base, members }
    })
}

impl<'a> Properties<'a> {
    fn record(&mut self, owner: Owner, name: &'a str, pos: usize, ty: Option<PropertyType>) {
        self.initializers.push((owner, name, pos));
        self.types
            .entry((owner, name))
            .and_modify(|old| {
                if *old != ty {
                    *old = None;
                }
            })
            .or_insert(ty);
    }

    fn member(&mut self, owner: Owner, name: &str) -> &mut Member {
        self.facts
            .types
            .entry(owner)
            .or_default()
            .entry(name.into())
            .or_default()
    }

    fn field(&mut self, owner: Owner, name: &'a str, src: &'a [u8], node: Node) {
        if node.field(b"value").is_some()
            && matches!(node.ty(), b"field_definition" | b"public_field_definition")
        {
            self.member(owner, name).initialized_field = true;
        }
        if node.field(b"type").is_some() {
            // A constructor assignment from a parameter doesn't erase the
            // declared field type, even when its RHS is not a constructor.
            self.annotations.insert((owner, name), declared(src, node));
        } else if node.field(b"value").is_some() {
            self.record(owner, name, node.start(), declared(src, node));
        } else {
            self.own_names.push((owner, name));
        }
    }

    pub(super) fn visit(&mut self, src: &'a [u8], n: Node, parent: Node, ctx: &super::Context) {
        match n.ty() {
            b"class_body" => {
                self.bodies.insert(parent.start(), n.start());
            }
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
                // JS also permits quoted and computed literal member names.
                // A computed identifier is an expression, not its spelling.
                let key = if name.ty() == b"computed_property_name" {
                    let Some(literal) = name
                        .children()
                        .into_iter()
                        .find(|c| c.ty() != b"comment")
                        .filter(|c| c.ty() == b"string")
                    else {
                        return;
                    };
                    literal
                } else {
                    name
                };
                let key = text(src, key).trim_matches(['\'', '"']);
                if n.ty() != b"method_definition" {
                    self.field(owner, key, src, n);
                } else if key != "constructor" || owner.is_static {
                    // Static methods/accessors hide inherited class members.
                    // A base instance field wins over a prototype member.
                    if owner.is_static {
                        self.own_names.push((owner, key));
                    } else if n
                        .all_children()
                        .iter()
                        .any(|m| matches!(m.ty(), b"get" | b"set"))
                    {
                        self.member(owner, key).accessor = true;
                    }
                } else {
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
            b"member_expression" => {
                let (Some(object), Some(prop)) = (n.field(b"object"), n.field(b"property")) else {
                    return;
                };
                if !matches!(object.ty(), b"this" | b"identifier") {
                    return;
                }
                let name = text(src, object);
                if object.ty() == b"identifier" && self.unpacked.contains_key(name) {
                    self.candidates.push((object.start(), name));
                }
                let access = if parent.ty() == b"assignment_expression"
                    && parent
                        .field(b"left")
                        .is_some_and(|l| l.start() == n.start())
                {
                    Access::Write(
                        text(src, prop),
                        parent.field(b"right").and_then(|v| constructed(src, v)),
                    )
                } else if parent.ty() == b"member_expression"
                    || (parent.ty() == b"subscript_expression"
                        && object.ty() == b"this"
                        && parent
                            .field(b"object")
                            .is_some_and(|field| field.start() == n.start())
                        && parent
                            .field(b"index")
                            .is_some_and(|index| matches!(index.ty(), b"identifier" | b"number")))
                {
                    Access::Read(prop.start())
                } else {
                    return;
                };
                if object.ty() == b"this" {
                    if let Some(&owner) = ctx.this_owner.and_then(|start| self.members.get(&start))
                    {
                        self.access(owner, object.start(), access);
                    }
                } else {
                    self.qualified.push((object.start(), name, access));
                }
            }
            _ => {}
        }
    }

    fn access(&mut self, owner: Owner, pos: usize, access: Access<'a>) {
        match access {
            Access::Read(property) => self.uses.push((property, owner)),
            Access::Write(name, ty) => self.record(owner, name, pos, ty),
        }
    }

    pub(super) fn finish(
        mut self,
        bindings: impl Iterator<Item = (&'a str, Span, Binding)>,
    ) -> PropertyFacts {
        if self.uses.is_empty() && self.candidates.is_empty() && self.qualified.is_empty() {
            return PropertyFacts::default();
        }
        // Both destructuring and initializer lookup use the lexical walk's
        // binding spans. A local constructor or factory cannot be looked
        // up by its module-level spelling in another method.
        let mut spans = HashMap::<_, Vec<_>>::new();
        for (name, span, kind) in bindings {
            if span.0 >= 0 || matches!(kind, Binding::Declaration(_)) {
                spans.entry(name).or_default().push((span, kind));
            }
        }
        let nearest = |name: &str, pos| {
            spans
                .get(name)?
                .iter()
                .filter(|(s, _)| s.contains(pos))
                .max_by_key(|(s, _)| s.0)
                .copied()
        };
        // Defer both reads and writes until the lexical walk has collected
        // all bindings, including aliases hidden by later declarations.
        for (pos, name, access) in std::mem::take(&mut self.qualified) {
            let owner = match nearest(name, pos) {
                Some((_, Binding::This { end, member })) if end <= pos => {
                    self.members.get(&member).copied()
                }
                Some((_, Binding::Declaration(start))) if start <= pos => {
                    self.bodies.get(&start).map(|&body| Owner {
                        body,
                        is_static: true,
                    })
                }
                _ => None,
            };
            if let Some(owner) = owner {
                self.access(owner, pos, access);
            }
        }
        for (owner, name, pos) in self.initializers {
            let Some(ty) = self.types.get_mut(&(owner, name)) else {
                continue;
            };
            let root = match ty.as_ref() {
                Some(PropertyType::Named(path) | PropertyType::Factory(path)) => {
                    path.split_once('.').map_or(path.as_str(), |(root, _)| root)
                }
                _ => continue,
            };
            // A declaration surrounding the class is visible from its
            // methods. A parameter or variable can shadow that declaration
            // even outside the class, as in function wrap(Repo) { ... }.
            if let Some((span, kind)) = nearest(root, pos) {
                if !matches!(kind, Binding::Declaration(_)) || span.0 >= owner.body as isize {
                    *ty = None;
                }
            }
        }
        for (pos, name) in self.candidates {
            if let Some((span, Binding::Local)) = nearest(name, pos) {
                if let Some(&(_, owner)) = self
                    .unpacked
                    .get(name)
                    .and_then(|bindings| bindings.get(&span))
                    .filter(|(end, _)| *end <= pos)
                {
                    self.uses.push((pos, owner));
                }
            }
        }
        // An own member hides a base member. Fill gaps only after collecting
        // assignments so a constructor can still establish the field type.
        for field in self.own_names {
            self.types.entry(field).or_insert(None);
        }
        self.types.extend(self.annotations);
        let mut facts = self.facts;
        facts.bodies = self.bodies;
        for (pos, owner) in self.uses {
            facts.sites.insert(pos, owner);
        }
        for ((owner, name), ty) in self.types {
            facts
                .types
                .entry(owner)
                .or_default()
                .entry(name.into())
                .or_default()
                .evidence = Some(ty);
        }
        facts
    }
}
