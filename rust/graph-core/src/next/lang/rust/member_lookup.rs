use super::*;

type SelectedCall<'s> = dyn FnMut(&Symbol, (&str, usize), &str) + 's;

// Rust conventionally uses lowercase modules and uppercase enum names.
// Only the immediate qualifier matters in models::Shape::Circle { ... }.
pub(super) fn rust_variant_prefix(prefix: &str) -> bool {
    prefix
        .trim_end()
        .strip_suffix("::")
        .and_then(|path| {
            path.trim_end()
                .rsplit(|ch: char| !ch.is_alphanumeric() && ch != '_')
                .next()
        })
        .is_some_and(crate::unicode::capitalised)
}

/// What the syntax tree tells of the type of a Rust value. The chained
/// form (`Foo::new().bar()`) and the let form (`let x = Foo::new();
/// x.bar()`) read it the same way and act on it alike.
#[derive(Clone, Copy, Debug)]
enum Answer<'a> {
    /// The repository type it is: the method call binds to it.
    Known(&'a Symbol),
    /// Certainly no type of this repository: a path into a crate no
    /// package of this repository is, a type parameter, a `Result` or
    /// `Option` not unwrapped, or a unit, primitive or other built-in
    /// return. No edge.
    Outside,
    /// Nothing the tree can decide: the call is resolved as it was before
    /// the tree read it.
    Unknown,
}

/// Whether `Box`, `Rc`, `Arc` and `Pin` answer a method of this name
/// themselves.
pub(in crate::edges) fn pointer_method(name: &str) -> bool {
    POINTER_METHODS.contains(&name)
}

/// Methods that `Box`, `Rc`, `Arc` and `Pin` answer themselves, inherently
/// or through a standard trait, before a call dereferences them:
/// `Foo::shared().clone()` clones the `Arc`, not the `Foo`.
const POINTER_METHODS: &[&str] = &[
    "as_mut",
    "as_ptr",
    "as_ref",
    "borrow",
    "borrow_mut",
    "clone",
    "cmp",
    "deref",
    "deref_mut",
    "eq",
    "fmt",
    "ge",
    "get_mut",
    "get_ref",
    "gt",
    "hash",
    "into",
    "into_ref",
    "le",
    "lt",
    "ne",
    "partial_cmp",
    "set",
    "to_owned",
    "to_string",
    "try_into",
    "type_id",
];

impl<'a> Calls<'a> {
    /// Resolve the chained calls and return types of a Rust file on first
    /// use. All callers share the same result. `None` when the file
    /// cannot be parsed in time: its chained calls, and calls that need a
    /// return type declared in it, are then `Unknown` and the parse failure
    /// is recorded.
    pub(in crate::edges::full_calls::receivers) fn rust_facts(
        &self,
        path: &str,
    ) -> Option<std::rc::Rc<crate::syntax::rust_receivers::Facts>> {
        if let Some(found) = self.rust_facts.borrow().get(path) {
            return found.clone();
        }
        let file = if path == self.source.path {
            Some(self.source)
        } else {
            self.modules.file(path)
        };
        let facts = file.filter(|f| f.language == "Rust").and_then(|f| {
            rust_world::read_facts(f, self.scope_timeout, self.modules.rust_registry())
                .map_err(|d| {
                    let mut failures = self.scope_failures.borrow_mut();
                    failures.entry(path.to_owned()).or_insert(d);
                })
                .ok()
        });
        self.rust_facts
            .borrow_mut()
            .insert(path.to_owned(), facts.clone());
        facts
    }

