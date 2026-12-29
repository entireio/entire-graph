//! Directly imported nominal receiver types in Rattle. This evidence is
//! collected before projection, so contracts and ghost clauses cannot make
//! a typed parameter appear to be part of a different declaration.
use super::{line, spelling, stem, Evidence, File, HashMap, Node, Relation, Scope, Symbol};

#[derive(Default)]
pub(super) struct Named<'a> {
    // Only explicit self/super paths, no prelude, glob or re-export search.
    imports: HashMap<(&'a str, String), (String, String)>,
    owners: HashMap<(&'a str, &'a str), Option<Owner<'a>>>,
    calls: Vec<Call<'a>>,
}

#[derive(Default)]
struct Owner<'a> {
    // None for unit variants, Some(arity) for tuple constructors.
    variants: HashMap<&'a str, Option<usize>>,
    methods: HashMap<&'a str, Option<Method<'a>>>,
}

struct Method<'a> {
    symbol: &'a Symbol,
    arity: usize,
    returns: Option<&'a str>,
    visibility: Option<&'a [u8]>,
}

struct Call<'a> {
    from: &'a Symbol,
    ty: String,
    variant: Option<(&'a str, Option<usize>)>,
    path: Vec<(&'a str, usize)>,
    line: usize,
}

fn text(node: Node, src: &[u8]) -> Option<&str> {
    std::str::from_utf8(node.text(src)).ok()
}

fn count(list: Node) -> usize {
    list.children()
        .into_iter()
        .filter(|x| !matches!(x.ty(), b"line_comment" | b"block_comment"))
        .count()
}

fn imported(path: &str, spec: &[String]) -> Option<(String, String)> {
    let (name, mut module) = spec.split_last()?;
    let mut dir = stem(path)?;
    if let [first, rest @ ..] = module {
        match first.as_str() {
            "self" => module = rest,
            "super" => {
                while let [head, tail @ ..] = module {
                    if head != "super" {
                        break;
                    }
                    if dir.ends_with("/src") || dir == "src" {
                        return None;
                    }
                    dir = dir.rsplit_once('/')?.0;
                    module = tail;
                }
            }
            _ => return None,
        }
    }
    if module.is_empty() {
        return None;
    }
    Some((format!("{dir}/{}", module.join("/")), name.clone()))
}

impl<'a> Named<'a> {
    pub(super) fn declarations(
        &mut self,
        file: &'a File,
        tree: Node,
        headers: &[(usize, Node)],
        imports: &HashMap<String, Option<Vec<String>>>,
    ) -> Option<()> {
        let src = &file.content;
        let path = stem(&file.path)?;
        for (alias, spec) in imports {
            if let Some(target) = spec.as_ref().and_then(|s| imported(&file.path, s)) {
                self.imports.insert((&file.path, alias.clone()), target);
            }
        }
        for node in tree.children() {
            if !matches!(node.ty(), b"struct_item" | b"enum_item")
                || node.field(b"type_parameters").is_some()
            {
                continue;
            }
            let name = text(node.field(b"name")?, src)?;
            let mut owner = Owner::default();
            if node.ty() == b"enum_item" {
                for v in node
                    .field(b"body")?
                    .children()
                    .into_iter()
                    .filter(|x| x.ty() == b"enum_variant")
                {
                    let arity = match v.field(b"body") {
                        None => None,
                        Some(fields) if fields.ty() == b"ordered_field_declaration_list" => {
                            Some(count(fields))
                        }
                        _ => continue,
                    };
                    let key = text(v.field(b"name")?, src)?;
                    if owner.variants.insert(key, arity).is_some() {
                        owner.variants.clear();
                        break;
                    }
                }
            }
            self.owners
                .entry((path, name))
                .and_modify(|one| *one = None)
                .or_insert(Some(owner));
        }
        for &(index, method) in headers {
            let symbol = &file.symbols[index];
            if symbol.kind != "method"
                || method.field(b"type_parameters").is_some()
                || method.child(b"where_clause").is_some()
            {
                continue;
            }
            let Some(imp) = method.parent().and_then(Node::parent).filter(|i| {
                i.ty() == b"impl_item"
                    && i.field(b"trait").is_none()
                    && i.field(b"type_parameters").is_none()
                    && i.child(b"where_clause").is_none()
                    && i.parent().is_some_and(|p| p.ty() == b"source_file")
            }) else {
                continue;
            };
            let Some(name) = imp
                .field(b"type")
                .filter(|t| t.ty() == b"type_identifier")
                .and_then(|t| text(t, src))
            else {
                continue;
            };
            let Some(Some(owner)) = self.owners.get_mut(&(path, name)) else {
                continue;
            };
            let params = method.field(b"parameters")?;
            if !params
                .child(b"self_parameter")
                .is_some_and(|p| p.text(src) == b"self")
            {
                continue;
            }
            let returns = method
                .field(b"return_type")
                .filter(|t| t.ty() == b"type_identifier")
                .and_then(|t| text(t, src));
            owner
                .methods
                .entry(&symbol.name)
                .and_modify(|one| *one = None)
                .or_insert(Some(Method {
                    symbol,
                    arity: count(params).saturating_sub(1),
                    returns,
                    visibility: method.child(b"visibility_modifier").map(|v| v.text(src)),
                }));
        }
        Some(())
    }

    pub(super) fn call(
        &mut self,
        call: Node,
        file: &'a File,
        from: &'a Symbol,
        scopes: &[Scope<'_>],
        scope: usize,
    ) -> Option<()> {
        let src = &file.content;
        let mut recv = call;
        let mut path = Vec::new();
        while let Some(fun) = recv
            .field(b"function")
            .filter(|n| n.ty() == b"field_expression")
        {
            if path.len() >= 4 {
                return None;
            }
            path.push((
                text(fun.field(b"field")?, src)?,
                count(recv.field(b"arguments")?),
            ));
            recv = fun.field(b"value")?;
        }
        if path.is_empty() {
            return None;
        }
        let mut parent = call.parent()?;
        while parent.ty() != b"function_item" {
            if matches!(
                parent.ty(),
                b"closure_expression" | b"const_item" | b"static_item"
            ) {
                return None;
            }
            parent = parent.parent()?;
        }
        if parent.start() != from.source_start_byte {
            return None;
        }
        let container = parent.parent()?;
        if container.ty() != b"source_file" {
            let imp = container.parent()?;
            if container.ty() != b"declaration_list"
                || imp.ty() != b"impl_item"
                || imp.parent()?.ty() != b"source_file"
                || imp.field(b"trait").is_some()
                || imp.field(b"type_parameters").is_some()
            {
                return None;
            }
        }
        let (ty, variant) = if recv.ty() == b"identifier" {
            let param = parent
                .field(b"parameters")?
                .children()
                .into_iter()
                .find(|p| {
                    p.field(b"pattern").is_some_and(|pat| {
                        pat.ty() == b"identifier" && pat.text(src) == recv.text(src)
                    })
                })?;
            (
                param
                    .field(b"type")
                    .filter(|t| t.ty() == b"type_identifier")?,
                None,
            )
        } else {
            let (qualified, arity) = if recv.ty() == b"call_expression" {
                (
                    recv.field(b"function")?,
                    Some(count(recv.field(b"arguments")?)),
                )
            } else {
                (recv, None)
            };
            if qualified.ty() != b"scoped_identifier" {
                return None;
            }
            (
                qualified
                    .field(b"path")
                    .filter(|n| n.ty() == b"identifier")?,
                Some((text(qualified.field(b"name")?, src)?, arity)),
            )
        };
        let ty = spelling(ty, src);
        let var = text(recv, src)?;
        let mut at = scope;
        while at != 0 {
            let current = &scopes[at];
            if current.names.contains_key(&ty)
                || current.wildcard_import
                || current
                    .locals
                    .get(var)
                    .is_some_and(|&start| start <= recv.start())
            {
                return None;
            }
            at = current.parent?;
        }
        self.calls.push(Call {
            from,
            ty,
            variant,
            path,
            line: line(call.field(b"function")?.field(b"field")?),
        });
        Some(())
    }

    fn resolve_call(
        &self,
        modules: &super::exports::Index<'a>,
        call: &Call<'a>,
    ) -> Option<&Symbol> {
        let file = call.from.file_path.as_str();
        let relative = self.imports.get(&(file, call.ty.clone()));
        let (path, ty) = match relative {
            Some((dir, name)) => (dir.as_str(), name.as_str()),
            None => modules.crate_type(file, &call.ty)?,
        };
        let mut owner = self.owners.get(&(path, ty))?.as_ref()?;
        if let Some((key, arity)) = call.variant {
            if *owner.variants.get(key)? != arity {
                return None;
            }
        }
        let mut steps = call.path.iter().rev().peekable();
        while let Some((name, arity)) = steps.next() {
            let method = owner.methods.get(*name)?.as_ref()?;
            if relative.is_none() {
                match method.visibility {
                    Some(b"pub" | b"pub(crate)") => (),
                    Some(b"pub(super)")
                        if file
                            .strip_prefix(path.rsplit_once('/')?.0)?
                            .starts_with('/') =>
                    {
                        ()
                    }
                    _ => return None,
                }
            }
            if method.arity != *arity {
                return None;
            }
            if steps.peek().is_none() {
                return Some(method.symbol);
            }
            let ty = method.returns?;
            if ty != "Self" {
                owner = self.owners.get(&(path, ty))?.as_ref()?
            }
        }
        None
    }

    pub(super) fn resolve(
        &self,
        modules: &super::exports::Index<'a>,
        emit: &mut dyn FnMut(Relation),
    ) {
        for call in &self.calls {
            let Some(to) = self.resolve_call(modules, call) else {
                continue;
            };
            emit(Relation {
                from_id: call.from.id.clone(),
                to_id: to.id.clone(),
                kind: "CALLS".into(),
                confidence: 0.92,
                reason: "Rattle method on an explicitly imported receiver".into(),
                relation_scope: "module".into(),
                resolution: "type_inferred".into(),
                target_kind: "symbol".into(),
                evidence: vec![Evidence::new(
                    "call_site",
                    &call.from.file_path,
                    call.line,
                    call.line,
                    &to.name,
                )],
                ..Default::default()
            });
        }
    }
}
