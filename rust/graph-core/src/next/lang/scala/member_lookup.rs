use super::*;

impl<'a> Calls<'a> {
    // Singleton-only names already use qualified dispatch. Only a name
    // in both namespaces needs a separate term lookup.
    pub(super) fn scala_companion(&self, name: &str) -> bool {
        let mut types = self
            .named(name)
            .filter(|ty| ty.language == "Scala" && is_type(ty));
        types
            .clone()
            .any(|ty| self.type_imports.scala.is_object(ty))
            && types.any(|ty| !self.type_imports.scala.is_object(ty))
    }
    fn scala_factory_owner(&self, factory: &Symbol) -> Option<&'a Symbol> {
        let file = if factory.file_path == self.source.path {
            self.source
        } else {
            self.modules.file(&factory.file_path)?
        };
        let crate::syntax::call_sites::Exclusions::ScalaCalls(sites) = &file.call_exclusions else {
            return None;
        };
        let (ty, at) = sites.declared_result(&factory.name, factory.source_start_byte)?;
        match self.type_imports.scala.type_at(file, factory, ty, Some(at)) {
            type_imports::Choice::Bound(owner) => Some(owner),
            _ => None,
        }
    }

    pub(super) fn scala_chain_type(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        receiver: &str,
        at: usize,
        ctor: bool,
        depth: usize,
        prefix: &str,
        scala_factories: &HashMap<usize, &Symbol>,
    ) -> type_imports::Choice<'a> {
        match &self.source.call_exclusions {
            // A selector is not a bare factory. A missing declaration
            // or result cannot borrow a same-named return in this file.
            crate::syntax::call_sites::Exclusions::ScalaCalls(_)
                if !ctor && selector_prefix(prefix) =>
            {
                let factory = scala_factories
                    .get(&at)
                    .copied()
                    .or_else(|| idx.scala.selected_at(from, at));
                let Some(owner) = factory.and_then(|s| self.scala_factory_owner(s)) else {
                    return type_imports::Choice::Blocked;
                };
                type_imports::Choice::Bound(owner)
            }
            crate::syntax::call_sites::Exclusions::ScalaCalls(sites) if depth == 0 => {
                let declared = if ctor {
                    Some((receiver, at))
                } else {
                    sites.factory_result(receiver, at)
                };
                if let Some((ty, at)) = declared {
                    let type_imports::Choice::Bound(owner) =
                        self.type_imports
                            .scala
                            .type_at(self.source, from, ty, Some(at))
                    else {
                        return type_imports::Choice::Blocked;
                    };
                    type_imports::Choice::Bound(owner)
                } else {
                    type_imports::Choice::Unconstrained
                }
            }
            _ => type_imports::Choice::Unconstrained,
        }
    }
}