    /// What the declaration of `owner`'s associated function `function`
    /// tells of the type it returns, or, when `tried`, of the type `?`
    /// unwraps from it, for a call on the result of a method a smart
    /// pointer answers itself when `own`.
    fn rust_returned(
        &self,
        idx: &Index<'_>,
        owner: &'a Symbol,
        function: &str,
        tried: bool,
        own: bool,
    ) -> Answer<'a> {
        use crate::syntax::rust_receivers::Returns;
        let Some((declared, _)) = idx.lookup(&owner.id, function) else {
            return Answer::Unknown;
        };
        let range = declared.source_start_byte..declared.source_end_byte;
        let Some((returns, pointed)) = self
            .rust_facts(&declared.file_path)
            .and_then(|facts| Some((facts.returns(range.clone())?.clone(), facts.pointed(range))))
        else {
            return Answer::Unknown;
        };
        // The smart pointer may answer the method itself.
        if pointed && own {
            return Answer::Unknown;
        }
        let returns = match (returns, tried) {
            (Returns::Tried(held), true) => *held,
            // A `Result` or an `Option` itself.
            (Returns::Tried(_), false) | (Returns::Outside, _) => return Answer::Outside,
            // `?` on a type that is neither.
            (_, true) => return Answer::Unknown,
            (returns, false) => returns,
        };
        match returns {
            Returns::SelfType => Answer::Known(owner),
            // Resolved where the function is declared: its file may import
            // the type under a name the caller's file does not.
            Returns::Named(ty) => self.rust_answer(&declared.file_path, &ty),
            Returns::Outside => Answer::Outside,
            Returns::Tried(_) | Returns::Unknown => Answer::Unknown,
        }
    }

    /// What the syntax tree of `file` tells of the type a path written in it
    /// names: the repository type, or certainly none when the path leads
    /// into a crate no package of this repository is.
    fn rust_answer(&self, file: &str, ty: &crate::syntax::rust_receivers::TypeRef) -> Answer<'a> {
        use crate::syntax::rust_receivers::{Root, TypeRef};
        if let Some(found) = self.rust_type(file, ty) {
            return Answer::Known(found);
        }
        match ty {
            TypeRef::Elsewhere {
                module: (Root::Crate(head), _),
                ..
            } if !self.modules.rust_declares_crate(file, head) => Answer::Outside,
            _ => Answer::Unknown,
        }
    }

    /// What the syntax tree tells of the type of a value built from the
    /// type a path names: a struct literal is of that type, an associated
    /// call of the type the function's declaration returns. A function the
    /// owner does not declare, such as a derived `default()`, may return
    /// anything.
    fn rust_value(
        &self,
        idx: &Index<'_>,
        owner: &crate::syntax::rust_receivers::Owner,
        built: &crate::syntax::rust_receivers::Built,
        own: bool,
    ) -> Answer<'a> {
        use crate::syntax::rust_receivers::{Built, Owner};
        let owner = match owner {
            Owner::Type(ty) => self.rust_answer(&self.source.path, ty),
            Owner::Parameter => Answer::Outside,
            Owner::Unknown => Answer::Unknown,
        };
        let Answer::Known(owner) = owner else {
            return owner;
        };
        match built {
            Built::Literal => Answer::Known(owner),
            Built::TupleField(index) => {
                let Some(facts) = self.rust_facts(&owner.file_path) else {
                    return Answer::Unknown;
                };
                let key = (owner.source_end_byte, *index);
                let Ok(i) = facts.tuple_fields.binary_search_by_key(&key, |&(k, _)| k) else {
                    return Answer::Unknown;
                };
                self.rust_answer(&owner.file_path, &facts.tuple_fields[i].1)
            }
            Built::Call(function) => self.rust_returned(idx, owner, function, false, own),
            Built::Tried(function) => self.rust_returned(idx, owner, function, true, own),
        }
    }

    /// How a call on the value the `let` initializer starting at file
    /// offset `at` binds types it, read as `rust_chains` reads a receiver
    /// built the same way: of an ordinary method, then of one a smart
    /// pointer answers itself. A Known type is kept as its symbol's id, an
    /// Outside value has no type; `None` where the tree cannot decide, or
    /// does not read the initializer.
    fn rust_bound(&self, idx: &Index<'_>, at: usize) -> [Option<(String, Source)>; 2] {
        use crate::syntax::rust_receivers::Built;
        let facts = self.rust_facts(&self.source.path);
        let Some(bound) = facts.as_ref().and_then(|facts| facts.bound(at)) else {
            return [None, None];
        };
        let source = match bound.built {
            Built::Literal | Built::TupleField(_) => Source::Local,
            Built::Call(_) | Built::Tried(_) => Source::Factory,
        };
        [false, true].map(
            |own| match self.rust_value(idx, &bound.ty, &bound.built, own) {
                Answer::Known(ty) => Some((ty.id.clone(), source)),
                Answer::Outside => Some((String::new(), Source::Local)),
                Answer::Unknown => None,
            },
        )
    }

    /// The type an associated function's signature names after `->`, found
    /// by name nearest the owner: how a let binding is typed when the
    /// syntax tree cannot tell its type, as before the tree read it.
    pub(super) fn rust_signature_return(
        &self,
        idx: &Index<'_>,
        owner: &'a Symbol,
        method: &str,
    ) -> Option<&'a Symbol> {
        let (ctor, _) = idx.lookup(&owner.id, method)?;
        let result = ctor.signature.split_once("->")?.1.trim();
        let ty = re!(r"^(?:\w+::)*(\w+)(?:<.*>)?(?:\s+where\s+.*)?$").captures(result)?;
        if &ty[1] == "Self" {
            Some(owner)
        } else {
            self.nearest(idx, owner, &ty[1], None)
        }
    }

    pub(super) fn rust_field_receiver(&self, field: &Symbol) -> Option<&'a Symbol> {
        let facts = self.rust_facts(&field.file_path)?;
        let i = facts
            .fields
            .binary_search_by_key(&field.source_end_byte, |entry| entry.0)
            .ok()?;
        let ty = &facts.fields[i].1;
        use crate::syntax::rust_receivers::{Root, TypeRef};
        if let TypeRef::Elsewhere {
            name,
            module: (Root::Own, path),
            ..
        } = ty
        {
            if let [module] = path.as_slice() {
                if let Some(index) = self
                    .modules
                    .rust_included_field_module(&field.file_path, module)
                {
                    let file = self.modules.path(index);
                    let mut matches = self
                        .named(name)
                        .filter(|s| s.file_path == file && is_type(s));
                    return match (matches.next(), matches.next()) {
                        (Some(t), None) => Some(t),
                        _ => None,
                    };
                }
            }
        }
        self.rust_type(&field.file_path, ty)
    }

    /// The type symbol a Rust type path written in `file` names.
    fn rust_type(
        &self,
        file: &str,
        ty: &crate::syntax::rust_receivers::TypeRef,
    ) -> Option<&'a Symbol> {
        let at = self.with_rust_world(|world| world.type_symbol(world.file(file)?, ty))?;
        Some(&self.modules.inventory().files[at.0 as usize].symbols[at.1 as usize])
    }

    /// Whether a Rust method name at file offset `at` is called on a value
    /// built in the same expression whose type the syntax tree decides,
    /// which `rust_chains` resolves. A call whose type it cannot decide, or
    /// in the arguments of a macro a `macro_rules!` of the repository may
    /// stand for, is left to the passes that resolved it before the tree
    /// read it.
    pub(in crate::edges::full_calls::receivers) fn rust_chain_at(
        &self,
        idx: &Index<'_>,
        at: usize,
    ) -> bool {
        self.rust_facts(&self.source.path).is_some_and(|facts| {
            facts
                .chains
                .binary_search_by_key(&at, |c| c.method.start)
                .is_ok_and(|i| {
                    let c = &facts.chains[i];
                    !self.rust_shadowed(&facts, at)
                        && !matches!(
                            self.rust_value(idx, &c.ty, &c.built, pointer_method(&c.name)),
                            Answer::Unknown
                        )
                })
        })
    }

    /// Whether file offset `at` lies in Rust tokens that are not evaluated
    /// where they are written: the arguments of a standard macro that does
    /// not evaluate them, a `macro_rules!` body or an attribute. A binary
    /// search over the file's facts, which the tree pass parses once per
    /// run. The tokens of any other macro are left to the passes that read
    /// the source as text.
    pub(in crate::edges::full_calls::receivers) fn rust_unread_at(&self, at: usize) -> bool {
        self.rust_facts(&self.source.path)
            .is_some_and(|facts| facts.unread_at(at) && !self.rust_shadowed(&facts, at))
    }

    /// Whether file offset `at` lies in the arguments of a standard macro
    /// invoked by a bare name that a `macro_rules!` macro of the
    /// repository also declares: which of the two is invoked, and so what
    /// it does with its tokens, is not known.
    pub(in crate::edges::full_calls::receivers) fn rust_shadowed(
        &self,
        facts: &crate::syntax::rust_receivers::Facts,
        at: usize,
    ) -> bool {
        facts.shadowed_at(at, self.rust_macros())
    }

    /// The names the `macro_rules!` definitions of the repository's Rust
    /// files declare, read from their facts once per run. A file that
    /// cannot be parsed in time adds none.
    fn rust_macros(&self) -> &HashSet<String> {
        self.rust_macros.get_or_init(|| {
            let mut macros = HashSet::new();
            for f in self.modules.rust_files() {
                if let Some(facts) = self.rust_facts(&f.path) {
                    macros.extend(facts.macros.iter().cloned());
                }
            }
            macros
        })
    }

    /// A method index gives a representative per name. An associated call
    /// needs one actual declaration, even across separate conditional impls.
    fn rust_factory(&self, chain: &crate::syntax::rust_receivers::Chain) -> Option<&'a Symbol> {
        use crate::syntax::rust_receivers::{Built, Owner};
        let (Owner::Type(owner), Built::Call(name)) = (&chain.ty, &chain.built) else {
            return None;
        };
        self.rust_associated_target(owner, name, chain.string_argument, false)
    }

    fn rust_flow_target(
        &self,
        site: &crate::syntax::rust_receivers::trait_flows::Site,
    ) -> Option<&'a Symbol> {
        use crate::syntax::rust_receivers::trait_flows::Output;
        let mut owner = self.rust_type(&self.source.path, &site.root)?;
        let mut steps = site.steps.iter().peekable();
        while let Some(step) = steps.next() {
            if owner.kind != "trait" {
                return None;
            }
            let name = std::str::from_utf8(self.source.content.get(step.name.clone())?).ok()?;
            let mut methods = self
                .named(name)
                .filter(|t| t.kind == "method" && t.container_id == owner.id);
            let method = methods.next()?;
            if methods.next().is_some() {
                return None;
            }
            let facts = self.rust_facts(&method.file_path)?;
            let (arity, result) = facts.flows.methods.get(&method.source_end_byte)?;
            if step.arity != *arity || step.associated != matches!(result, Output::Constructor) {
                return None;
            }
            if steps.peek().is_none() {
                return Some(method);
            }
            match result {
                Output::Constructor | Output::Same => (),
                Output::Bound(ty) => owner = self.rust_type(&method.file_path, ty)?,
                Output::Other => return None,
            }
        }
        None
    }

    fn rust_associated_target(
        &self,
        owner: &crate::syntax::rust_receivers::TypeRef,
        name: &str,
        string_argument: bool,
        via_bound: bool,
    ) -> Option<&'a Symbol> {
        let Answer::Known(ty) = self.rust_answer(&self.source.path, owner) else {
            return None;
        };
        if via_bound && ty.kind != "trait" {
            return None;
        }
        let mut candidates = self
            .named(name)
            .filter(|s| s.kind == "method" && s.container_id == ty.id);
        let first = candidates.next()?;
        let Some(second) = candidates.next() else {
            return Some(first);
        };
        if !string_argument || name != "try_from" {
            return None;
        }
        // All candidates must belong to concrete TryFrom impls. Exactly
        // one must accept the ordinary literal's &str type.
        let mut selected = None;
        for method in [first, second].into_iter().chain(candidates) {
            let facts = self.rust_facts(&method.file_path)?;
            let (_, matches) = facts
                .conversions
                .iter()
                .find(|(end, _)| *end == method.source_end_byte)?;
            if *matches && selected.replace(method).is_some() {
                return None;
            }
        }
        selected
    }

    // The declaration index preserves raw spellings. Keep an exact local
    // binding, otherwise look up the identifier after the raw prefix. The
    // recorded range must still select exactly the lookup text in source.
    fn rust_call_spelling<'s>(&self, written: &'s str, pos: usize) -> (&'s str, usize) {
        let Some(plain) = written.strip_prefix("r#") else {
            return (written, pos);
        };
        if self.file.contains_key(written)
            || self.bindings.contains_key(written)
            || self.global.contains_key(written)
                && !self.global.contains_key(plain)
                && !self.bindings.contains_key(plain)
        {
            return (written, pos);
        }
        (plain, pos + written.len() - plain.len())
    }

    // A generic function and an ordinary identifier use the same lexical
    // lookup. Respect any masking of nested bodies by the caller.
    pub(in crate::edges) fn rust_bare_sites<'b>(
        &self,
        block: &'b str,
        offset: usize,
        names: &mut std::collections::BTreeMap<&'b str, bool>,
        mut tokens: Option<&mut scip::Tokens>,
    ) {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return;
        };
        let sites = &facts.bare_calls;
        for site in &sites[sites.partition_point(|s| s.start < offset)..] {
            if site.start >= offset + block.len() {
                break;
            }
            let pos = site.start - offset;
            if let Some(name) = block
                .get(pos..site.end - offset)
                .filter(|n| self.source.content.get(site.clone()) == Some(n.as_bytes()))
            {
                let (name, pos) = self.rust_call_spelling(name, pos);
                names.insert(name, false);
                if let Some(t) = tokens.as_deref_mut() {
                    if !t.offsets(name).contains(&pos) {
                        t.push(name, pos);
                    }
                }
            }
        }
    }

    // A qualified generic call names a particular declaration. Keep that
    // target and its range together: a second, bare lookup could choose a
    // local namesake or combine calls to different modules.
    pub(in crate::edges::full_calls) fn rust_generic_modules(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return;
        };
        let paths = &facts.generic_paths;
        for (path, site) in &paths[paths.partition_point(|(_, s)| s.start < offset)..] {
            if site.start >= offset + block.len() {
                break;
            }
            let Some(start) = path.start.checked_sub(offset) else {
                continue;
            };
            let Some(prefix) = block.get(start..path.end - offset) else {
                continue;
            };
            let Some(written) = block.get(site.start - offset..site.end - offset) else {
                continue;
            };
            if self.source.content.get(site.clone()) != Some(written.as_bytes())
                || self.rust_unread_at(path.start)
                || self.rust_nonlocal_at(site.start)
                || !self.rust_factory_owned_by(from, site.start)
            {
                continue;
            }
            let Some((to, detail)) = self.rust_module_call(from, prefix, written, path.start)
            else {
                continue;
            };
            // A module path may also identify a namesake in another source
            // tree. Explicit generic arguments rule out a non-generic item.
            if !self.rust_facts(&to.file_path).is_some_and(|target| {
                target
                    .generic_functions
                    .binary_search(&to.source_end_byte)
                    .is_ok()
            }) {
                continue;
            }
            // The receiver pass already owns resolved associated calls.
            if to.kind == "method" && self.rust_selected_factory_at(site.start).is_some() {
                continue;
            }
            let mut edge = resolved_call(
                from,
                to,
                0.86,
                "Rust path call resolved through module files",
                scope(from, to),
                "import_resolved",
            );
            evidence(&mut edge, from, "call_site", &detail);
            if let Some(output) = self.sites {
                output.token(&edge, &to.name, site.end - to.name.len());
            }
            emit(edge);
        }
    }

    // Supplement the fast scanner wherever it found no candidate. Use
    // the full receiver pass's owner and declaration selection, without
    // overriding existing ambiguity or overload decisions.
    pub(in crate::edges) fn rust_fast_calls(
        &self,
        from: &Symbol,
        block: &str,
        offset: usize,
        scanned: &std::collections::BTreeMap<&str, bool>,
        emit: &mut dyn FnMut(Relation),
    ) {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return;
        };
        let calls = &facts.associated;
        for call in &calls[calls.partition_point(|c| c.site.start < offset)..] {
            let at = call.site.start;
            if at >= offset + block.len() {
                break;
            }
            if scanned.contains_key(call.name.as_str())
                || block.get(at - offset..call.site.end - offset) != Some(call.name.as_str())
                || !self.rust_factory_owned_by(from, at)
            {
                continue;
            }
            let Some(to) = self.rust_selected_factory_at(at) else {
                continue;
            };
            if to.file_path == self.source.path && to.id != from.id {
                let mut edge = resolved_call(
                    from,
                    to,
                    0.92,
                    "Rust associated call resolved to same-file declaration",
                    "file",
                    "exact",
                );
                self.call_site(&mut edge, Some(from), &call.name);
                emit(edge);
            }
        }
    }

    pub(in crate::edges::full_calls) fn rust_nonlocal_at(&self, at: usize) -> bool {
        self.rust_facts(&self.source.path)
            .is_some_and(|facts| facts.nonlocal_calls.binary_search(&at).is_ok())
    }

    pub(in crate::edges::full_calls) fn rust_variant_at(&self, at: usize) -> bool {
        self.rust_facts(&self.source.path).is_some_and(|facts| {
            facts.variant_sites.binary_search(&at).is_ok() && !self.rust_shadowed(&facts, at)
        })
    }

    pub(in crate::edges::full_calls) fn rust_selected_factory_at(
        &self,
        at: usize,
    ) -> Option<&'a Symbol> {
        let facts = self.rust_facts(&self.source.path)?;
        if let Ok(i) = facts.associated.binary_search_by_key(&at, |c| c.site.start) {
            let c = &facts.associated[i];
            return self.rust_associated_target(&c.owner, &c.name, false, c.via_bound);
        }
        let chain = facts.factory_at(at)?;
        if self.rust_shadowed(&facts, at) {
            return None;
        }
        self.rust_factory(chain)
    }

    pub(in crate::edges::full_calls) fn rust_factory_owned_by(
        &self,
        from: &Symbol,
        at: usize,
    ) -> bool {
        if from.source_end_byte <= from.source_start_byte {
            return true;
        }
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return false;
        };
        if let Ok(i) = facts.associated.binary_search_by_key(&at, |c| c.site.start) {
            return facts.associated[i]
                .function_end
                .is_none_or(|end| end == from.source_end_byte);
        }
        facts
            .factory_at(at)
            .and_then(|c| c.function.as_ref())
            .is_none_or(|f| f.end == from.source_end_byte)
    }

    fn rust_additional_calls(
        &self,
        facts: &crate::syntax::rust_receivers::Facts,
        from: &Symbol,
        block: &str,
        offset: usize,
        send: &mut SelectedCall<'_>,
    ) {
        let content = &self.source.content;
        let text = |r: &std::ops::Range<usize>| std::str::from_utf8(content.get(r.clone())?).ok();
        let calls = &facts.flows.calls;
        let start =
            calls.partition_point(|c| c.steps.last().is_some_and(|s| s.name.start < offset));
        for c in &calls[start..] {
            let Some(last) = c.steps.last() else { continue };
            if last.name.end > offset + block.len() {
                break;
            }
            if c.function_end != from.source_end_byte {
                continue;
            }
            let at = last.name.start - offset;
            let Some(name) = text(&last.name) else {
                continue;
            };
            if block.get(at..at + name.len()) != Some(name) {
                continue;
            }
            if let (Some(to), Some(detail)) =
                (self.rust_flow_target(c), text(&(c.start..last.name.end)))
            {
                send(to, (name, at), detail);
            }
        }
        let extensions = &facts.extensions;
        let start = extensions.calls.partition_point(|c| c.name.start < offset);
        for c in extensions.calls[start..]
            .iter()
            .take_while(|c| c.name.end <= offset + block.len())
        {
            if c.function_end != from.source_end_byte {
                continue;
            }
            let Some(name) = text(&c.name) else {
                continue;
            };
            let at = c.name.start - offset;
            if block.get(at..at + name.len()) != Some(name) {
                continue;
            }
            let mut choices = extensions.imports.iter().filter_map(|owner| {
                let target = self.rust_associated_target(owner, name, false, true)?;
                self.rust_facts(&target.file_path)?
                    .extensions
                    .methods
                    .contains(&(target.source_end_byte, c.mutable, c.arguments))
                    .then_some(target)
            });
            if let (Some(to), None, Some(detail)) = (
                choices.next(),
                choices.next(),
                text(&(c.receiver.start..c.name.end)),
            ) {
                send(to, (name, at), detail);
            }
        }
        let first = facts.associated.partition_point(|c| c.site.start < offset);
        for c in facts.associated[first..]
            .iter()
            .take_while(|c| c.site.end <= offset + block.len())
        {
            let at = c.site.start - offset;
            if c.function_end.is_some_and(|end| {
                from.source_end_byte > from.source_start_byte && from.source_end_byte != end
            }) || block.get(at..at + c.name.len()) != Some(c.name.as_str())
            {
                continue;
            }
            if let (Some(to), Some(detail)) = (
                self.rust_associated_target(&c.owner, &c.name, false, c.via_bound),
                text(&(c.start..c.site.end)),
            ) {
                send(to, (&c.name, at), detail);
            }
        }
    }

    /// Emit the actual associated declaration and the method on its result
    /// independently. A second name lookup could select a different impl.
    fn rust_chains(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        send: &mut SelectedCall<'_>,
    ) {
        let Some(facts) = self.rust_facts(&self.source.path) else {
            return;
        };
        let selected = self.source.use_rust_resolver();
        let mut path_sites = None;
        let mut send = |to: &Symbol, site: (&str, usize), detail: &str| {
            let covered = selected
                && detail.strip_suffix(site.0).is_some_and(|prefix| {
                    if !prefix.trim_end().ends_with("::")
                        || prefix.starts_with("::")
                        || prefix.contains(['#', '<', '>'])
                    {
                        return false;
                    }
                    let Some(start) = site.1.checked_sub(prefix.len()) else {
                        return false;
                    };
                    // The path scanner consumes the opening parenthesis of
                    // Outer::new(Inner::new()). Its second match needs a
                    // leading delimiter, so the nested call can be absent.
                    // Keep the receiver result unless this site was scanned.
                    if block[..start].ends_with('(') {
                        let scanned = path_sites.get_or_insert_with(|| {
                            Self::rust_path_pattern()
                                .captures_iter(&crate::edges::resolver::masked(block))
                                .filter_map(|c| c.get(1).map(|m| m.start()))
                                .collect::<Vec<_>>()
                        });
                        if scanned.binary_search(&start).is_err() {
                            return false;
                        }
                    }
                    let tail = &block[site.1 + site.0.len()..];
                    tail.trim_start().starts_with('(')
                        && self
                            .rust_module_call(from, prefix, site.0, offset + start)
                            .is_some_and(|(selected, _)| selected.id == to.id)
                });
            if !covered {
                send(to, site, detail);
            }
        };
        let chains = &facts.chains;
        let content = &self.source.content;
        let text = |r: &std::ops::Range<usize>| std::str::from_utf8(content.get(r.clone())?).ok();
        if selected {
            self.rust_additional_calls(&facts, from, block, offset, &mut send);
        }
        let first = chains.partition_point(|c| c.method.start < offset);
        for c in chains[first..]
            .iter()
            .take_while(|c| c.method.end <= offset + block.len())
        {
            // The tree read a lossy copy of the source. The name must be at
            // the same offset in the original bytes, so a drifted offset
            // only drops the call.
            let (Some(name), Some(detail)) = (text(&c.method), text(&c.call)) else {
                continue;
            };
            if name != c.name {
                continue;
            }
            let at = c.method.start - offset;
            // The block masks what this symbol's scan must not read, such as
            // the bodies of other symbols, and a function nested in this one
            // owns its own calls.
            if block.get(at..at + name.len()) != Some(name)
                || c.function.as_ref().is_some_and(|f| {
                    from.source_end_byte > from.source_start_byte && f.end != from.source_end_byte
                })
            {
                continue;
            }
            if self.rust_shadowed(&facts, c.method.start) {
                continue;
            }
            // A macro's unparsed argument contains both the factory and
            // the method on its result. Their owners can differ.
            if let Some(site) = c.factory.as_ref().filter(|_| selected) {
                if let (Some(pos), Some(factory), Some(evidence), Some(to)) = (
                    site.start.checked_sub(offset),
                    text(site),
                    text(&(c.call.start..site.end)),
                    self.rust_factory(c),
                ) {
                    if block.get(pos..pos + factory.len()) == Some(factory) && factory == to.name {
                        send(to, (factory, pos), evidence);
                    }
                }
            }
            if let Answer::Known(ty) =
                self.rust_value(idx, &c.ty, &c.built, pointer_method(&c.name))
            {
                if let Some((to, _)) = idx.lookup(&ty.id, name) {
                    send(to, (name, at), detail);
                }
            }
        }
    }

    // A let binding becomes visible only after its initializer. Delimiters
    // inside a struct literal or a call must not end the surrounding scope.
    // A call on a binding takes the type a chained call on its initializer
    // binds; where the syntax tree cannot decide that type, the binding
    // reads as it did before the tree read it.
    pub(super) fn rust_locals(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        vars: &mut Variables,
    ) {
        if !block.contains("let") {
            return;
        }
        type Typed = Option<(String, Source)>;
        #[derive(Default)]
        struct Scope<'s> {
            pending: Option<(&'s str, [Typed; 2], Typed)>,
            active: Vec<(&'s str, usize)>,
        }
        let mut scopes = vec![Scope::default()];
        // The names whose bindings a call reads, and among them those the
        // name scan types, as it did before the tree read them.
        let mut tracked = HashSet::new();
        let mut scanned = HashSet::new();
        // Each binding: its name, its shadow, the tree's two answers and
        // the name scan's type, when the scan types it.
        let mut lets = Vec::new();
        let ctor =
            re!(r"^((?:\w+\s*::\s*)*)([A-Z]\w*)\s*(?:::\s*(\w+)(?:\s*::\s*<[^>\n]*>)?\s*\(|\{)");
        let returns = idx.returns.get(from.file_path.as_str());
        for c in
            re!(r"\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=;{}]+)?=\s*|[;{}()\[\]]").captures_iter(block)
        {
            let Some(token) = c.get(0) else { continue };
            if let Some(name) = c.get(1) {
                let name = name.as_str();
                let value = &block[token.end()..];
                // The name scan: the owner and its signature by name.
                let scan = if let Some(init) = ctor.captures(value) {
                    Some(if let Some(method) = init.get(3) {
                        match self
                            .nearest(idx, from, &init[2], None)
                            .and_then(|t| self.rust_signature_return(idx, t, method.as_str()))
                        {
                            Some(ret) => (ret.name.clone(), Source::Factory),
                            None => (init[2].to_owned(), Source::Local),
                        }
                    } else if !rust_variant_prefix(&init[1]) {
                        (init[2].to_owned(), Source::Local)
                    } else {
                        (String::new(), Source::Local)
                    })
                } else {
                    returns
                        .and_then(|types| {
                            let factory = re!(r"^([a-z_]\w*)\s*\(").captures(value)?;
                            types.get(&factory[1])?.first()
                        })
                        .map(|ret| (ret.clone(), Source::Factory))
                };
                let tree = self.rust_bound(idx, offset + token.end());
                if scan.is_some() {
                    scanned.insert(name);
                }
                if scan.is_some() || tree.iter().any(Option::is_some) {
                    tracked.insert(name);
                }
                if let Some(scope) = scopes.last_mut() {
                    scope.pending = Some((name, tree, scan));
                }
            } else if matches!(token.as_str(), "{" | "(" | "[") {
                scopes.push(Scope::default());
            } else if token.as_str() == ";" {
                let Some(scope) = scopes.last_mut() else {
                    continue;
                };
                if let Some((name, tree, scan)) = scope.pending.take() {
                    let entries = vars.shadows.entry(name.to_owned()).or_default();
                    scope.active.push((name, entries.len()));
                    lets.push((name, entries.len(), tree, scan));
                    entries.push(variables::Shadow {
                        range: token.end()..block.len(),
                        ty: String::new(),
                        source: Source::Local,
                        rust: None,
                    });
                }
            } else if scopes.len() > 1 {
                let Some(scope) = scopes.pop() else { continue };
                for (name, index) in scope.active {
                    if let Some(shadow) = vars
                        .shadows
                        .get_mut(name)
                        .and_then(|entries| entries.get_mut(index))
                    {
                        shadow.range.end = token.start();
                    }
                }
            }
        }
        // What the tree cannot decide reads as before: the name scan's type,
        // no type for a binding of a name it types elsewhere, or else the
        // file-wide assignment scan's type, as for a name never tracked.
        for (name, index, tree, scan) in lets {
            let before = scan.or_else(|| {
                scanned
                    .contains(name)
                    .then(|| (String::new(), Source::Local))
            });
            let rust = tree.map(|answer| answer.or_else(|| before.clone()));
            let Some(shadow) = vars.shadows.get_mut(name).and_then(|s| s.get_mut(index)) else {
                continue;
            };
            (shadow.ty, shadow.source) = rust[0].clone().unwrap_or((String::new(), Source::Local));
            shadow.rust = Some(rust);
        }
        vars.shadows
            .retain(|name, _| tracked.contains(name.as_str()));
        // Restore parameters hidden by the file-wide assignment scan outside
        // a let, for the names the name scan types; any other name keeps
        // the file-wide type it read before.
        if !scanned.is_empty() {
            let mut parameters = variables::Types::new();
            variables::parameter_types(&from.signature, &mut parameters);
            for name in scanned {
                vars.methods.remove(name);
                if let Some(param) = parameters.remove(name) {
                    vars.methods.insert(name.to_owned(), param);
                }
            }
        }
    }
}

