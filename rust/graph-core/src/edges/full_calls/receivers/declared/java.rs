//! Java call sites owned by a scoped declaration, a superclass or an
//! overload set. Keep each invocation separate until its target is known.
use super::*;
use crate::syntax::java_scopes::{self, Argument, Call, Method, Receiver};

#[cfg(test)]
mod tests;

mod overloads;
use overloads::Resolver;

/// One syntax pass per source file. The general method table keeps a
/// single declaration per name, so retain the complete Java overload set.
#[derive(Default)]
pub(super) struct Declarations<'a> {
    owners: HashMap<&'a str, &'a Symbol>,
    files: HashMap<&'a str, Option<java_scopes::Facts>>,
    methods: HashMap<(&'a str, &'a str), Vec<&'a Symbol>>,
}

impl<'a> Declarations<'a> {
    fn named_methods<'s>(&'s self, owner: &'s str, name: &'s str) -> &'s [&'a Symbol] {
        self.methods.get(&(owner, name)).map_or(&[], Vec::as_slice)
    }

    pub(super) fn index_java(
        &mut self,
        file: &'a File,
        source: &str,
        budget: Option<&(u64, String)>,
        failures: &mut Vec<Diagnostic>,
    ) {
        self.owners.extend(
            file.symbols
                .iter()
                .filter(|s| is_type(s))
                .map(|s| (s.id.as_str(), s)),
        );
        if !file
            .symbols
            .iter()
            .any(|s| matches!(s.kind.as_str(), "method" | "field"))
        {
            return;
        }
        let facts = java_scopes::read(file, source, budget)
            .map_err(|diagnostic| failures.push(diagnostic))
            .ok();
        for method in file.symbols.iter().filter(|s| s.kind == "method") {
            if facts
                .as_ref()
                .and_then(|f| f.methods.get(&method.source_start_byte))
                .is_some_and(|m| m.anonymous)
            {
                continue;
            }
            self.methods
                .entry((&method.container_id, &method.name))
                .or_default()
                .push(method);
        }
        self.files.insert(&file.path, facts);
    }

    pub(super) fn parameters(&self, path: &str) -> Option<Option<&[java_scopes::Parameter]>> {
        Some(
            self.files
                .get(path)?
                .as_ref()
                .map(|facts| facts.parameters.as_slice()),
        )
    }

    fn facts(&self, symbol: &Symbol) -> Option<&java_scopes::Facts> {
        self.files.get(symbol.file_path.as_str())?.as_ref()
    }
}

impl<'a> Index<'a> {
    fn java_method(&self, method: &Symbol) -> Option<&Method> {
        self.declared
            .java
            .facts(method)?
            .methods
            .get(&method.source_start_byte)
    }
}