impl<'a> Calls<'a> {
    pub(super) fn rust_declared(
        &self,
        idx: &Index<'_>,
        from: &Symbol,
        block: &str,
        offset: usize,
        send: &mut SelectedCall<'_>,
    ) {
        self.rust_chains(idx, from, block, offset, send);
        // A call on a literal or a `new()` whose type the syntax
        // tree cannot decide, or that it does not read (such as in
        // another crate's macro), is resolved as before the tree
        // read it: the receiver's type by name. Tokens that are not
        // evaluated hold no call.
        let pattern = re!(r"\b([A-Z]\w*)\s*(?:::new\s*\([^()]*\)|\{[^{}]*\})\s*\.\s*(\w+)\s*\(");
        for c in pattern.captures_iter(block) {
            let (Some(name), Some(method)) = (c.get(1), c.get(2)) else {
                continue;
            };
            if self.rust_chain_at(idx, offset + method.start())
                || [name, method]
                    .iter()
                    .any(|m| self.rust_unread_at(offset + m.start()))
            {
                continue;
            }
            let literal = block[name.end()..].trim_start().starts_with('{');
            if literal && rust_variant_prefix(&block[..name.start()]) {
                continue;
            }
            let Some(ty) = self.nearest(idx, from, name.as_str(), None) else {
                continue;
            };
            let ty = if literal {
                ty
            } else {
                let Some(ret) = self.rust_signature_return(idx, ty, "new") else {
                    continue;
                };
                ret
            };
            if let Some((to, _)) = idx.lookup(&ty.id, method.as_str()) {
                send(to, token(method), c[0].trim_end_matches('('));
            }
        }
    }
}