impl<'a> Calls<'a> {
    // Resolve a type in its own declaration file. With no import binding
    // a lone name in an unrelated package is not evidence of visibility.
    fn java_type(&self, origin: &Symbol, ty: &str) -> Option<&'a str> {
        if ty.is_empty() || ty.ends_with("[]") {
            return None;
        }
        let source = if origin.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&origin.file_path)?
        };
        let (choice, candidates) = self.receiver_types(source, origin, ty);
        let owner = choice.or_else(|| {
            let namespace = self
                .type_imports
                .namespace(&origin.file_path, origin.source_start_byte);
            let mut visible = candidates.filter(|s| {
                s.language == "Java"
                    && self
                        .type_imports
                        .namespace(&s.file_path, s.source_start_byte)
                        == namespace
                    && (s.container_id.is_empty() || s.file_path == origin.file_path)
            });
            let only = visible.next()?;
            visible.next().is_none().then_some(only)
        })?;
        (owner.language == "Java").then_some(&owner.id)
    }

    // Multi-catch alternatives may share an inherited method. Every
    // alternative must independently reach the same declaration.
    fn java_catch(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        types: &[String],
        name: &str,
        call: &Call,
    ) -> Option<&'a str> {
        let (first, rest) = types.split_first()?;
        let owner = self.java_type(from, first)?;
        if !rest.is_empty() {
            let resolver = Resolver {
                calls: self,
                idx,
                from,
            };
            let target = |id: &str| {
                resolver
                    .select(call, &resolver.candidates(id, name))
                    .map(|s| s.target)
            };
            let expected = target(owner)?;
            for ty in rest {
                if target(self.java_type(from, ty)?)?.id != expected.id {
                    return None;
                }
            }
        }
        Some(owner)
    }

    /// Hand the other scanners the original block except for the method
    /// tokens already accounted for here. Argument calls keep their offsets.
    pub(in crate::edges) fn java_receivers(
        &self,
        idx: &Index<'a>,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) -> Option<String> {
        let caller = idx.java_method(from)?;
        let resolver = Resolver {
            calls: self,
            idx,
            from,
        };
        let field_type = |label: &str| {
            let field = idx.field_declaration(&from.container_id, label)?;
            let ty = idx
                .declared
                .java
                .facts(field)?
                .fields
                .get(&field.source_start_byte)?;
            Some((field, ty))
        };
        let mut masked = None;
        // Each selected method supplies its declared return type to later
        // calls on the result, including a local initialized with that call.
        let mut results: HashMap<usize, (&Symbol, bool)> = HashMap::new();
        for call in &caller.calls {
            let (Some(start), Some(end)) = (
                call.name.start.checked_sub(offset),
                call.name.end.checked_sub(offset),
            ) else {
                continue;
            };
            let Some(name) = block.get(start..end) else {
                continue;
            };
            if caller.anonymous
                && matches!(
                    call.receiver,
                    Receiver::Implicit
                        | Receiver::This
                        | Receiver::Super
                        | Receiver::QualifiedSuper
                        | Receiver::Field
                        | Receiver::Name
                )
            {
                continue;
            }
            let qualified_super = matches!(call.receiver, Receiver::QualifiedSuper);
            let mut static_call = false;
            let (owner, special) = match &call.receiver {
                Receiver::Super => (idx.parent.get(from.container_id.as_str()).copied(), true),
                Receiver::QualifiedSuper => {
                    // Only a direct superinterface can supply an explicit
                    // default call. An enclosing class qualifier is distinct.
                    let Some(id) = self.java_type(from, &call.label) else {
                        continue;
                    };
                    if !idx.interfaces.contains(id) {
                        continue;
                    }
                    let direct = idx
                        .supers
                        .get(from.container_id.as_str())
                        .is_some_and(|supers| supers.contains(&id));
                    (direct.then_some(id), true)
                }
                Receiver::Inferred(ty) | Receiver::Element(ty) => (self.java_type(from, ty), true),
                Receiver::FieldElement(field) => (
                    field_type(field)
                        .and_then(|(origin, ty)| self.java_type(origin, ty.strip_suffix("[]")?)),
                    true,
                ),
                Receiver::Catch(types) => (self.java_catch(idx, from, types, name, call), true),
                Receiver::Implicit | Receiver::This => (Some(from.container_id.as_str()), false),
                Receiver::Variable(ty) | Receiver::Constructed(ty) => {
                    (self.java_type(from, ty), false)
                }
                Receiver::Result(site) => {
                    let Some(&(factory, claimed)) = results.get(site) else {
                        continue;
                    };
                    let owner = idx
                        .java_method(factory)
                        .and_then(|m| self.java_type(factory, &m.result));
                    (owner, claimed)
                }
                Receiver::Field | Receiver::Name => {
                    let owner = if let Some((field, ty)) = field_type(&call.label) {
                        self.java_type(field, ty)
                    } else if matches!(call.receiver, Receiver::Name) {
                        static_call = true;
                        self.java_type(from, &call.label)
                    } else {
                        None
                    };
                    (owner, false)
                }
            };
            let Some(owner) = owner else {
                if special && !matches!(call.receiver, Receiver::Result(_)) {
                    masked.get_or_insert_with(|| block.as_bytes().to_vec())[start..end].fill(b' ');
                }
                continue;
            };
            let mut candidates = resolver.candidates(owner, name);
            let inherited = matches!(call.receiver, Receiver::Implicit)
                && candidates
                    .first()
                    .is_some_and(|m| m.container_id != from.container_id);
            let claimed = special
                || inherited
                || candidates.len() > 1
                || idx.declared.java.named_methods(owner, name).len() > 1;
            if claimed {
                masked.get_or_insert_with(|| block.as_bytes().to_vec())[start..end].fill(b' ');
            } else if candidates.is_empty() {
                continue;
            }
            if static_call {
                candidates.retain(|m| idx.java_method(m).is_some_and(|d| d.is_static));
            }
            let Some(selection) = resolver.select(call, &candidates) else {
                continue;
            };
            let target = selection.target;
            if qualified_super && !idx.java_method(target).is_some_and(|m| m.is_default) {
                continue;
            }
            // An ordinary call stays with the existing scanner, but its
            // result can still be the receiver of a later overload.
            results.insert(call.name.start, (target, claimed));
            if !claimed || target.id == from.id {
                continue;
            }
            let (mut confidence, mut reason): (f64, _) = if selection.used_factory {
                (
                    0.78,
                    "receiver overload resolved via nested argument return type",
                )
            } else if candidates.len() > 1 {
                (
                    0.8,
                    "receiver overload resolved from declared parameters and call arguments",
                )
            } else {
                match call.receiver {
                    Receiver::Super => (0.88, "base call resolved to the declared parent type"),
                    Receiver::QualifiedSuper => {
                        (0.88, "base call resolved to the declared interface default")
                    }
                    Receiver::Inferred(_) | Receiver::FieldElement(_) => {
                        (0.85, "method call resolved via inferred receiver type")
                    }
                    Receiver::Catch(_) => {
                        (0.83, "method call resolved via typed parameter receiver")
                    }
                    Receiver::Element(_) => {
                        (0.83, "method call resolved via the varargs element type")
                    }
                    Receiver::Result(_) => (0.78, "method call resolved via declared return type"),
                    Receiver::Implicit => (0.82, "method call resolved on the enclosing type"),
                    _ => (
                        0.8,
                        "method call resolved to the accessible receiver declaration",
                    ),
                }
            };
            let inherited_reason;
            if target.container_id != owner {
                inherited_reason = format!("{reason} (inherited from a base type)");
                reason = &inherited_reason;
                confidence = confidence.min(0.82);
            }
            let detail = if call.label.is_empty() {
                name.to_owned()
            } else if qualified_super {
                format!("{}.super.{name}", call.label)
            } else if matches!(call.receiver, Receiver::Element(_)) {
                format!("{}[].{name}", call.label)
            } else {
                format!("{}.{name}", call.label)
            };
            let mut send = |to: &Symbol, confidence, reason: &str| {
                let mut r = resolved_call(
                    from,
                    to,
                    confidence,
                    reason,
                    scope(from, to),
                    "type_inferred",
                );
                evidence(&mut r, from, "call_site", &detail);
                if let Some(output) = self.sites {
                    output.token(&r, name, call.name.start);
                }
                emit(r);
            };
            send(target, confidence, reason);
            if idx.interfaces.contains(owner) && !qualified_super {
                for implementation in idx.implementations(owner, name, Some(target)) {
                    if let Some(method) = resolver
                        .candidates(&implementation.container_id, name)
                        .into_iter()
                        .find(|m| !m.bodyless && resolver.same_signature(m, target))
                    {
                        if method.id != from.id {
                            send(method, 0.7, INTERFACE_IMPL);
                        }
                    }
                }
            }
        }
        String::from_utf8(masked?).ok()
    }
}