#[test]
fn field_receiver_prefers_its_declared_module_over_a_local_namesake() {
    let files = [
        (
            "src/lib.rs",
            r#"
            mod engine;
            use crate::engine as storage;
            struct Item;
            impl Item { fn read(&self) {} }
            struct Tuple(pub Item, pub(crate) storage::Item<u8>);
            impl Tuple {
                fn first(&self) {self.1.read();}
                fn second(&self) {self.0.read();}
            }
            union Storage { remote: storage::Item<u8>, local: Item }
            struct Index { options: Storage }
            struct Wrap(Index);
            impl Wrap { unsafe fn nested(&self) { self.0.options.remote.read(); } }
            unsafe fn direct(s: &Index) { s.options.remote.read(); }
            unsafe fn borrowed(s: &Index) { let it = &s.options.remote; it.read(); }
            struct Holder<'a> {
                remote: storage::Item<u8>,
                nearby: &'a Item,
            }
            fn from_remote(holder: &Holder<'_>) { holder.remote.read(); }
            fn from_nearby(holder: &Holder<'_>) { holder.nearby.read(); }
            impl<'a> Holder<'a> {
                fn first(&self) { self.remote.read(); }
                fn second(&self) { self.nearby.read(); }
            }
        "#,
        ),
        (
            "src/engine.rs",
            r#"
            pub struct Item<T>(pub T);
            impl<T> Item<T> { pub fn read(&self) {} }
        "#,
        ),
    ];
    let mut inv = crate::model::Inventory {
        full: true,
        files: files
            .into_iter()
            .map(|(path, text)| crate::model::File {
                id: format!("file:{path}"),
                path: path.to_owned(),
                language: "Rust".to_owned(),
                content: text.as_bytes().to_vec(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" && edge.to_id.ends_with("Item.read") {
                calls.push((edge.from_id, edge.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (caller, file) in [
        ("Tuple.first", "src/engine.rs"),
        ("Tuple.second", "src/lib.rs"),
        ("Holder.first", "src/engine.rs"),
        ("Holder.second", "src/lib.rs"),
        ("from_remote", "src/engine.rs"),
        ("from_nearby", "src/lib.rs"),
        ("Wrap.nested", "src/engine.rs"),
        ("direct", "src/engine.rs"),
        ("borrowed", "src/engine.rs"),
    ] {
        let targets: Vec<_> = calls
            .iter()
            .filter(|(id, _)| id.ends_with(caller))
            .collect();
        assert_eq!(targets.len(), 1, "{caller} {calls:?}");
        assert!(targets[0].1.contains(file), "{caller} {calls:?}");
    }
}

#[test]
fn associated_calls_follow_the_explicit_type_and_lexical_owner() {
    let src = r#"
        struct Local<T>(T);
        impl<T> Local<T> {
            fn new(t: T) -> Self { Self(t) }
            fn build(t: T) -> Self { Self::new(t) }
        }
        struct Other;
        impl Other { fn new() -> Self { Self } }
        use Local as Renamed;
        fn first() { let _ = Renamed::<i32>::new(1); }
        fn second() { let _ = Other::new(); }
        fn both() { let _ = Other::new(); let _ = Local::new(4); }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut calls = Vec::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |r| {
            if r.kind == "CALLS" && r.to_id.ends_with(".new") {
                calls.push((r.from_id, r.to_id));
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    for (caller, local, other) in [
        (":Local.build", true, false),
        (":first", true, false),
        (":second", false, true),
        (":both", true, true),
    ] {
        let has = |target: &str| {
            calls
                .iter()
                .any(|(from, to)| from.ends_with(caller) && to.ends_with(target))
        };
        assert_eq!(has(":Local.new"), local, "{caller} {calls:?}");
        assert_eq!(has(":Other.new"), other, "{caller} {calls:?}");
    }
}

#[test]
fn rust_generic_associated_calls_require_one_trait_bound() {
    let src = r#"
        pub trait Load { fn load() -> Self; }
        pub trait Other { fn load() -> Self; }
        pub struct Block<T>(T);
        impl<T: Load> Block<T> {
            pub fn decoded() -> T { T::load() }
        }
        pub fn explicit<T: Other>() -> T { T::load() }
        pub fn ambiguous<T: Load + Other>() -> T { T::load() }
        pub fn unconstrained<T>() -> T { T::load() }
        pub fn extra<T: Load>() -> T where T: Other { T::load() }
        pub trait Read { fn load(&self); }
        pub trait Seal {}
        pub struct Value;
        impl Read for Value { fn load(&self) {} }
        impl Load for Value { fn load() -> Self { Value } }
        pub fn dotted<T: Read + Load>(x: T) { x.load(); }
        pub fn constrained<T: Read + Seal>(x: T) { x.load(); }
    "#;
    let mut inv = crate::model::Inventory {
        full: true,
        files: vec![crate::model::File {
            path: "src/lib.rs".into(),
            id: "file:src/lib.rs".into(),
            language: "Rust".into(),
            content: src.as_bytes().to_vec(),
            ..Default::default()
        }],
        ..Default::default()
    };
    crate::populate(&mut inv);
    let mut pairs = std::collections::BTreeSet::new();
    crate::next::link::resolve_with_sites(
        &mut inv,
        |edge| {
            if edge.kind == "CALLS" {
                let target = edge.to_id.split('#').next().unwrap_or_default();
                if target.ends_with(".load") {
                    pairs.insert((edge.from_id, target.to_owned()));
                }
            }
        },
        None,
    );
    assert!(inv.failures.is_empty(), "{:?}", inv.failures);
    assert_eq!(pairs.len(), 6, "{pairs:?}");
    for (caller, target) in [
        ("Block.decoded", "Load.load"),
        ("Block.decoded", "Value.load"),
        (":explicit", "Other.load"),
        (":dotted", "Read.load"),
        (":dotted", "Value.load"),
        (":constrained", "Read.load"),
    ] {
        assert!(
            pairs
                .iter()
                .any(|(from, to)| from.ends_with(caller) && to.ends_with(target)),
            "{pairs:?}"
        );
    }
}

#[test]
fn rustc_included_binary_field_uses_path_module_over_library_namesake() {
    for module in ["mod link;", "#[path = \"mod.rs\"] mod facade;"] {
        let root = format!("#[path = \"link/data.rs\"] mod data;\n{module}");
        let files = [
        ("Cargo.toml","[package]\nname=\"engine\"\nversion=\"0.1.0\"\n"),
        ("src/main.rs","include!(\"next/engine.rs\");\nfn main() {}"),
        ("src/lib.rs","mod data;"),
        ("src/data.rs","pub struct Links; impl Links { pub fn check(&self) -> u8 { 7 } }"),
        ("src/next/engine.rs",root.as_str()),
        ("src/next/mod.rs","pub(super) mod link;"),
        ("src/next/link/mod.rs","use crate::data;\npub struct Worker { inner: data::Links }\nimpl Worker {pub fn run(&self) -> u16 { self.inner.check() }}"),
        ("src/next/link/data.rs","pub struct Links; impl Links { pub fn check(&self) -> u16 { 17 } }"),
    ];
        let mut inv = crate::model::Inventory {
            full: true,
            files: files
                .into_iter()
                .map(|(path, source)| crate::model::File {
                    path: path.into(),
                    id: format!("file:{path}"),
                    language: if path.ends_with(".rs") {
                        "Rust"
                    } else {
                        "TOML"
                    }
                    .into(),
                    content: source.as_bytes().to_vec(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        crate::populate(&mut inv);
        let mut targets = Vec::new();
        crate::next::link::resolve_with_sites(
            &mut inv,
            |edge| {
                if edge.kind == "CALLS" && edge.from_id.ends_with(":Worker.run") {
                    targets.push(edge.to_id);
                }
            },
            None,
        );
        assert!(inv.failures.is_empty(), "{:?}", inv.failures);
        assert!(
            targets
                .iter()
                .any(|t| t.ends_with("src/next/link/data.rs:method:Links.check")),
            "{targets:?}"
        );
        assert!(
            !targets
                .iter()
                .any(|t| t.ends_with("src/data.rs:method:Links.check")),
            "{targets:?}"
        );
    }
}
